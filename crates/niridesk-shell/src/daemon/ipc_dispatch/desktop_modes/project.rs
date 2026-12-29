//! Live command projection and readback. Only typed, reviewed values can
//! reach this layer. No reloading unrelated settings or accepting queued
//! work as success. A gamma request confirms Shell state, not panel output.

use super::{Reply, SceneGoal, SceneLive, Session, SuppressSubOsdGuard, handle_ui_event, idle};
use crate::{
    daemon::{ShellCoordinator, theme_engine::preferences::NightTask, ui_events::performance},
    state::{PerformanceOp, UiEvent},
};
use niridesk_ipc::{DaemonResponse, PerformanceReview, SceneNight};
use niridesk_sys::{
    AppearanceDocument,
    desktop_modes::{SceneCommand, SceneResult},
};
use std::time::Duration;
use tokio::sync::oneshot;

fn night(g: &ShellCoordinator) -> Option<SceneNight> {
    let kelvin = u16::try_from(g.model.night_light_kelvin).ok()?;
    (2500..=6500).contains(&kelvin).then_some(SceneNight {
        enabled: g.model.night_light_enabled,
        kelvin,
    })
}

async fn profile(weak: &Session, op: PerformanceOp) -> Option<PerformanceReview> {
    let (tx, rx) = oneshot::channel();
    performance::queue(&weak.upgrade()?.borrow(), op, Some(tx), false);
    let response = glib::future_with_timeout(Duration::from_secs(7), rx)
        .await
        .ok()?
        .ok()?;
    if let DaemonResponse::PerformanceReview(view) = response {
        Some(view)
    } else {
        None
    }
}

pub(super) async fn observe(
    weak: &Session,
    session: [u8; 32],
    goal: Option<SceneGoal>,
) -> Option<SceneLive> {
    let awake = if goal.is_some() {
        idle::request(weak, None).await
    } else {
        None
    };
    let performance = if matches!(goal, Some(SceneGoal::Apply(_) | SceneGoal::Undo)) {
        profile(weak, PerformanceOp::SceneInspect).await
    } else {
        None
    };
    let rc = weak.upgrade()?;
    let g = rc.borrow();
    let snap = &g.model.snapshot;
    Some(SceneLive {
        session,
        quiet_generation: g.scenes.quiet_generation,
        rail_generation: g.scenes.rail_generation,
        quiet: snap.dnd_enabled,
        rail: snap.rail_visible,
        telemetry: snap.rail_show_telemetry,
        night: night(&g)?,
        awake,
        performance,
    })
}

pub(super) async fn perform(weak: &Session, command: SceneCommand) -> SceneResult {
    run(weak, command).await.unwrap_or(SceneResult::Unconfirmed)
}

async fn run(weak: &Session, command: SceneCommand) -> Option<SceneResult> {
    let confirmed = match command {
        SceneCommand::Quiet {
            generation,
            before,
            target,
        } => {
            let rc = weak.upgrade()?;
            if rc.borrow().scenes.quiet_generation != generation
                || rc.borrow().model.snapshot.dnd_enabled != before
            {
                return None;
            }
            let _guard = SuppressSubOsdGuard::enter();
            handle_ui_event(&rc, UiEvent::ToggleDnd);
            rc.borrow().model.snapshot.dnd_enabled == target
        }
        SceneCommand::Rail {
            generation,
            before,
            target,
        } => {
            let rc = weak.upgrade()?;
            if rc.borrow().scenes.rail_generation != generation
                || rc.borrow().model.snapshot.rail_visible != before
            {
                return None;
            }
            let _guard = SuppressSubOsdGuard::enter();
            handle_ui_event(&rc, UiEvent::BarToggle);
            rc.borrow().model.snapshot.rail_visible == target
        }
        SceneCommand::Awake { before, target } => {
            idle::request(weak, Some((before, target))).await? == target
        }
        SceneCommand::ReloadTelemetry {
            revision,
            before,
            target,
        } => {
            let exact = gio::spawn_blocking(move || {
                AppearanceDocument::open_in(&niridesk_sys::state_root_dir()).is_ok_and(|d| {
                    d.revision() == revision && d.values().rail_show_telemetry == target
                })
            })
            .await
            .ok()?;
            let rc = weak.upgrade()?;
            let mut g = rc.borrow_mut();
            if !exact || g.model.snapshot.rail_show_telemetry != before {
                return None;
            }
            g.project_scene_telemetry(target);
            g.model.snapshot.rail_show_telemetry == target
        }
        SceneCommand::ReloadNight {
            revision,
            before,
            target,
        } => {
            let (tx, rx) = oneshot::channel();
            {
                let rc = weak.upgrade()?;
                let mut g = rc.borrow_mut();
                if night(&g)? != before {
                    return None;
                }
                g.queue_night(NightTask::Reviewed(revision), Reply(Some(tx)));
            }
            let reply = glib::future_with_timeout(Duration::from_secs(4), rx)
                .await
                .ok()?
                .ok()?;
            matches!(reply, DaemonResponse::Ack { .. })
                && night(&weak.upgrade()?.borrow())? == target
        }
        SceneCommand::Performance {
            revision,
            target,
            undo,
        } => {
            let op = if undo {
                PerformanceOp::SceneUndo { revision }
            } else {
                PerformanceOp::Scene {
                    revision,
                    mode: target.saved.mode,
                    auto_enabled: target.saved.auto_enabled,
                }
            };
            return profile(weak, op).await.map(SceneResult::Performance);
        }
        SceneCommand::Saved => return None,
    };
    confirmed.then_some(SceneResult::Verified)
}
