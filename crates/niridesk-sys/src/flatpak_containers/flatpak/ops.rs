//! Flatpak review and execution workflow. All work is dispatched off GTK.
//! The confirmation binds an installation, full app ref, commit and peer
//! inventory. Only the final user override is shared by app ID. Effects are
//! read back through Flatpak instead of inferred from process exit status.

use std::collections::BTreeSet;
use std::time::Duration;

use super::parse::{catalog, parse_flatpak_permissions};
use super::store::{Snapshot, Store};
use super::transport::{Cli, Transport, system_path};
use super::types::is_hash;
use super::{
    FlatpakAction as Action, FlatpakAppInfo as App, FlatpakAppsReport as Report,
    FlatpakError as Error, FlatpakOutcome as Outcome, FlatpakPermissions as Permissions,
    FlatpakScope as Scope, build_flatpak_launch_spec, keyfile,
};

pub(super) const LIST: &str = "--columns=application,name,version,branch,origin,installation,size,arch,active";
const PS: &str = "--columns=instance,application,arch,branch,commit";

/// Immutable evidence from fresh, scoped probes. Never log the private file
/// snapshot. The UI gets a sanitized, environment-free view of the settings.
#[derive(Clone, PartialEq, Eq)]
pub struct FlatpakReview {
    app: App,
    peers: Vec<App>,
    commit: String,
    permissions: Permissions,
    snapshot: Result<Snapshot, Error>,
    editable: bool,
    can_reset: bool,
    undo: Option<bool>,
}

impl FlatpakReview {
    pub fn app(&self) -> &App {
        &self.app
    }
    pub fn peers(&self) -> &[App] {
        &self.peers
    }
    pub fn permissions(&self) -> &Permissions {
        &self.permissions
    }
    pub fn editable(&self) -> bool {
        self.editable
    }
    pub fn can_reset(&self) -> bool {
        self.can_reset
    }
    /// Some(false) means undo, Some(true) redo.
    pub fn undo_is_redo(&self) -> Option<bool> {
        self.undo
    }
}

async fn list(io: &impl Transport) -> Result<Report, Error> {
    let raw = io
        .query(vec!["list".into(), "--app".into(), LIST.into()])
        .await?;
    Ok(Report {
        flatpak_installed: true,
        apps: catalog(&raw)?,
        error: None,
    })
}

pub async fn probe_flatpak_apps() -> Report {
    let result = match Cli::new() {
        Ok(io) => list(&io).await,
        Err(e) => Err(e),
    };
    match result {
        Ok(report) => report,
        Err(Error::Missing) => Report::default(),
        Err(e) => Report {
            flatpak_installed: true,
            error: Some(format!("{e:?}")),
            apps: Vec::new(),
        },
    }
}

fn safe_display(raw: &str) -> String {
    let mut visible = false;
    raw.lines()
        .filter(|line| {
            let t = line.trim();
            if t.starts_with('[') {
                visible = matches!(
                    t,
                    "[Context]" | "[Session Bus Policy]" | "[System Bus Policy]" | "[USB Devices]"
                );
            }
            visible && !t.starts_with('#')
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn selection(app: &App, report: Report) -> Result<Vec<App>, Error> {
    let peers: Vec<_> = report
        .apps
        .into_iter()
        .filter(|a| a.app_id == app.app_id)
        .collect();
    if !peers.contains(app) {
        return Err(Error::Changed);
    }
    Ok(peers)
}

async fn inspect(io: &impl Transport, store: &Store, app: &App) -> Result<FlatpakReview, Error> {
    app.check()?;
    let peers = selection(app, list(io).await?)?;
    let snapshot = store.snapshot(app, &peers);
    let full = app.full_ref();
    let args = vec![
        "info".into(),
        app.scope.as_flag().ok_or(Error::Unsupported)?,
        "--show-ref".into(),
        "--show-commit".into(),
        "--show-permissions".into(),
        "--".into(),
        full.clone(),
    ];
    let raw = io.query(args).await?;
    let (header, info) = raw.split_once('\n').ok_or(Error::Unsupported)?;
    let (reference, commit) = header.split_once(' ').ok_or(Error::Unsupported)?;
    if reference != full || !is_hash(commit, 64) || !commit.starts_with(&app.active) {
        return Err(Error::Changed);
    }
    if !info.is_empty() && !info.trim_start().starts_with('[') {
        return Err(Error::Unsupported);
    }
    if snapshot != store.snapshot(app, &peers) {
        return Err(Error::Changed);
    }
    // --show-permissions already includes system, global and app overrides.
    // Reapplying user text here would lose negations and host reset semantics.
    let mut permissions = parse_flatpak_permissions(&app.app_id, info, "");
    permissions.raw_effective = safe_display(&permissions.raw_effective);
    let mut editable = false;
    let mut can_reset = false;
    let mut undo = None;
    if let Ok(file) = &snapshot {
        let custom = parse_flatpak_permissions(&app.app_id, "", file.text());
        permissions.has_user_overrides = custom.has_user_overrides;
        permissions.raw_overrides = safe_display(&custom.raw_overrides);
        // An unknown peer participates in shared overrides even if we
        // cannot address it. Keep that app's per-user editor read-only.
        if peers.iter().all(|peer| peer.check().is_ok())
            && let Ok(reset) = keyfile::patch(file.text(), None)
        {
            editable = true;
            can_reset = reset != file.text();
            undo = file.undo();
        }
    }
    Ok(FlatpakReview {
        app: app.clone(),
        peers,
        commit: commit.into(),
        permissions,
        snapshot,
        editable,
        can_reset,
        undo,
    })
}

pub async fn probe_flatpak_permissions(app: &App) -> Result<FlatpakReview, Error> {
    let io = Cli::new()?;
    inspect(&io, &io.store, app).await
}

async fn edit(
    io: &impl Transport,
    store: &Store,
    review: &FlatpakReview,
    action: Action,
) -> Result<Outcome, Error> {
    if !review.editable {
        return Err(Error::UnsafeOverride);
    }
    if let Action::Set(perm, allow) = action
        && (review.permissions.inherited(perm) || review.permissions.value(perm) == allow)
    {
        return Err(Error::Unsupported);
    }
    if action == Action::Reset && !review.can_reset {
        return Err(Error::Unsupported);
    }
    let snapshot = review.snapshot.as_ref().map_err(|e| *e)?;
    let tx = store.apply(snapshot, action)?;
    let readback = inspect(io, store, &review.app).await;
    if let Ok(after) = readback
        && after.commit == review.commit
        && after.snapshot.as_ref() == Ok(&tx.after)
        && tx.check_dirs().is_ok()
        && !matches!(action,Action::Set(perm,allow) if after.permissions.value(perm)!=allow)
    {
        return Ok(Outcome::Permissions(Box::new(after)));
    }
    tx.rollback().map_err(|_| Error::Readback)?;
    Err(Error::RolledBack)
}

async fn instances(io: &impl Transport, app: &App) -> Result<BTreeSet<String>, Error> {
    let raw = io.query(vec!["ps".into(), PS.into()]).await?;
    let mut found = BTreeSet::new();
    for row in raw.lines().filter(|s| !s.is_empty()) {
        let cols: Vec<_> = row.splitn(6, '\t').collect();
        let [instance, id, arch, branch, active] = cols.as_slice() else {
            return Err(Error::Unsupported);
        };
        if *id == app.app_id && *arch == app.arch && *branch == app.branch && *active == app.active
        {
            if instance.is_empty() || !instance.bytes().all(|b| b.is_ascii_digit()) {
                return Err(Error::Unsupported);
            }
            found.insert((*instance).to_string());
        }
    }
    Ok(found)
}

async fn launch(io: &impl Transport, review: &FlatpakReview) -> Result<Outcome, Error> {
    let app = &review.app;
    let spec = build_flatpak_launch_spec(app, &review.commit, Some(system_path()), io.scoped())?;
    let before = instances(io, app).await.ok();
    io.launch(spec)?;
    // Single-instance applications can activate an existing window and
    // return without a new process. ps also lacks an installation column.
    let unique = review
        .peers
        .iter()
        .filter(|p| p.full_ref() == app.full_ref() && p.active == app.active)
        .count()
        == 1;
    if let Some(before) = before
        && unique
    {
        for ms in [150, 400, 800] {
            tokio::time::sleep(Duration::from_millis(ms)).await;
            let Ok(after) = instances(io, app).await else {
                break;
            };
            if !after.is_subset(&before) {
                return Ok(Outcome::Launch { new_instance: true });
            }
        }
    }
    Ok(Outcome::Launch {
        new_instance: false,
    })
}

async fn remove(io: &impl Transport, review: &FlatpakReview) -> Result<Outcome, Error> {
    let app = &review.app;
    let args = vec![
        "uninstall".into(),
        app.scope.as_flag().ok_or(Error::Unsupported)?,
        "--app".into(),
        "--no-related".into(),
        "--noninteractive".into(),
        "-y".into(),
        "--".into(),
        app.full_ref(),
    ];
    let result = io.mutate(args, app.scope != Scope::User).await;
    let after = list(io)
        .await
        .map_err(|_| result.err().unwrap_or(Error::Readback))?;
    let unchanged = after
        .apps
        .iter()
        .filter(|a| a.app_id == app.app_id)
        .eq(review.peers.iter());
    let removed = after
        .apps
        .iter()
        .filter(|a| a.app_id == app.app_id)
        .eq(review.peers.iter().filter(|a| *a != app));
    match result {
        Ok(()) if removed => Ok(Outcome::Removed(after)),
        Err(e) if unchanged => Err(e),
        _ => Err(Error::Readback),
    }
}

async fn execute(
    io: &impl Transport,
    store: &Store,
    review: &FlatpakReview,
    action: Action,
) -> Result<Outcome, Error> {
    if inspect(io, store, &review.app).await? != *review {
        return Err(Error::Changed);
    }
    match action {
        Action::Launch => launch(io, review).await,
        Action::Uninstall => remove(io, review).await,
        _ => edit(io, store, review, action).await,
    }
}

/// Only call after confirmation of the exact review used to render the UI.
pub async fn apply_flatpak_action(
    review: &FlatpakReview,
    action: Action,
) -> Result<Outcome, Error> {
    let io = Cli::new()?;
    execute(&io, &io.store, review, action).await
}

async fn update(io: &impl Transport, report: &Report) -> Result<Report, Error> {
    if !report.can_update() {
        return Err(Error::Unsupported);
    }
    if &list(io).await? != report {
        return Err(Error::Changed);
    }
    let scopes: BTreeSet<_> = report.apps.iter().map(|app| &app.scope).collect();
    for (index, scope) in scopes.into_iter().enumerate() {
        let args = vec![
            "update".into(),
            scope.as_flag().ok_or(Error::Unsupported)?,
            "--noninteractive".into(),
            "-y".into(),
        ];
        if let Err(error) = io.mutate(args, *scope != Scope::User).await {
            return Err(if index == 0 { error } else { Error::Partial });
        }
    }
    list(io).await.map_err(|_| Error::Readback)
}

/// Update apps and runtimes only in installations shown at confirmation.
pub async fn update_all_flatpaks(report: &Report) -> Result<Report, Error> {
    update(&Cli::new()?, report).await
}

#[cfg(test)]
#[path = "workflow_tests.rs"]
mod tests;
