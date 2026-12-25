//! Status snapshot syncing, pointer media hit-testing/dispatch, hot-unplug global removal,
//! and keyboard event translation for `LockerState`.
//!
//! - **Owns**: finite pointer coordinate validation, hover-clear redraw triggers on
//!   output/seat removal, media control dispatch, and XKB key action handling with immediate
//!   zeroization of decoded UTF-8 input buffers.
//! - **Does not own**: surface rendering (`render_outputs.rs`) or PAM thread spawning
//!   (`auth_pam.rs`).

use std::time::Instant;

use super::LockerState;
use crate::media_status::MediaControlAction;
use crate::xkb::KeyPressAction;

/// Returns `true` only when both logical pointer coordinates are finite numbers (`!NaN && !Inf`).
pub(super) fn is_finite_pointer_point(lx: f64, ly: f64) -> bool {
    lx.is_finite() && ly.is_finite()
}

impl LockerState {
    pub(in crate::wayland_locker) fn sync_status_snapshot(&mut self) {
        let Some(worker) = self.status_worker.as_ref() else {
            return;
        };
        let next = worker.snapshot();
        if next != self.status_snapshot {
            self.status_snapshot = next;
            if self.status_snapshot.media.is_none() && self.hovered_media_btn.is_some() {
                self.hovered_media_btn = None;
            }
            self.needs_redraw = true;
        }
    }

    pub(in crate::wayland_locker) fn hit_test_pointer_media_button(
        &self,
    ) -> Option<MediaControlAction> {
        if self.hide_media || self.status_snapshot.media.is_none() {
            return None;
        }
        let (lx, ly) = self.pointer_logical_pos;
        if !is_finite_pointer_point(lx, ly) {
            return None;
        }
        let out_name = self.pointer_output?;
        let out = self.outputs.get(&out_name)?;
        let targets = out.media_hit_targets?;
        let (px, py) = out.logical_to_physical_point(lx, ly);
        targets.hit_test(px, py)
    }

    pub(in crate::wayland_locker) fn update_pointer_hover(&mut self) {
        let next = self.hit_test_pointer_media_button();
        if next != self.hovered_media_btn {
            self.hovered_media_btn = next;
            self.needs_redraw = true;
        }
    }

    pub(in crate::wayland_locker) fn dispatch_media_action(&mut self, action: MediaControlAction) {
        if self.hide_media || self.verifying {
            return;
        }
        let target_bus = self
            .status_snapshot
            .media
            .as_ref()
            .map(|m| m.bus_name.clone());
        if let Some(worker) = self.status_worker.as_ref() {
            worker.send_media_command(action.to_media_command(), target_bus);
        }
    }

    pub(in crate::wayland_locker) fn handle_global_remove(&mut self, name: u32) {
        let mut idx = 0;
        while idx < self.pending_outputs.len() {
            if self.pending_outputs[idx].0 == name {
                let (_, wl_out) = self.pending_outputs.remove(idx);
                if wayland_client::Proxy::version(&wl_out) >= 3 {
                    wl_out.release();
                }
            } else {
                idx += 1;
            }
        }
        if self.pointer_output == Some(name) {
            self.pointer_output = None;
            if self.hovered_media_btn.take().is_some() {
                self.needs_redraw = true;
            }
        }
        if let Some(removed) = self.outputs.remove(&name) {
            removed.destroy_all();
        }
        if self.seat_global_name == Some(name) {
            self.seat_global_name = None;
            self.seat = None;
            self.held_backspace_key = None;
            self.held_backspace_since = None;
            self.last_backspace_repeat = None;
            self.pointer_output = None;
            if self.hovered_media_btn.take().is_some() {
                self.needs_redraw = true;
            }
            if let Some(kbd) = self.keyboard.take()
                && wayland_client::Proxy::version(&kbd) >= 3
            {
                kbd.release();
            }
            if let Some(ptr) = self.pointer.take()
                && wayland_client::Proxy::version(&ptr) >= 3
            {
                ptr.release();
            }
        }
    }

    pub(in crate::wayland_locker) fn handle_key_event(&mut self, key: u32, pressed: bool) {
        if !pressed {
            if self.held_backspace_key == Some(key) || self.xkb.is_backspace_key(key) {
                self.held_backspace_key = None;
                self.held_backspace_since = None;
                self.last_backspace_repeat = None;
            }
            return;
        }
        if self.verifying {
            return;
        }

        // Hardware media keys (`XF86AudioPlay`/`Pause`/`Next`/`Prev`) never mutate the password
        // buffer or clear error banners.
        if let Some(media_cmd) = self.xkb.media_key_command(key) {
            if !self.hide_media
                && let Some(worker) = self.status_worker.as_ref()
            {
                let target_bus = self
                    .status_snapshot
                    .media
                    .as_ref()
                    .map(|m| m.bus_name.clone());
                worker.send_media_command(media_cmd, target_bus);
            }
            return;
        }

        match self.xkb.translate_key_press(key) {
            KeyPressAction::Submit => {
                self.error_started = None;
                self.last_error_message = None;
                self.held_backspace_key = None;
                self.held_backspace_since = None;
                self.last_backspace_repeat = None;
                self.submit_password();
            }
            KeyPressAction::Clear => {
                self.error_started = None;
                self.last_error_message = None;
                self.held_backspace_key = None;
                self.held_backspace_since = None;
                self.last_backspace_repeat = None;
                self.xkb.reset_compose();
                self.password.clear();
                self.needs_redraw = true;
            }
            KeyPressAction::Backspace => {
                self.error_started = None;
                self.last_error_message = None;
                self.held_backspace_key = Some(key);
                self.held_backspace_since = Some(Instant::now());
                self.last_backspace_repeat = None;
                let _ = self.password.pop_char();
                self.needs_redraw = true;
            }
            KeyPressAction::InsertText(mut text) => {
                self.error_started = None;
                self.last_error_message = None;
                let changed = self.password.push_utf8(&text);
                // Zeroize temporary decoded UTF-8 string immediately.
                // SAFETY: Zeroing valid UTF-8 bytes yields valid NUL UTF-8 bytes.
                unsafe {
                    crate::security::volatile_zeroize(text.as_bytes_mut());
                }
                if changed {
                    self.needs_redraw = true;
                }
            }
            KeyPressAction::NoOp => {}
        }
    }
}
