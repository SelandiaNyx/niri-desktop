//! Pure-Rust Wayland `ext-session-lock-v1` + `wp-fractional-scale-v1` + `wp-viewporter` +
//! triple-buffered `wl_shm` (`ARGB8888`) session locker state machine with hotplug safety.
//!
//! - **Submodules**: `shm_surface`, `state`, `event_loop`, `dispatch`, `tests`.

mod dispatch;
mod event_loop;
mod shm_surface;
mod state;
#[cfg(test)]
mod tests;

pub use self::event_loop::{run_wayland_session_locker, run_wayland_session_locker_with_locale};
pub use self::shm_surface::SessionLockError;
