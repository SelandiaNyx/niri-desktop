//! Asynchronous PAM password submission, spawn-failure recovery, and result application
//! for `LockerState`.
//!
//! - **Owns**: moving secret bytes into `ZeroizeVecOnDrop`, waking the poll loop via
//!   `pam_wakeup_write`, and fail-safe resetting of `verifying` state.
//! - **Does not own**: password buffer storage internals (`crate::security`) or Wayland
//!   rendering (`render_outputs.rs`).
//! - **Invariant**: a PAM worker spawn error (`EAGAIN` / `RLIMIT_NPROC`) must immediately
//!   clear `verifying` so the lockscreen never wedges permanently.

use std::io;
use std::os::fd::AsRawFd;
use std::sync::Arc;
use std::thread;
use std::time::Instant;

use super::LockerState;
use crate::renderer::sanitize_pam_error_message;
use crate::security::authenticate_current_user;
use crate::wayland_locker::shm_surface::{PamResultMsg, ZeroizeVecOnDrop};

impl LockerState {
    pub(in crate::wayland_locker) fn submit_password(&mut self) {
        if self.verifying || self.password.is_empty() {
            return;
        }
        let char_count = self.password.char_count();
        let mut secret_guard = ZeroizeVecOnDrop(self.password.take_secret_bytes());
        self.error_started = None;
        self.last_error_message = None;
        self.verifying = true;
        self.verifying_started = Some(Instant::now());
        self.verifying_char_count = char_count;
        self.needs_redraw = true;

        let tx = self.pam_tx.clone();
        let wake_fd = Arc::clone(&self.pam_wakeup_write);
        if let Err(err) = thread::Builder::new()
            .name("niridesk-lock-pam".to_string())
            .spawn(move || {
                let res = match authenticate_current_user(&mut secret_guard.0) {
                    Ok(()) => PamResultMsg::Authenticated,
                    Err(err) => PamResultMsg::Rejected(err),
                };
                drop(secret_guard);
                let _ = tx.send(res);
                let one = [1_u8];
                // SAFETY: `wake_fd` is ref-counted via `Arc<OwnedFd>` so it stays valid until after write.
                unsafe {
                    let _ = libc::write(wake_fd.as_raw_fd(), one.as_ptr().cast::<libc::c_void>(), 1);
                }
            })
        {
            // Recover immediately so a thread-spawn failure (e.g., EAGAIN / RLIMIT_NPROC) NEVER
            // leaves `self.verifying = true` forever (permanent lockscreen wedge). Note that
            // `secret_guard` was moved into the closure or dropped on `Err`; if spawn failed it
            // stays owned by this scope and is zeroized immediately on return.
            tracing::error!(error = %err, "failed to spawn PAM verification worker thread");
            self.recover_from_pam_spawn_failure(&err);
        }
    }

    /// Reset verifying state and surface a sanitized, single-language error when the PAM worker
    /// thread cannot be spawned so the user can retry unlocking without restarting the session.
    pub(in crate::wayland_locker) fn recover_from_pam_spawn_failure(&mut self, err: &io::Error) {
        self.verifying = false;
        self.verifying_started = None;
        self.verifying_char_count = 0;
        self.xkb.reset_compose();
        self.error_started = Some(Instant::now());
        let raw = format!("failed to spawn niridesk-lock-pam thread: {}", err.kind());
        self.last_error_message = sanitize_pam_error_message(self.locale, &raw);
        self.needs_redraw = true;
    }

    /// Apply a completed PAM worker result to `LockerState`, returning `true` when authenticated.
    pub(in crate::wayland_locker) fn apply_pam_result(&mut self, msg: PamResultMsg) -> bool {
        self.verifying = false;
        self.verifying_started = None;
        self.verifying_char_count = 0;
        self.xkb.reset_compose();
        match msg {
            PamResultMsg::Authenticated => {
                self.password.clear();
                self.error_started = None;
                self.last_error_message = None;
                true
            }
            PamResultMsg::Rejected(err) => {
                self.failed_attempts = self.failed_attempts.saturating_add(1);
                self.error_started = Some(Instant::now());
                self.last_error_message =
                    sanitize_pam_error_message(self.locale, &err.to_string());
                self.needs_redraw = true;
                false
            }
        }
    }
}
