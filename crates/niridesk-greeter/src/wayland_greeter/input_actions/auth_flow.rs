//! Authentication, user/session cycling, power confirmation, and worker-event transitions for
//! `GreeterState`.
//!
//! - **Owns**: `cycle_session`, `cycle_user`, `toggle_username_focus`, `arm_or_execute_power`,
//!   `cancel_challenge_if_active`, `submit_credentials`, and `apply_worker_event`.
//! - **Does NOT own**: Raw key/pointer decoding (`keyboard`, `pointer_hotplug`) or visual animation
//!   phase math (`visual_state`).
//! - **Safety & isolation**: Zero-GTK; secret payloads are moved out of `SecretPasswordBuffer` into
//!   `ZeroizeVecOnDrop`, and visible PAM challenge strings are volatile-zeroized before drop.
//!   All transitions guard against mutating state while `verifying` or `starting_session` is true.

use std::time::Instant;

use niridesk_lock::security::volatile_zeroize;

use super::super::shm_surface::{ActivePamChallenge, WorkerCmd, WorkerEvent, ZeroizeVecOnDrop};
use super::super::state::GreeterState;
use crate::ipc::AuthMessageType;
use crate::power::{PowerAction, execute_power_action};
use crate::renderer::GreeterFocus;

impl GreeterState {
    pub(in crate::wayland_greeter) fn cycle_session(&mut self) {
        if self.verifying || self.starting_session || self.sessions.len() <= 1 {
            return;
        }
        self.pending_power_confirm = None;
        self.active_session_idx = (self.active_session_idx + 1) % self.sessions.len();
        self.needs_redraw = true;
    }

    pub(in crate::wayland_greeter) fn cycle_user(&mut self, delta: isize) {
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
            self.error_detail = None;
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

    pub(in crate::wayland_greeter) fn toggle_username_focus(&mut self) {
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

    pub(in crate::wayland_greeter) fn arm_or_execute_power(&mut self, action: PowerAction) {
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

    pub(in crate::wayland_greeter) fn cancel_challenge_if_active(&mut self) {
        if self.active_challenge.take().is_some() {
            let _ = self.worker_tx.send(WorkerCmd::Cancel);
            self.password.clear();
            self.needs_redraw = true;
        }
    }

    pub(in crate::wayland_greeter) fn submit_credentials(&mut self) {
        if self.verifying || self.starting_session {
            return;
        }
        let session = self.active_session();
        let cmd = session.command.clone();
        let env = session.session_env();

        if let Some(mut challenge) = self.active_challenge.take() {
            let (secret_bytes, char_count) = match challenge.prompt_type {
                AuthMessageType::Visible => {
                    let count = challenge.visible_text.chars().count();
                    let bytes = challenge.visible_text.as_bytes().to_vec();
                    // SAFETY: Zeroize bytes before drop.
                    unsafe {
                        volatile_zeroize(challenge.visible_text.as_bytes_mut());
                    }
                    (bytes, count)
                }
                _ => {
                    let count = self.password.char_count();
                    (self.password.take_secret_bytes(), count)
                }
            };
            self.error_started = None;
            self.error_detail = None;
            self.verifying = true;
            self.verifying_started = Some(Instant::now());
            self.verifying_char_count = char_count;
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

    pub(in crate::wayland_greeter) fn apply_worker_event(&mut self, event: WorkerEvent) {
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
}
