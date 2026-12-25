//! `LockerState` struct, output cap constant, fail-closed `Drop`, and submodule wiring
//! for `wayland_locker::state`.
//!
//! - **Owns**: shared session-lock state fields, `MAX_LOCK_OUTPUTS`, and fail-closed cleanup
//!   on drop (never calls `unlock_and_destroy`).
//! - **Submodules**: `render_outputs`, `auth_pam`, `input_and_globals`, `tests`.
//! - **Does not own**: Wayland protocol dispatch tables (`dispatch.rs`), poll loop
//!   (`event_loop.rs`), or SHM slot allocation (`shm_surface.rs`).

mod auth_pam;
mod input_and_globals;
mod render_outputs;
#[cfg(test)]
mod tests;

use std::collections::HashMap;
use std::os::fd::OwnedFd;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc;
use std::time::Instant;

use niridesk_design::ResolvedTheme;
use niridesk_ipc::UiLocale;
use niridesk_wayland::official::ext_session_lock_v1::{
    ext_session_lock_manager_v1::ExtSessionLockManagerV1,
    ext_session_lock_v1::ExtSessionLockV1,
};
use niridesk_wayland::official::wp_fractional_scale_v1::wp_fractional_scale_manager_v1::WpFractionalScaleManagerV1;
use niridesk_wayland::official::wp_viewporter::wp_viewporter::WpViewporter;
use wayland_client::protocol::{wl_compositor, wl_keyboard, wl_output, wl_pointer, wl_seat, wl_shm};

use super::shm_surface::{LockedOutputSurface, PamResultMsg};
use crate::media_status::{LockStatusSnapshot, LockStatusWorker, MediaControlAction};
use crate::security::SecretPasswordBuffer;
use crate::xkb::XkbKeyboardState;

/// Hard upper bound on tracked Wayland outputs (`outputs + pending_outputs`) to prevent
/// unbounded allocations or surface creation under hostile/buggy registry floods.
pub(in crate::wayland_locker) const MAX_LOCK_OUTPUTS: usize = 32;

pub(in crate::wayland_locker) struct LockerState {
    pub(in crate::wayland_locker) theme: ResolvedTheme,
    pub(in crate::wayland_locker) wallpaper_path: Option<PathBuf>,
    pub(in crate::wayland_locker) decoded_wallpaper: Option<Option<gdk_pixbuf::Pixbuf>>,
    pub(in crate::wayland_locker) username: String,
    pub(in crate::wayland_locker) locale: UiLocale,

    pub(in crate::wayland_locker) compositor: Option<wl_compositor::WlCompositor>,
    pub(in crate::wayland_locker) shm: Option<wl_shm::WlShm>,
    pub(in crate::wayland_locker) seat: Option<wl_seat::WlSeat>,
    pub(in crate::wayland_locker) seat_global_name: Option<u32>,
    pub(in crate::wayland_locker) keyboard: Option<wl_keyboard::WlKeyboard>,
    pub(in crate::wayland_locker) pointer: Option<wl_pointer::WlPointer>,
    pub(in crate::wayland_locker) pointer_output: Option<u32>,
    pub(in crate::wayland_locker) pointer_logical_pos: (f64, f64),
    pub(in crate::wayland_locker) hovered_media_btn: Option<MediaControlAction>,
    pub(in crate::wayland_locker) lock_manager: Option<ExtSessionLockManagerV1>,
    pub(in crate::wayland_locker) fractional_manager: Option<WpFractionalScaleManagerV1>,
    pub(in crate::wayland_locker) viewporter: Option<WpViewporter>,

    pub(in crate::wayland_locker) session_lock: Option<ExtSessionLockV1>,
    pub(in crate::wayland_locker) pending_outputs: Vec<(u32, wl_output::WlOutput)>,
    pub(in crate::wayland_locker) outputs: HashMap<u32, LockedOutputSurface>,

    pub(in crate::wayland_locker) xkb: XkbKeyboardState,
    pub(in crate::wayland_locker) password: SecretPasswordBuffer,
    pub(in crate::wayland_locker) caps_lock_active: bool,
    pub(in crate::wayland_locker) active_layout_short: Option<String>,
    pub(in crate::wayland_locker) repeat_rate_hz: i32,
    pub(in crate::wayland_locker) repeat_delay_ms: i32,
    pub(in crate::wayland_locker) held_backspace_key: Option<u32>,
    pub(in crate::wayland_locker) held_backspace_since: Option<Instant>,
    pub(in crate::wayland_locker) last_backspace_repeat: Option<Instant>,

    pub(in crate::wayland_locker) is_locked: bool,
    pub(in crate::wayland_locker) lock_finished: bool,
    pub(in crate::wayland_locker) unlocked_cleanly: bool,
    pub(in crate::wayland_locker) verifying: bool,
    pub(in crate::wayland_locker) verifying_started: Option<Instant>,
    pub(in crate::wayland_locker) verifying_char_count: usize,
    pub(in crate::wayland_locker) failed_attempts: u32,
    pub(in crate::wayland_locker) error_started: Option<Instant>,
    pub(in crate::wayland_locker) last_error_message: Option<String>,
    pub(in crate::wayland_locker) start_instant: Instant,
    pub(in crate::wayland_locker) needs_redraw: bool,

    pub(in crate::wayland_locker) hide_media: bool,
    pub(in crate::wayland_locker) status_snapshot: LockStatusSnapshot,
    pub(in crate::wayland_locker) status_worker: Option<LockStatusWorker>,
    pub(in crate::wayland_locker) pam_tx: mpsc::Sender<PamResultMsg>,
    pub(in crate::wayland_locker) pam_wakeup_write: Arc<OwnedFd>,
}

impl Drop for LockerState {
    fn drop(&mut self) {
        self.password.clear();
        self.decoded_wallpaper = None;
        for (_, out) in self.outputs.drain() {
            drop(out);
        }
        for (_, wl_out) in self.pending_outputs.drain(..) {
            if wayland_client::Proxy::version(&wl_out) >= 3 {
                wl_out.release();
            }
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
        // Drop status worker before tearing down wakeup pipe refcounts.
        self.status_worker = None;
        if let Some(lock) = self.session_lock.take() {
            // Security invariant: NEVER call `unlock_and_destroy` on Drop/abort when PAM did not
            // authenticate; `destroy()` keeps the compositor session locked until re-locked/reaped.
            lock.destroy();
        }
    }
}
