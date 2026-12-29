//! GTK-side performance projection. Queue once and publish only the
//! audited worker result. Preview sessions model legacy UI changes in
//! memory and never issue a service call or a verified profile receipt.

use crate::{
    daemon::{ShellCoordinator, ipc_dispatch},
    state::{BackendCommand, PerformanceOp, PerformanceRequest},
};
use niridesk_ipc::{DaemonEvent, DaemonResponse, PerfMode};
use niridesk_sys::PerfTransitionOutcome;
use tokio::sync::oneshot;

pub(in crate::daemon) fn queue(
    guard: &ShellCoordinator,
    operation: PerformanceOp,
    reply: Option<oneshot::Sender<DaemonResponse>>,
    announce: bool,
) {
    let request = PerformanceRequest::new(operation, reply, announce);
    if guard.model.ephemeral {
        request.reject();
        return;
    }
    if let Err(error) = guard
        .backend
        .cmd_tx
        .send(BackendCommand::Performance(request))
        && let BackendCommand::Performance(request) = error.0
    {
        if request.reply.is_none() {
            failed(guard);
        }
        request.reject();
    }
}

pub(super) fn command(guard: &mut ShellCoordinator, operation: PerformanceOp) {
    let announce = !ipc_dispatch::is_sub_osd_suppressed();
    if !guard.model.ephemeral {
        queue(guard, operation, None, announce);
        return;
    }
    let state = &guard.model.snapshot;
    let (mode, auto_enabled) = match operation {
        PerformanceOp::Set(mode, auto) => (mode, auto.unwrap_or(state.perf_auto)),
        PerformanceOp::Cycle => (state.perf_mode.next(), state.perf_auto),
        PerformanceOp::Auto(value) => (state.perf_mode, value.unwrap_or(!state.perf_auto)),
        PerformanceOp::Review(_)
        | PerformanceOp::Scene { .. }
        | PerformanceOp::SceneInspect
        | PerformanceOp::SceneUndo { .. }
        | PerformanceOp::Reload => return,
    };
    apply(
        guard,
        PerfTransitionOutcome {
            mode,
            auto_enabled,
            temporary_game: false,
            gaming_dnd: false,
            pause_wallpaper: false,
            mute_wallpaper: false,
        },
        announce,
        false,
    );
}

pub(super) fn failed(guard: &ShellCoordinator) {
    guard.storage_warning(
        "无法确认性能设置。请在控制中心查看电源服务和当前档位。",
        "Performance change unconfirmed. Check the power service and current profile in Studio.",
    );
}

/// A repeated state or wallpaper update cannot reacquire DND after the
/// user disabled it. Never clear a pre-existing or manually chosen value.
fn dnd_change(requested: &mut bool, owned: &mut bool, current: bool, next: bool) -> Option<bool> {
    if std::mem::replace(requested, next) == next {
        return None;
    }
    if next {
        *owned = !current;
        (*owned).then_some(true)
    } else {
        (std::mem::take(owned) && current).then_some(false)
    }
}

pub(super) fn apply(
    guard: &mut ShellCoordinator,
    outcome: PerfTransitionOutcome,
    announce: bool,
    preserve_quiet: bool,
) {
    let mode = outcome.mode;
    let auto_enabled = outcome.auto_enabled;
    let state = &mut guard.model;
    let changed = state.snapshot.perf_mode != mode || state.snapshot.perf_auto != auto_enabled;
    state.snapshot.perf_mode = mode;
    state.snapshot.perf_auto = auto_enabled;
    state.user_state.performance.auto_dynamic = auto_enabled;
    if !outcome.temporary_game {
        state.user_state.performance.mode = mode.as_slug().to_owned();
        if mode != PerfMode::Gaming {
            state.user_state.performance.work_mode = mode.as_slug().to_owned();
        }
    }
    if preserve_quiet {
        // The scene reviewed notifications separately. Entering or leaving
        // Gaming cannot infer a new preference from its power transition.
        state.perf_dnd_owned = false;
        state.perf_dnd_requested = outcome.gaming_dnd;
    }
    let dnd = dnd_change(
        &mut state.perf_dnd_requested,
        &mut state.perf_dnd_owned,
        state.snapshot.dnd_enabled,
        outcome.gaming_dnd,
    );
    if let Some(active) = dnd {
        guard.scenes.quiet_changed();
        state.snapshot.dnd_enabled = active;
        if active {
            guard.toast.clear_all();
        }
        if guard.is_surface_key_open("niridesk-notifications") {
            guard.notif_drawer.sync_header_only(&guard.model);
        } else {
            guard.notif_drawer_dirty = true;
        }
    }
    if changed || dnd.is_some() {
        guard.rail.sync_from_model(&guard.model);
        guard.sync_stage_rail_if_changed();
        if guard.is_quick_deck_open() {
            guard.quick_deck.sync_from_model(&guard.model);
        } else {
            guard.quick_deck_dirty = true;
        }
    }
    if changed {
        let _ = guard
            .event_tx
            .send(DaemonEvent::PerfModeChanged { mode, auto_enabled });
    }
    if announce {
        let payload = guard.model.format_osds_for_perf();
        guard.present_osd(&payload);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn automatic_dnd_only_reverses_a_transition_it_still_owns() {
        let (mut requested, mut owned) = (false, false);
        assert_eq!(dnd_change(&mut requested, &mut owned, true, true), None);
        assert_eq!(dnd_change(&mut requested, &mut owned, true, false), None);
        assert_eq!(
            dnd_change(&mut requested, &mut owned, false, true),
            Some(true)
        );
        assert_eq!(
            dnd_change(&mut requested, &mut owned, true, false),
            Some(false)
        );
        assert_eq!(
            dnd_change(&mut requested, &mut owned, false, true),
            Some(true)
        );
        owned = false;
        assert_eq!(dnd_change(&mut requested, &mut owned, false, true), None);
        assert_eq!(dnd_change(&mut requested, &mut owned, true, false), None);
    }
}
