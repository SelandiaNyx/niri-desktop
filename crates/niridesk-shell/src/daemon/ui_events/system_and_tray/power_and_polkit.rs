//! Studio process-exit reconciliation, system power execution, and Polkit authentication
//! submission/cancellation handlers for `daemon::ui_events::system_and_tray`.
//!
//! ## What This File Owns
//! - Reconciling `StudioProcessExited` against live Niri window tracking.
//! - Forwarding power actions and Polkit authentication responses to the backend worker.
//! - Retiring the Polkit overlay and scheduling keyboard-mode flush + deferred unmap.
//!
//! ## What This File Does NOT Own
//! - Polkit prompt presentation (`backend_updates`) or radio/tray events (sibling modules).
//!
//! ## Concurrency & Safety Invariants
//! - The `RefCell` borrow on `rc_coord` is dropped before `schedule_keyboard_mode_flush` and
//!   `schedule_deferred_unmap` on `CancelPolkitPrompt`.

use std::cell::RefCell;
use std::rc::Rc;

use niridesk_ipc::DaemonEvent;

use crate::daemon::ui_events::retire_polkit_locked;
use crate::daemon::{STUDIO_APP_ID, ShellCoordinator};
use crate::state::{BackendCommand, UiEvent};

pub(super) fn is_studio_app_id(app_id: Option<&str>) -> bool {
    app_id.is_some_and(|id| id.eq_ignore_ascii_case(STUDIO_APP_ID))
}

pub(super) fn resolve_polkit_cancel_cookie(requested: String, active: Option<String>) -> String {
    let trimmed = requested.trim();
    if !trimmed.is_empty() {
        trimmed.to_string()
    } else {
        active.unwrap_or_default()
    }
}

pub(super) fn handle_power_or_polkit_event(rc_coord: &Rc<RefCell<ShellCoordinator>>, ev: UiEvent) {
    match ev {
        UiEvent::StudioProcessExited { pid: _ } => {
            let mut guard = rc_coord.borrow_mut();
            let still_on_niri = guard.model.niri.connected
                && guard
                    .model
                    .niri
                    .windows
                    .values()
                    .any(|w| is_studio_app_id(w.app_id.as_deref()));
            if !still_on_niri {
                let was_open = guard.open_interactive.remove("niridesk-studio");
                guard.studio_logical_open = false;
                guard.studio_seen_on_niri = false;
                guard.sync_snapshot_surfaces();
                if was_open {
                    let _ = guard.event_tx.send(DaemonEvent::SurfaceVisibilityChanged {
                        surface: "niridesk-studio".to_string(),
                        visible: false,
                    });
                }
            }
        }
        UiEvent::ExecutePowerAction(kind) => {
            rc_coord
                .borrow()
                .backend
                .send(BackendCommand::ExecutePower(kind));
        }
        UiEvent::SubmitPolkitAuth {
            username,
            cookie,
            password,
        } => {
            rc_coord
                .borrow()
                .backend
                .send(BackendCommand::AuthenticatePolkit {
                    username,
                    cookie,
                    password,
                });
        }
        UiEvent::CancelPolkitPrompt { cookie } => {
            let (seq, win) = {
                let mut guard = rc_coord.borrow_mut();
                let active_cookie = guard.polkit.active_cookie();
                let cancel_cookie = resolve_polkit_cancel_cookie(cookie, active_cookie);
                if !cancel_cookie.is_empty() {
                    guard
                        .backend
                        .send(BackendCommand::CancelPolkit { cookie: cancel_cookie });
                }
                retire_polkit_locked(&mut guard)
            };
            ShellCoordinator::schedule_keyboard_mode_flush(rc_coord);
            ShellCoordinator::schedule_deferred_unmap(rc_coord, "niridesk-polkit", seq, win);
        }
        _ => {}
    }
}
