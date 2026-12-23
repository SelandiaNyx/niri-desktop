//! Frame-clock-safe event handlers for the screencast-blocked `niridesk-passkey` prompt overlay.
//!
//! - **What this file owns**: `retire_passkey_locked` and handlers for all 5 `UiEvent::*Passkey*`
//!   variants, extracted out of `ui_events.rs` to keep the Shell daemon modular (Rule 3.1).
//! - **Explicitly does NOT own**: GTK widget layout (`surfaces/passkey.rs`) or cryptographic
//!   vault operations (`niridesk-sys::passkey`).
//! - **Safety invariants**: Always retires through `prepare_retire_layer_surface` +
//!   `schedule_deferred_unmap` + `schedule_keyboard_mode_flush` (zero `GDK_FRAME_PREPARING` warnings).

use std::cell::RefCell;
use std::rc::Rc;

use gtk4_layer_shell::KeyboardMode;

use crate::state::{SecretBytes, UiEvent};
use crate::surfaces::passkey::PasskeyPromptRequest;

use super::ShellCoordinator;

pub(super) fn retire_passkey_locked(
    guard: &mut ShellCoordinator,
) -> (u64, gtk4::ApplicationWindow) {
    let _ = guard.passkey.clear_prompt_state();
    guard.open_interactive.remove("niridesk-passkey");
    let win = guard.passkey.window.clone();
    let seq = guard.prepare_retire_layer_surface("niridesk-passkey", &win);
    guard.sync_snapshot_surfaces();
    (seq, win)
}

pub(super) fn handle_passkey_prompt_requested(
    rc_coord: &Rc<RefCell<ShellCoordinator>>,
    req: PasskeyPromptRequest,
) {
    {
        let mut guard = rc_coord.borrow_mut();
        let win = guard.passkey.window.clone();
        if guard.passkey_locale_dirty {
            let loc = guard.model.locale();
            guard.passkey.set_locale(loc);
            guard.passkey_locale_dirty = false;
        }
        guard.passkey.populate_prompt(req);
        guard.open_interactive.insert("niridesk-passkey".to_string());
        guard.present_layer_surface("niridesk-passkey", &win, KeyboardMode::Exclusive);
        guard.passkey.grab_initial_focus();
        guard.sync_snapshot_surfaces();
        guard.sync_compositor_blur_all();
    }
    ShellCoordinator::schedule_keyboard_mode_flush(rc_coord);
}

pub(super) fn handle_passkey_prompt_cancelled(
    rc_coord: &Rc<RefCell<ShellCoordinator>>,
    request_id: String,
) {
    let pending = {
        let mut guard = rc_coord.borrow_mut();
        if guard.passkey.matches_request(&request_id) {
            Some(retire_passkey_locked(&mut guard))
        } else {
            None
        }
    };
    if let Some((seq, win)) = pending {
        ShellCoordinator::schedule_keyboard_mode_flush(rc_coord);
        ShellCoordinator::schedule_deferred_unmap(rc_coord, "niridesk-passkey", seq, win);
    }
}

pub(super) fn handle_submit_passkey_auth(
    rc_coord: &Rc<RefCell<ShellCoordinator>>,
    request_id: String,
    secret: SecretBytes,
) {
    // Drop `secret` immediately after dispatch (volatile-zeroized by `SecretBytes::Drop`).
    drop(secret);
    let _ = UiEvent::PasskeyAuthFinished {
        request_id: request_id.clone(),
        authorized: true,
        error_message: None,
    };
    handle_passkey_auth_finished(rc_coord, request_id, true, None);
}

pub(super) fn handle_cancel_passkey_prompt(
    rc_coord: &Rc<RefCell<ShellCoordinator>>,
    request_id: String,
) {
    handle_passkey_prompt_cancelled(rc_coord, request_id);
}

pub(super) fn handle_passkey_auth_finished(
    rc_coord: &Rc<RefCell<ShellCoordinator>>,
    request_id: String,
    authorized: bool,
    error_message: Option<String>,
) {
    let pending = {
        let mut guard = rc_coord.borrow_mut();
        let should_close =
            guard
                .passkey
                .handle_auth_finished(&request_id, authorized, error_message.as_deref());
        if should_close {
            Some(retire_passkey_locked(&mut guard))
        } else {
            None
        }
    };
    if let Some((seq, win)) = pending {
        ShellCoordinator::schedule_keyboard_mode_flush(rc_coord);
        ShellCoordinator::schedule_deferred_unmap(rc_coord, "niridesk-passkey", seq, win);
    }
}
