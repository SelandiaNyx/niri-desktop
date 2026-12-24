//! Pure-Rust Wayland virtual pointer (`zwlr_virtual_pointer_manager_v1`) and
//! virtual keyboard (`zwp_virtual_keyboard_manager_v1`) driver for Monkey Testing.
//!
//! ## Submodules
//! - `keymap`: Linux `evdev` constants, `MINIMAL_XKB_KEYMAP`, full GDK->evdev keymap table,
//!   and sealed (`F_SEAL_SEAL`) `memfd_create` XKB keymap allocation.
//! - `safety_gate`: isolated probe authorization check, socket-verified Niri socket discovery
//!   with stale-socket fallback, and bounded `64 KiB` `Outputs` JSON verification.
//! - `driver`: `WaylandVirtualInput` Wayland registry/dispatch client and monotonic `now_ms()`.
//! - `tests`: unit tests covering safety gates, stale sockets, response caps, keymap, and clock.
//!
//! Safety: Refuses to inject physical-equivalent Wayland input events into a physical
//! host desktop session; only activates when authorized via `NIRIDESK_PRIVATE_PROBE=1`,
//! `NIRIDESK_MONKEY_ALLOW_WAYLAND_INPUT=1`, or verified virtual nested Niri outputs (`winit`/`headless`).
//! Zero-GTK / zero-`niridesk-sys` boundary strictly preserved.

mod driver;
mod keymap;
mod safety_gate;
#[cfg(test)]
mod tests;

pub use driver::WaylandVirtualInput;
pub use keymap::{
    EVDEV_KEY_A, EVDEV_KEY_BACKSPACE, EVDEV_KEY_C, EVDEV_KEY_D, EVDEV_KEY_DELETE, EVDEV_KEY_DOWN,
    EVDEV_KEY_END, EVDEV_KEY_ENTER, EVDEV_KEY_ESC, EVDEV_KEY_H, EVDEV_KEY_HOME, EVDEV_KEY_J,
    EVDEV_KEY_K, EVDEV_KEY_L, EVDEV_KEY_LEFT, EVDEV_KEY_LEFTBRACE, EVDEV_KEY_N, EVDEV_KEY_PAGEDOWN,
    EVDEV_KEY_PAGEUP, EVDEV_KEY_RIGHT, EVDEV_KEY_RIGHTBRACE, EVDEV_KEY_SPACE, EVDEV_KEY_T,
    EVDEV_KEY_TAB, EVDEV_KEY_UP, EVDEV_KEY_V, EVDEV_KEY_X, MINIMAL_XKB_KEYMAP, gdk_keyval_to_evdev,
};
pub use safety_gate::{
    is_active_wayland_display_nested_niri, is_isolated_wayland_probe_authorized,
};
