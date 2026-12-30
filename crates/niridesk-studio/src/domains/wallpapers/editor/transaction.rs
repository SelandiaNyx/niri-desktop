//! Off-main-thread wallpaper transactions. Only the verified revision crosses
//! the Shell socket. The presentation receipt is checked against a fresh
//! document. Retrying a save or advancing a playlist is never automatic.

use niridesk_ipc::{
    DaemonRequest, DaemonResponse, IpcClient, WallpaperResult as Failure,
    protocol::{WallpaperIntent as Intent, WallpaperPresentation as Presentation},
};
use niridesk_sys::wallpaper_engine::{WallpaperDocument as Document, WallpaperStateFile as State};
use niridesk_sys::NiriClient;
use std::{path::PathBuf, time::Duration};

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub(in crate::domains::wallpapers) enum Change {
    Catalog,
    Live,
    Layout,
}

pub(super) enum Task {
    Reload,
    Save(Box<State>, Change),
    Undo,
    Apply,
    Select(Intent),
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Feedback {
    Ready,
    Unreadable,
    Conflict,
    DisplaysChanged,
    MissingSources(usize),
    Saved,
    RestoredLibrary,
    Restored,
    Applied(Presentation),
    Pending(Failure),
    Rejected(Failure),
}

pub(super) struct Outcome {
    /// Only an exact receipt or a verified local save can advance this.
    pub document: Option<Document>,
    pub feedback: Feedback,
    pub rebuild: bool,
}

impl Outcome {
    fn rejected(feedback: Feedback) -> Self {
        Self { document: None, feedback, rebuild: false }
    }
    fn local(document: Document, feedback: Feedback, rebuild: bool) -> Self {
        Self { document: Some(document), feedback, rebuild }
    }
}

/// The order of focused displays can change without changing any target.
/// Compare the exact set, and recheck in the Shell against its own events.
pub(super) struct Topology {
    niri: Option<NiriClient>,
    shown: Vec<String>,
}

impl Topology {
    pub(super) fn new(niri: Option<NiriClient>, shown: Vec<String>) -> Self {
        Self { niri, shown }
    }

    async fn current(&self) -> bool {
        let Some(niri) = &self.niri else { return false };
        let Ok(Ok(all)) = tokio::time::timeout(Duration::from_millis(900), niri.outputs()).await else {
            return false;
        };
        let mut names: Vec<_> = all.into_values()
            .filter(|out| out.logical.is_some() || out.current_mode.is_some())
            .map(|out| out.name).collect();
        names.sort_unstable();
        !self.shown.is_empty() && self.shown == names &&
            names.windows(2).all(|pair| pair[0] < pair[1])
            && names.iter().all(|name| niridesk_ipc::wallpaper::ManagedOutput::concrete_name(name))
    }
}

/// Exact metadata-only reversals must leave the current player alone.
/// Unknown fields stay part of the comparison so a future setting cannot
/// accidentally be acknowledged as an inert catalog change.
pub(super) fn catalog_only(old: &State, new: &State) -> bool {
    let mut allowed = old.clone();
    allowed.favorites.clone_from(&new.favorites);
    allowed.rating_filter = new.rating_filter.clone();
    allowed == *new
}

fn classify(
    call: &DaemonRequest,
    answer: &DaemonResponse,
) -> Result<([u8; 32], Presentation), Failure> {
    let DaemonRequest::WallpaperReviewed { revision, intent } = call else {
        return Err(Failure::Unconfirmed);
    };
    let DaemonResponse::WallpaperApplied { requested, current, presentation } = answer else {
        return Err(Failure::classify(call, answer));
    };
    if revision != requested { return Err(Failure::Unconfirmed); }
    match intent {
        Intent::Choose { .. } | Intent::Next if *presentation != Presentation::Global => {
            return Err(Failure::Unconfirmed);
        }
        Intent::Apply | Intent::Layout { .. } | Intent::Preferences if current != revision => {
            return Err(Failure::Unconfirmed);
        }
        Intent::Apply | Intent::Layout { .. } if *presentation == Presentation::Display => {
            return Err(Failure::Unconfirmed);
        }
        Intent::Layout { outputs } => {
            if let Presentation::Independent { active, .. } = presentation
                && *active as usize != outputs.len() { return Err(Failure::Unconfirmed); }
        }
        _ if matches!(presentation, Presentation::Independent { .. }) => return Err(Failure::Unconfirmed),
        _ => {}
    }
    if let Presentation::Independent { active: 0, .. } = presentation {
        return Err(Failure::Unconfirmed);
    }
    Ok((*current, *presentation))
}

async fn present(socket: PathBuf, source: &Document, intent: Intent)
    -> Result<(Document, Presentation), Failure>
{
    let call = DaemonRequest::WallpaperReviewed { revision: source.revision(), intent };
    let answer = IpcClient::send_oneshot(&socket, call.clone()).await
        .map_err(|_| Failure::Unconfirmed)?;
    let (version, presentation) = classify(&call, &answer)?;
    if !matches!(call, DaemonRequest::WallpaperReviewed { intent: Intent::Choose { .. } | Intent::Next, .. }) {
        let state = source.values();
        let independent = state.outputs.values().any(|rule| !rule.is_empty());
        if independent != matches!(presentation, Presentation::Independent { .. })
            || (matches!(presentation, Presentation::Global) && state.selection.is_none())
            || (matches!(presentation, Presentation::Preferences) && state.selection.is_some()) {
            return Err(Failure::Unconfirmed);
        }
    }
    let source = source.clone();
    let saved = tokio::task::spawn_blocking(move || source.reopen())
        .await.map_err(|_| Failure::Unconfirmed)?
        .map_err(|_| Failure::Unconfirmed)?;
    if version != saved.revision() {
        // A newer selection, undo or file replacement may have won after
        // the socket reply. It does not describe the requested operation.
        return Err(Failure::Unconfirmed);
    }
    Ok((saved, presentation))
}

pub(super) async fn run(socket: PathBuf, source: Option<Document>, task: Task, topology: Topology) -> Outcome {
    if matches!(task, Task::Reload) {
        let read = tokio::task::spawn_blocking(move || match source {
            Some(source) => source.reopen(),
            None => Document::open(&State::default_path()),
        }).await;
        return match read {
            Ok(Ok(document)) => Outcome::local(document, Feedback::Ready, true),
            _ => Outcome::rejected(Feedback::Unreadable),
        };
    }
    let Some(source) = source else { return Outcome::rejected(Feedback::Unreadable); };
    let undo = matches!(task, Task::Undo);
    // Determine the scope before authoring the document. A layout that
    // became stale while the dialog was open must leave no local edits.
    let old = source.values();
    let mut independent = old.outputs.values().any(|rule| !rule.is_empty());
    let change = match &task {
        Task::Save(draft, requested) => {
            // An unassigned screen without a global source cannot be
            // rendered. Keep all local edits so the next row can be filled.
            // An empty set of overrides is a normal default background.
            if draft.outputs != old.outputs && draft.outputs.values().any(|rule| !rule.is_empty()) {
                let missing = topology.shown.iter().filter(|name|
                    draft.effective_selection_for_output(Some(name)).is_none_or(|entry|
                        entry.path.trim().is_empty() || !matches!(entry.mode.as_str(),
                            "preview" | "image" | "live" | "video")
                    )
                ).count();
                if missing > 0 {
                    return Outcome::rejected(Feedback::MissingSources(missing));
                }
            }
            if draft.outputs != old.outputs { Change::Layout }
            else if *requested == Change::Catalog && !catalog_only(old, draft) { Change::Live }
            else { *requested }
        }
        Task::Undo => {
            let Ok(previous) = source.undo_preview() else {
                return Outcome::rejected(Feedback::Conflict);
            };
            if previous.outputs != old.outputs { Change::Layout }
            else if catalog_only(old, &previous) { Change::Catalog }
            else { Change::Live }
        }
        Task::Apply => Change::Live,
        Task::Select(_) | Task::Reload => Change::Catalog,
    };
    independent = change == Change::Layout || (independent && change == Change::Live);
    if independent && !topology.current().await {
        return Outcome::rejected(Feedback::DisplaysChanged);
    }
    let wrote = matches!(task, Task::Save(..) | Task::Undo);
    let (document, intent) = match task {
        Task::Save(_, _) | Task::Undo => {
            let saved = tokio::task::spawn_blocking(move || match task {
                Task::Save(draft, _) => source.commit_reviewed(&draft),
                _ => source.undo_reviewed(),
            }).await;
            let Ok(Ok(document)) = saved else {
                return Outcome::rejected(Feedback::Conflict);
            };
            if change == Change::Catalog {
                let feedback = if undo { Feedback::RestoredLibrary } else { Feedback::Saved };
                return Outcome::local(document, feedback, undo);
            }
            let intent = if undo { Intent::Apply } else { Intent::Preferences };
            (document, intent)
        }
        Task::Apply => (source, Intent::Apply),
        Task::Select(intent) => (source, intent),
        Task::Reload => return Outcome::rejected(Feedback::Unreadable),
    };
    let intent = if independent { Intent::Layout { outputs: topology.shown } } else { intent };

    match present(socket, &document, intent).await {
        Ok((saved, mode)) => Outcome::local(saved,
            if undo { Feedback::Restored } else { Feedback::Applied(mode) }, undo),
        Err(reason) if wrote => Outcome::local(document, Feedback::Pending(reason), undo),
        Err(reason) => Outcome::rejected(Feedback::Rejected(reason)),
    }
}
