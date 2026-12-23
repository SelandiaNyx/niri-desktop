//! Keyboard/pointer interaction, auth/challenge state transitions, power confirmation, and visual
//! auth-state derivation for `wayland_greeter`.

use std::time::Instant;

use niridesk_design::ResolvedTheme;
use wayland_client::Proxy;
use wayland_protocols::wp::cursor_shape::v1::client::wp_cursor_shape_device_v1::Shape;

use super::shm_surface::{
    ActivePamChallenge, ERROR_BANNER_DURATION, EVDEV_KEY_DOWN, EVDEV_KEY_F2, EVDEV_KEY_F3,
    EVDEV_KEY_F11, EVDEV_KEY_F12, EVDEV_KEY_TAB, EVDEV_KEY_UP, SHAKE_DURATION, WorkerCmd,
    WorkerEvent, ZeroizeVecOnDrop,
};
use super::state::GreeterState;
use crate::power::PowerAction;
use crate::renderer::{
    GreeterAuthVisualState, GreeterFocus, HoveredTarget, PamBanner, compute_error_shake_px,
};
use crate::ipc::AuthMessageType;
use crate::power::execute_power_action;
use niridesk_lock::security::{SecretPasswordBuffer, volatile_zeroize};
use niridesk_lock::xkb::KeyPressAction;

impl GreeterState {
    pub(super) fn cycle_session(&mut self) {
        if self.verifying || self.starting_session || self.sessions.len() <= 1 {
            return;
        }
        self.pending_power_confirm = None;
        self.active_session_idx = (self.active_session_idx + 1) % self.sessions.len();
        self.needs_redraw = true;
    }

    pub(super) fn cycle_user(&mut self, delta: isize) {
        if self.verifying || self.starting_session {
            return;
        }
        self.cancel_challenge_if_active();
        self.pending_power_confirm = None;
        if self.users.len() > 1 {
            let len = self.users.len() as isize;
            let next = ((self.active_user_idx as isize + delta).rem_euclid(len)) as usize;
            self.active_user_idx = next;
            self.username_text = self.users[next].username.clone();
            self.password.clear();
            self.error_started = None;
            self.needs_redraw = true;
        } else {
            // Single account on host -> toggle inline custom username editing cleanly!
            self.focus = match self.focus {
                GreeterFocus::Password => GreeterFocus::Username,
                GreeterFocus::Username => GreeterFocus::Password,
            };
            self.needs_redraw = true;
        }
    }

    pub(super) fn toggle_username_focus(&mut self) {
        if self.verifying || self.starting_session || self.active_challenge.is_some() {
            return;
        }
        self.pending_power_confirm = None;
        self.focus = match self.focus {
            GreeterFocus::Password => GreeterFocus::Username,
            GreeterFocus::Username => {
                if self.username_text.trim().is_empty()
                    && let Some(u) = self.users.get(self.active_user_idx)
                {
                    self.username_text = u.username.clone();
                }
                GreeterFocus::Password
            }
        };
        self.needs_redraw = true;
    }

    pub(super) fn arm_or_execute_power(&mut self, action: PowerAction) {
        if self.verifying || self.starting_session {
            return;
        }
        let now = Instant::now();
        if self.active_power_confirm(now) == Some(action) {
            self.pending_power_confirm = None;
            if let Err(err) = execute_power_action(action) {
                self.error_detail = Some(err.to_string());
                self.error_started = Some(now);
            }
        } else {
            self.pending_power_confirm = Some((action, now));
        }
        self.needs_redraw = true;
    }

    pub(super) fn cancel_challenge_if_active(&mut self) {
        if self.active_challenge.take().is_some() {
            let _ = self.worker_tx.send(WorkerCmd::Cancel);
            self.password.clear();
            self.needs_redraw = true;
        }
    }

    pub(super) fn submit_credentials(&mut self) {
        if self.verifying || self.starting_session {
            return;
        }
        let session = self.active_session();
        let cmd = session.command.clone();
        let env = session.session_env();

        if let Some(mut challenge) = self.active_challenge.take() {
            let secret_bytes = match challenge.prompt_type {
                AuthMessageType::Visible => {
                    let bytes = challenge.visible_text.as_bytes().to_vec();
                    // SAFETY: Zeroize bytes before drop.
                    unsafe {
                        volatile_zeroize(challenge.visible_text.as_bytes_mut());
                    }
                    bytes
                }
                _ => self.password.take_secret_bytes(),
            };
            self.error_started = None;
            self.error_detail = None;
            self.verifying = true;
            self.verifying_started = Some(Instant::now());
            self.verifying_char_count = secret_bytes.len();
            self.needs_redraw = true;
            let _ = self.worker_tx.send(WorkerCmd::AnswerChallenge {
                secret: ZeroizeVecOnDrop(secret_bytes),
                cmd,
                env,
            });
            return;
        }

        let username = self.username_text.trim().to_string();
        if username.is_empty() {
            self.focus = GreeterFocus::Username;
            self.needs_redraw = true;
            return;
        }

        let char_count = self.password.char_count();
        let secret_bytes = self.password.take_secret_bytes();
        self.error_started = None;
        self.error_detail = None;
        self.verifying = true;
        self.verifying_started = Some(Instant::now());
        self.verifying_char_count = char_count;
        self.needs_redraw = true;

        let _ = self.worker_tx.send(WorkerCmd::BeginLogin {
            username,
            secret: ZeroizeVecOnDrop(secret_bytes),
            cmd,
            env,
        });
    }

    pub(super) fn apply_worker_event(&mut self, event: WorkerEvent) {
        self.verifying = false;
        self.verifying_started = None;
        self.verifying_char_count = 0;
        self.xkb.reset_compose();

        match event {
            WorkerEvent::SessionStarted => {
                self.password.clear();
                self.active_challenge = None;
                self.starting_session = true;
                self.session_started_cleanly = true;
                self.needs_redraw = true;
            }
            WorkerEvent::NeedsPrompt {
                prompt_type,
                prompt,
                banner,
            } => {
                self.focus = GreeterFocus::Password;
                self.active_challenge = Some(ActivePamChallenge {
                    prompt_type,
                    prompt,
                    banner,
                    visible_text: String::new(),
                });
                self.needs_redraw = true;
            }
            WorkerEvent::Failed { description } => {
                self.active_challenge = None;
                self.failed_attempts = self.failed_attempts.saturating_add(1);
                self.error_started = Some(Instant::now());
                self.error_detail = (!description.trim().is_empty()).then_some(description);
                self.needs_redraw = true;
            }
        }
    }

    pub(super) fn handle_key_event(&mut self, key: u32, pressed: bool) {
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
                self.pending_power_confirm = None;
                self.error_started = None;
                let changed = if self.focus == GreeterFocus::Username {
                    let mut pushed = false;
                    for ch in text.chars() {
                        if !ch.is_control() && !ch.is_whitespace() && self.username_text.len() < 64
                        {
                            self.username_text.push(ch);
                            pushed = true;
                        }
                    }
                    pushed
                } else if let Some(ch) = self.active_challenge.as_mut()
                    && ch.prompt_type == AuthMessageType::Visible
                {
                    let mut pushed = false;
                    for c in text.chars() {
                        if !c.is_control() && ch.visible_text.len() < 256 {
                            ch.visible_text.push(c);
                            pushed = true;
                        }
                    }
                    pushed
                } else {
                    self.password.push_utf8(&text)
                };
                // SAFETY: Zeroing UTF-8 bytes yields valid NUL UTF-8 bytes before drop.
                unsafe {
                    volatile_zeroize(text.as_bytes_mut());
                }
                if changed {
                    self.needs_redraw = true;
                }
            }
            KeyPressAction::NoOp => {}
        }
    }

    pub(super) fn pop_active_input_char(&mut self) -> bool {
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

    pub(super) fn update_pointer_hover(&mut self) {
        let next_hover = self.pointer_output.and_then(|out_id| {
            let out = self.outputs.get(&out_id)?;
            let (px, py) = out.logical_to_physical(
                self.pointer_logical_pos.0,
                self.pointer_logical_pos.1,
            );
            out.last_hit_map.hit_test(px, py)
        });

        if next_hover != self.hovered {
            self.hovered = next_hover;
            self.needs_redraw = true;
        }

        let desired_shape = match self.hovered {
            Some(
                HoveredTarget::UserPill
                | HoveredTarget::SessionPill
                | HoveredTarget::SubmitButton
                | HoveredTarget::RebootPill
                | HoveredTarget::PowerOffPill,
            ) => Shape::Pointer,
            Some(HoveredTarget::InputCapsule) => Shape::Text,
            None => Shape::Default,
        };
        if self.last_cursor_shape != Some(desired_shape)
            && let Some(dev) = &self.cursor_shape_dev
            && self.pointer_enter_serial != 0
        {
            dev.set_shape(self.pointer_enter_serial, desired_shape);
            self.last_cursor_shape = Some(desired_shape);
        }
    }

    pub(super) fn handle_pointer_click(&mut self) {
        self.update_pointer_hover();
        let Some(target) = self.hovered else {
            return;
        };
        match target {
            HoveredTarget::UserPill => self.cycle_user(1),
            HoveredTarget::SessionPill => self.cycle_session(),
            HoveredTarget::InputCapsule => {
                self.pending_power_confirm = None;
                self.focus = GreeterFocus::Password;
                self.needs_redraw = true;
            }
            HoveredTarget::SubmitButton => {
                self.pending_power_confirm = None;
                self.submit_credentials();
            }
            HoveredTarget::RebootPill => self.arm_or_execute_power(PowerAction::Reboot),
            HoveredTarget::PowerOffPill => self.arm_or_execute_power(PowerAction::PowerOff),
        }
    }

    pub(super) fn handle_global_remove(&mut self, name: u32) {
        self.pending_outputs.retain(|(n, _)| *n != name);
        if let Some(mut removed) = self.outputs.remove(&name) {
            removed.destroy_proxies();
        }
        if self.pointer_output == Some(name) {
            self.pointer_output = None;
            self.hovered = None;
        }
        if self.seat_global_name == Some(name) {
            self.seat_global_name = None;
            self.seat = None;
            self.held_backspace_key = None;
            self.held_backspace_since = None;
            self.last_backspace_repeat = None;
            if let Some(dev) = self.cursor_shape_dev.take() {
                dev.destroy();
            }
            if let Some(ptr) = self.pointer.take()
                && Proxy::version(&ptr) >= 3
            {
                ptr.release();
            }
            if let Some(kbd) = self.keyboard.take()
                && Proxy::version(&kbd) >= 3
            {
                kbd.release();
            }
        }
    }
}


#[allow(clippy::too_many_arguments)]
pub(super) fn compute_auth_visual_state<'a>(
    now: Instant,
    theme: &ResolvedTheme,
    starting_session: bool,
    verifying: bool,
    verifying_started: Option<Instant>,
    verifying_char_count: usize,
    active_challenge: Option<&'a ActivePamChallenge>,
    error_started: Option<Instant>,
    failed_attempts: u32,
    error_detail: Option<&'a str>,
    password: &SecretPasswordBuffer,
    start_instant: Instant,
) -> GreeterAuthVisualState<'a> {
    if starting_session {
        let phase = if theme.reduced_motion {
            0.5
        } else {
            verifying_started
                .map(|t0| now.saturating_duration_since(t0).as_secs_f64() * 1.4)
                .unwrap_or(0.0)
                .fract()
        };
        return GreeterAuthVisualState::StartingSession {
            spinner_phase: phase,
        };
    }

    if verifying {
        let phase = if theme.reduced_motion {
            0.5
        } else {
            verifying_started
                .map(|t0| now.saturating_duration_since(t0).as_secs_f64() * 1.4)
                .unwrap_or(0.0)
                .fract()
        };
        return GreeterAuthVisualState::Verifying {
            char_count: verifying_char_count,
            spinner_phase: phase,
        };
    }

    if let Some(challenge) = active_challenge
        && challenge.prompt_type == AuthMessageType::Visible
    {
        return GreeterAuthVisualState::TypingVisible {
            prompt: &challenge.prompt,
            text: &challenge.visible_text,
        };
    }

    if let Some(err_t0) = error_started {
        let elapsed = now.saturating_duration_since(err_t0);
        if elapsed < ERROR_BANNER_DURATION {
            let shake = compute_error_shake_px(
                elapsed.as_secs_f64(),
                SHAKE_DURATION.as_secs_f64(),
                theme.reduced_motion,
            );
            return GreeterAuthVisualState::Error {
                failed_attempts,
                shake_offset_px: shake,
                detail: error_detail,
            };
        }
    }

    if !password.is_empty() {
        GreeterAuthVisualState::TypingSecret {
            char_count: password.char_count(),
        }
    } else {
        let breath = if theme.reduced_motion {
            0.25
        } else {
            (now.saturating_duration_since(start_instant).as_secs_f64() / 3.8).fract()
        };
        GreeterAuthVisualState::Idle {
            breath_phase: breath,
        }
    }
}

pub(super) fn compute_pam_banner(active_challenge: Option<&ActivePamChallenge>) -> Option<PamBanner<'_>> {
    let challenge = active_challenge?;
    if let Some(banner) = challenge.banner.as_deref().filter(|s| !s.trim().is_empty()) {
        return Some(PamBanner {
            kind: AuthMessageType::Info,
            message: banner,
        });
    }
    if !challenge.prompt.trim().is_empty() {
        return Some(PamBanner {
            kind: challenge.prompt_type,
            message: &challenge.prompt,
        });
    }
    None
}
