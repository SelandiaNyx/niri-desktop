//! Compound `DesktopMode` switching, undo snapshot persistence, and sub-OSD suppression guard.
//!
//! ## What This Module Owns
//! - `is_sub_osd_suppressed`: thread-local flag preventing redundant intermediate OSD pills during
//!   compound `DesktopMode` sub-request fan-out.
//! - `handle_desktop_mode_with_dispatch`: executes `focus|gaming|presentation|eco|undo` against an
//!   explicit snapshot path and dispatcher callback, retaining the undo snapshot on partial
//!   failure and preserving night-light schedule/kelvin metadata cleanly.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use niridesk_ipc::{DaemonRequest, DaemonResponse, ErrorCode};

use crate::daemon::ShellCoordinator;

thread_local! {
    static SUPPRESS_SUB_OSD: Cell<bool> = const { Cell::new(false) };
}

/// Returns `true` while dispatching compound `DesktopMode` sub-requests so individual
/// `DND`/`IdleInhibit`/`PerfSet` handlers do not flash redundant intermediate OSD pills right
/// before `DesktopMode` presents its unified confirmation pill.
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

/// Dispatch all planned `DesktopMode` sub-requests while counting successes and recording every
/// `DaemonResponse::Error` instead of discarding failures.
fn dispatch_desktop_mode_sub_requests<F>(
    rc_coord: &Rc<RefCell<ShellCoordinator>>,
    sub_reqs: Vec<DaemonRequest>,
    mut dispatch_sub: F,
) -> (usize, Vec<String>)
where
    F: FnMut(&Rc<RefCell<ShellCoordinator>>, DaemonRequest) -> DaemonResponse,
{
    let _suppress = SuppressSubOsdGuard::enter();
    let mut applied = 0usize;
    let mut errors = Vec::new();
    for sub in sub_reqs {
        match dispatch_sub(rc_coord, sub) {
            DaemonResponse::Error { code, message } => {
                errors.push(format!("{code:?}: {message}"));
            }
            _ => {
                applied += 1;
            }
        }
    }
    (applied, errors)
}

/// Execute `DaemonRequest::DesktopMode` against an explicit snapshot path and sub-request
/// dispatcher so unit tests can verify partial-failure undo retention and night-light field
/// preservation deterministically without touching host `~/.local/state`.
pub(in crate::daemon) fn handle_desktop_mode_with_dispatch<F>(
    rc_coord: &Rc<RefCell<ShellCoordinator>>,
    action: &str,
    snap_path: &std::path::Path,
    persist_snapshot: bool,
    dispatch_sub: F,
) -> DaemonResponse
where
    F: FnMut(&Rc<RefCell<ShellCoordinator>>, DaemonRequest) -> DaemonResponse,
{
    let norm = action.trim().to_ascii_lowercase();
    // Sync live enabled/kelvin while preserving schedule/start_hour/end_hour from `user_state`.
    let (shell_snap, nl_state) = {
        let g = rc_coord.borrow();
        let mut nl = g.model.user_state.night_light;
        nl.enabled = g.model.night_light_enabled;
        nl.kelvin = g.model.night_light_kelvin.clamp(2500, 6500) as u16;
        (g.model.snapshot.clone(), nl)
    };

    if norm == "undo" || norm == "restore" {
        let saved = if persist_snapshot {
            niridesk_sys::desktop_modes::load_desktop_mode_snapshot_from(snap_path)
        } else {
            None
        };
        if let Some(prev) = saved {
            let target = prev.to_restore_target();
            let sub_reqs = niridesk_sys::desktop_modes::plan_desktop_mode_requests(
                &shell_snap,
                Some(nl_state.enabled),
                &target,
            );
            let (applied, errors) =
                dispatch_desktop_mode_sub_requests(rc_coord, sub_reqs, dispatch_sub);
            if !errors.is_empty() {
                // Retain the undo snapshot on partial failure so the user does not lose their
                // restore point and can retry once the failing subsystem recovers.
                return DaemonResponse::Error {
                    code: ErrorCode::InternalError,
                    message: format!(
                        "mode=undo partial_failure applied={applied} failed={}: {}",
                        errors.len(),
                        errors.join("; ")
                    ),
                };
            }
            // `plan_desktop_mode_requests` omits `kelvin` when restoring `night_light_enabled =
            // false`, so restore the saved kelvin explicitly while keeping schedule metadata.
            {
                let restored_kelvin = prev.night_light_kelvin.clamp(2500, 6500);
                let mut g = rc_coord.borrow_mut();
                g.model.night_light_kelvin = u32::from(restored_kelvin);
                g.model.user_state.night_light.kelvin = restored_kelvin;
            }
            if persist_snapshot
                && let Err(err) =
                    niridesk_sys::desktop_modes::clear_desktop_mode_snapshot_at(snap_path)
            {
                return DaemonResponse::Error {
                    code: ErrorCode::InternalError,
                    message: format!(
                        "mode=undo applied={applied} snapshot_clear_failed: {err}"
                    ),
                };
            }
            let loc = rc_coord.borrow().model.locale();
            rc_coord.borrow().present_desktop_mode_osd("undo", loc);
            DaemonResponse::Ack {
                message: format!("mode=undo applied={applied}"),
            }
        } else {
            DaemonResponse::Ack {
                message: "mode=none".to_string(),
            }
        }
    } else if let Some(profile) =
        niridesk_sys::desktop_modes::DesktopModeProfile::from_slug(&norm)
    {
        if persist_snapshot {
            let existing = niridesk_sys::desktop_modes::load_desktop_mode_snapshot_from(snap_path);
            let next_snap = niridesk_sys::desktop_modes::DesktopModeSnapshot::next_for_mode(
                existing,
                profile,
                &shell_snap,
                &nl_state,
                None,
            );
            if let Err(err) =
                niridesk_sys::desktop_modes::save_desktop_mode_snapshot_to(snap_path, &next_snap)
            {
                return DaemonResponse::Error {
                    code: ErrorCode::InternalError,
                    message: format!(
                        "mode={} snapshot_save_failed: {err}",
                        profile.as_slug()
                    ),
                };
            }
        }
        // Keep `model.user_state.night_light` metadata intact while ensuring live values match.
        rc_coord.borrow_mut().model.user_state.night_light = nl_state;

        let target = profile.target_state();
        let sub_reqs = niridesk_sys::desktop_modes::plan_desktop_mode_requests(
            &shell_snap,
            Some(nl_state.enabled),
            &target,
        );
        let (applied, errors) =
            dispatch_desktop_mode_sub_requests(rc_coord, sub_reqs, dispatch_sub);
        if !errors.is_empty() {
            return DaemonResponse::Error {
                code: ErrorCode::InternalError,
                message: format!(
                    "mode={} partial_failure applied={applied} failed={}: {}",
                    profile.as_slug(),
                    errors.len(),
                    errors.join("; ")
                ),
            };
        }
        let loc = rc_coord.borrow().model.locale();
        rc_coord
            .borrow()
            .present_desktop_mode_osd(profile.as_slug(), loc);
        DaemonResponse::Ack {
            message: format!("mode={} applied={applied}", profile.as_slug()),
        }
    } else {
        DaemonResponse::Error {
            code: ErrorCode::InvalidArgument,
            message: format!(
                "unknown desktop mode '{action}' (expected focus|gaming|presentation|eco|undo)"
            ),
        }
    }
}
