//! The Shell scene hub lives in one coordinator. CLI and Omni-Ray only open
//! a Studio review. Inspect stores one expiring review, confirm consumes its
//! exact ticket once. GTK never opens a settings file or touches D-Bus.
//! Neither a disconnect nor a partial reply starts an offline fallback.

mod idle;
mod project;
#[cfg(test)]
mod tests;

use crate::{
    daemon::{ShellCoordinator, theme_engine::preferences::Reply, ui_events::handle_ui_event},
    state::UiEvent,
};
pub(in crate::daemon) use idle::toggle_idle;
use niridesk_ipc::{
    DaemonRequest, DaemonResponse, ErrorCode, SceneAction, SceneGoal, SceneReview, SceneStage,
    StudioTab,
};
use niridesk_sys::desktop_modes::{SceneLive, ScenePlan, SceneTransaction, scene_nonce};
use std::{
    cell::{Cell, RefCell},
    rc::{Rc, Weak},
    time::{Duration, Instant},
};
use tokio::sync::oneshot;

type Coordinator = Rc<RefCell<ShellCoordinator>>;
type Session = Weak<RefCell<ShellCoordinator>>;
const PREVIEW_TTL: Duration = Duration::from_secs(90);
const LINK_TTL: Duration = Duration::from_secs(15);

#[derive(Default)]
pub(in crate::daemon) struct SceneHub {
    quiet_generation: u64,
    rail_generation: u64,
    session: Option<[u8; 32]>,
    link: Option<(Instant, SceneGoal)>,
    review: Option<(Instant, ScenePlan)>,
    busy: bool,
}

impl SceneHub {
    /// External toggles relinquish that one transient field. A scene
    /// dispatches its own UI events inside the synchronous guard below.
    pub(in crate::daemon) fn quiet_changed(&mut self) {
        if !is_sub_osd_suppressed() {
            self.quiet_generation = self.quiet_generation.saturating_add(1);
        }
    }

    pub(in crate::daemon) fn rail_changed(&mut self) {
        if !is_sub_osd_suppressed() {
            self.rail_generation = self.rail_generation.saturating_add(1);
        }
    }

    fn resolve(&mut self, goal: Option<SceneGoal>) -> Option<SceneGoal> {
        goal.or(self
            .link
            .take()
            .filter(|(created, _)| created.elapsed() < LINK_TTL)
            .map(|(_, goal)| goal))
    }

    fn take(&mut self, revision: [u8; 32]) -> Option<ScenePlan> {
        if self
            .review
            .as_ref()
            .is_some_and(|(_, p)| p.review().revision == revision)
        {
            return self
                .review
                .take()
                .filter(|(created, _)| created.elapsed() < PREVIEW_TTL)
                .map(|(_, p)| p);
        }
        None
    }
}

// This guard is held only around a synchronous, verified UI toggle.
// Never carry another request's OSD suppression across an async boundary.
thread_local! {
    static SUPPRESS_SUB_OSD: Cell<bool> = const { Cell::new(false) };
}

pub(in crate::daemon) fn is_sub_osd_suppressed() -> bool {
    SUPPRESS_SUB_OSD.with(Cell::get)
}

struct SuppressSubOsdGuard {
    prev: bool,
}

impl SuppressSubOsdGuard {
    fn enter() -> Self {
        let prev = SUPPRESS_SUB_OSD.with(|flag| {
            let old = flag.get();
            flag.set(true);
            old
        });
        Self { prev }
    }
}

impl Drop for SuppressSubOsdGuard {
    fn drop(&mut self) {
        SUPPRESS_SUB_OSD.with(|flag| flag.set(self.prev));
    }
}

pub(super) fn defer(
    rc: &Coordinator,
    request: &DaemonRequest,
    reply: &mut Option<oneshot::Sender<DaemonResponse>>,
) -> bool {
    match request {
        DaemonRequest::Scene(action) => queue(rc, *action, Reply(reply.take())),
        DaemonRequest::IdleToggle if !rc.borrow().model.ephemeral => {
            toggle_idle(rc, Reply(reply.take()))
        }
        _ => return false,
    }
    true
}

pub(super) fn open_legacy(rc: &Coordinator, action: &str) -> DaemonResponse {
    match SceneGoal::from_slug(action) {
        Some(goal) => open(rc, goal),
        None => DaemonResponse::Error {
            code: ErrorCode::InvalidArgument,
            message: "invalid_scene".into(),
        },
    }
}

fn open(rc: &Coordinator, goal: SceneGoal) -> DaemonResponse {
    if !rc.borrow().model.ephemeral {
        rc.borrow_mut().scenes.link = Some((Instant::now(), goal));
        handle_ui_event(
            rc,
            UiEvent::OpenStudioCard {
                tab: StudioTab::Home,
                card_id: "home-modes".into(),
            },
        );
    }
    DaemonResponse::Ack {
        message: "scene_review_requested".into(),
    }
}

fn queue(rc: &Coordinator, action: SceneAction, reply: Reply) {
    if let SceneAction::Quiet { before } = action {
        // The Home shortcut and the scene share one serialized GTK
        // transition. An old tile never toggles an unseen state.
        if rc.borrow().scenes.busy
            || rc.borrow().model.ephemeral
            || rc.borrow().model.snapshot.dnd_enabled != before
        {
            reply.rejected();
            return;
        }
        handle_ui_event(rc, UiEvent::ToggleDnd);
        let state = rc.borrow().model.snapshot.clone();
        if state.dnd_enabled == before {
            reply.rejected();
        } else {
            reply.finish(DaemonResponse::StateSnapshot(Box::new(state)));
        }
        return;
    }
    if let SceneAction::Open(goal) = action {
        reply.finish(open(rc, goal));
        return;
    }
    {
        let mut g = rc.borrow_mut();
        if g.model.ephemeral || g.scenes.busy {
            reply.rejected();
            return;
        }
        g.scenes.busy = true;
    }
    let weak = Rc::downgrade(rc);
    glib::MainContext::default().spawn_local(async move {
        let result = match action {
            SceneAction::Inspect(goal) => inspect(&weak, goal).await,
            SceneAction::Confirm { revision } => confirm(&weak, revision, &reply).await,
            SceneAction::Open(_) | SceneAction::Quiet { .. } => None,
        };
        if let Some(rc) = weak.upgrade() {
            rc.borrow_mut().scenes.busy = false;
            if let Some(review) = result
                && review.stage == SceneStage::Completed
                && review.skipped.is_empty()
                && let Some(goal @ (SceneGoal::Apply(_) | SceneGoal::Undo)) = review.goal
            {
                let g = rc.borrow();
                g.present_desktop_mode_osd(goal.as_slug(), g.model.locale());
            }
        }
        match result {
            Some(review) => reply.finish(DaemonResponse::SceneReview(review)),
            None => reply.rejected(),
        }
    });
}

async fn inspect(weak: &Session, goal: Option<SceneGoal>) -> Option<SceneReview> {
    let (goal, session) = {
        let rc = weak.upgrade()?;
        let hub = &mut rc.borrow_mut().scenes;
        (hub.resolve(goal), hub.session)
    };
    let session = match session {
        Some(session) => session,
        None => {
            let nonce = gio::spawn_blocking(scene_nonce).await.ok()?.ok()?;
            weak.upgrade()?.borrow_mut().scenes.session = Some(nonce);
            nonce
        }
    };
    // Merely building the dashboard must not start a power service or
    // request an inhibitor. Only an explicit goal needs live probes.
    let live = project::observe(weak, session, goal).await?;
    let plan = gio::spawn_blocking(move || {
        ScenePlan::inspect_in(&niridesk_sys::state_root_dir(), Some(live), goal)
    })
    .await
    .ok()?
    .ok()?;
    let view = plan.review();
    if view.stage == SceneStage::Ready {
        weak.upgrade()?.borrow_mut().scenes.review = Some((Instant::now(), plan));
    }
    Some(view)
}

fn changed() -> SceneReview {
    SceneReview {
        stage: SceneStage::Changed,
        ..Default::default()
    }
}

async fn confirm(weak: &Session, revision: [u8; 32], reply: &Reply) -> Option<SceneReview> {
    let (plan, session) = {
        let rc = weak.upgrade()?;
        let hub = &mut rc.borrow_mut().scenes;
        let Some(plan) = hub.take(revision) else {
            return Some(changed());
        };
        (plan, hub.session?)
    };
    let view = plan.review();
    let live = project::observe(weak, session, view.goal).await?;
    if reply.0.as_ref().is_none_or(oneshot::Sender::is_closed) {
        return Some(changed());
    }
    let Ok(mut tx) = gio::spawn_blocking(move || SceneTransaction::begin(plan, Some(live)))
        .await
        .ok()?
    else {
        return Some(changed());
    };
    // A scene choosing an already-quiet session takes over the manual
    // preference. Exiting automatic game mode must not turn it back off.
    if matches!(view.goal, Some(SceneGoal::Apply(_)))
        && view.target.quiet == Some(true)
        && live.quiet
    {
        let rc = weak.upgrade()?;
        let mut guard = rc.borrow_mut();
        if !guard.model.snapshot.dnd_enabled {
            return Some(changed());
        }
        guard.model.perf_dnd_owned = false;
    }
    let mut acknowledgment = None;
    loop {
        // A started command always gets its readback. If the caller leaves,
        // stop before another side effect. No lease or borrow spans a new
        // review by this session.
        let closed =
            reply.0.as_ref().is_none_or(oneshot::Sender::is_closed) || weak.strong_count() == 0;
        let (next, command) = gio::spawn_blocking(move || {
            let mut worker = tx;
            let result = (|| {
                if let Some(result) = acknowledgment {
                    worker.acknowledge(result)?;
                }
                if closed {
                    return Err(std::io::ErrorKind::Interrupted.into());
                }
                worker.next_command()
            })();
            (worker, result)
        })
        .await
        .ok()?;
        tx = next;
        match command {
            Ok(Some(command)) => acknowledgment = Some(project::perform(weak, command).await),
            Ok(None) => return Some(tx.review()),
            Err(_) => {
                return Some(SceneReview {
                    stage: SceneStage::Incomplete,
                    ..tx.review()
                });
            }
        }
    }
}
