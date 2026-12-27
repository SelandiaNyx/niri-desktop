//! Keyboard event translation, greeter navigation hotkeys, and active-field editing for
//! `GreeterState`.
//!
//! - **Owns**: `handle_key_event` (hotkey routing, XKB action dispatch, backspace repeat tracking,
//!   control/Bidi/whitespace filtering, UTF-8 byte-boundary caps) and `pop_active_input_char`.
//! - **Does NOT own**: Credential submission / worker messaging (`auth_flow`) or pointer hit-testing
//!   (`pointer_hotplug`).
//! - **Safety & isolation**: Zero-GTK; every transient `InsertText(String)` payload returned by
//!   `libxkbcommon` is unconditionally wiped with `volatile_zeroize` before drop. Input is ignored
//!   while `verifying` or `starting_session` is active, except releasing a held backspace key.

use std::time::Instant;

use niridesk_design::tokens::is_bidi_format_char;
use niridesk_lock::security::volatile_zeroize;
use niridesk_lock::xkb::KeyPressAction;

use super::super::shm_surface::{
    EVDEV_KEY_DOWN, EVDEV_KEY_F2, EVDEV_KEY_F3, EVDEV_KEY_F11, EVDEV_KEY_F12, EVDEV_KEY_TAB,
    EVDEV_KEY_UP,
};
use super::super::state::GreeterState;
use crate::ipc::AuthMessageType;
use crate::power::PowerAction;
use crate::renderer::GreeterFocus;

const MAX_USERNAME_BYTES: usize = 64;
const MAX_VISIBLE_CHALLENGE_BYTES: usize = 256;

/// Append filtered UTF-8 characters into `buf` without exceeding `max_bytes`.
///
/// Rejects Unicode control characters and all 17 canonical Bidi/invisible format scalars so
/// spoofing codepoints cannot enter username or visible PAM challenge inputs. Checks the full
/// encoded byte length of each scalar before pushing so multi-byte characters never overshoot
/// `max_bytes`.
fn append_filtered_input(
    buf: &mut String,
    text: &str,
    max_bytes: usize,
    reject_whitespace: bool,
) -> bool {
    let mut pushed = false;
    for ch in text.chars() {
        if !ch.is_control()
            && !is_bidi_format_char(ch)
            && (!reject_whitespace || !ch.is_whitespace())
            && buf.len().saturating_add(ch.len_utf8()) <= max_bytes
        {
            buf.push(ch);
            pushed = true;
        }
    }
    pushed
}

impl GreeterState {
    pub(in crate::wayland_greeter) fn handle_key_event(&mut self, key: u32, pressed: bool) {
        if !pressed {
            if self.held_backspace_key == Some(key) || self.xkb.is_backspace_key(key) {
                self.held_backspace_key = None;
                self.held_backspace_since = None;
                self.last_backspace_repeat = None;
            }
            return;
        }
        if self.verifying || self.starting_session {
            return;
        }

        // Handle greeter navigation & system hotkeys when no Ctrl/Alt/Super chord is held.
        if !self.xkb.is_ctrl_active() && !self.xkb.is_alt_or_super_active() {
            match key {
                EVDEV_KEY_F2 => {
                    self.cycle_session();
                    return;
                }
                EVDEV_KEY_F3 => {
                    self.cycle_user(1);
                    return;
                }
                EVDEV_KEY_TAB => {
                    self.toggle_username_focus();
                    return;
                }
                EVDEV_KEY_UP if self.focus == GreeterFocus::Username && self.users.len() > 1 => {
                    self.cycle_user(-1);
                    return;
                }
                EVDEV_KEY_DOWN if self.focus == GreeterFocus::Username && self.users.len() > 1 => {
                    self.cycle_user(1);
                    return;
                }
                EVDEV_KEY_F11 => {
                    self.arm_or_execute_power(PowerAction::Reboot);
                    return;
                }
                EVDEV_KEY_F12 => {
                    self.arm_or_execute_power(PowerAction::PowerOff);
                    return;
                }
                _ => {}
            }
        }

        match self.xkb.translate_key_press(key) {
            KeyPressAction::Submit => {
                self.held_backspace_key = None;
                self.held_backspace_since = None;
                let now = Instant::now();
                if let Some(action) = self.active_power_confirm(now) {
                    self.arm_or_execute_power(action);
                    return;
                }
                if self.focus == GreeterFocus::Username {
                    if self.username_text.trim().is_empty()
                        && let Some(u) = self.users.get(self.active_user_idx)
                    {
                        self.username_text = u.username.clone();
                    }
                    self.focus = GreeterFocus::Password;
                    self.needs_redraw = true;
                    return;
                }
                self.submit_credentials();
            }
            KeyPressAction::Clear => {
                self.held_backspace_key = None;
                self.held_backspace_since = None;
                self.xkb.reset_compose();
                if self.pending_power_confirm.take().is_some() {
                    self.needs_redraw = true;
                    return;
                }
                if self.focus == GreeterFocus::Username {
                    if let Some(u) = self.users.get(self.active_user_idx) {
                        self.username_text = u.username.clone();
                    }
                    self.focus = GreeterFocus::Password;
                    self.needs_redraw = true;
                    return;
                }
                if self.active_challenge.is_some() {
                    self.cancel_challenge_if_active();
                    return;
                }
                self.error_started = None;
                self.error_detail = None;
                self.password.clear();
                self.needs_redraw = true;
            }
            KeyPressAction::Backspace => {
                self.pending_power_confirm = None;
                self.error_started = None;
                self.held_backspace_key = Some(key);
                self.held_backspace_since = Some(Instant::now());
                self.last_backspace_repeat = None;
                self.pop_active_input_char();
            }
            KeyPressAction::InsertText(mut text) => {
                self.apply_insert_text(&text);
                // SAFETY: Zeroing UTF-8 bytes yields valid NUL UTF-8 bytes before drop.
                unsafe {
                    volatile_zeroize(text.as_bytes_mut());
                }
            }
            KeyPressAction::NoOp => {}
        }
    }

    pub(in crate::wayland_greeter) fn apply_insert_text(&mut self, text: &str) -> bool {
        self.pending_power_confirm = None;
        self.error_started = None;
        let changed = if self.focus == GreeterFocus::Username {
            append_filtered_input(&mut self.username_text, text, MAX_USERNAME_BYTES, true)
        } else if let Some(ch) = self.active_challenge.as_mut()
            && ch.prompt_type == AuthMessageType::Visible
        {
            append_filtered_input(&mut ch.visible_text, text, MAX_VISIBLE_CHALLENGE_BYTES, false)
        } else {
            self.password.push_utf8(text)
        };
        if changed {
            self.needs_redraw = true;
        }
        changed
    }

    pub(in crate::wayland_greeter) fn pop_active_input_char(&mut self) -> bool {
        let changed = if self.focus == GreeterFocus::Username {
            self.username_text.pop().is_some()
        } else if let Some(ch) = self.active_challenge.as_mut()
            && ch.prompt_type == AuthMessageType::Visible
        {
            ch.visible_text.pop().is_some()
        } else {
            self.password.pop_char()
        };
        if changed {
            self.needs_redraw = true;
        }
        changed
    }
}
