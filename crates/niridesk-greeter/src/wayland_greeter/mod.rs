//! Native Wayland frontend for `niridesk-greeter`:
//!
//! - Primary shell: `zwlr_layer_shell_v1` (`Layer::Overlay`, `KeyboardInteractivity::Exclusive`,
//!   multi-monitor & hotplug safe, crisp 4K `1.25x` via `wp_fractional_scale_v1` + `wp_viewporter`).
//! - Fallback shell: `xdg_wm_base` / `xdg_toplevel` fullscreen when `zwlr_layer_shell_v1` is absent.
//! - Reuses `niridesk-lock`'s `SecretPasswordBuffer` and `XkbKeyboardState`, adds `wl_pointer`
//!   plus `wp_cursor_shape_v1` interaction, and drives `greetd` IPC asynchronously on a dedicated
//!   worker thread with zero-CPU-idle `poll()`.
//! - **Submodules**: `shm_surface`, `state`, `input_actions`, `event_loop`, `dispatch`, `tests`.

mod dispatch;
mod event_loop;
mod input_actions;
mod shm_surface;
mod state;
#[cfg(test)]
mod tests;

pub use self::event_loop::run_wayland_greeter;
pub use self::shm_surface::{GreeterRunConfig, WaylandGreeterError};
