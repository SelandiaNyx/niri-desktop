//! Safe RAII wrapper over `libxkbcommon.so` via direct `extern "C"` FFI (zero `bindgen`/`cmake`),
//! translating Wayland `wl_keyboard` keymaps, modifiers, CapsLock LEDs, UTF-8 text input,
//! dead-key Compose sequences, Backspace, `Ctrl+U` clear, `Escape` clear, and `Return` submit.
//!
//! - **What this module owns**: Thin facade re-exporting [`KeyPressAction`] and
//!   [`XkbKeyboardState`].
//! - **Does NOT own**: PAM authentication (`crate::pam`), Wayland event loop
//!   (`crate::wayland_locker`), or lockscreen UI rendering (`crate::renderer`).
//! - **Safety boundaries**: Validates keymap FDs via `fstat` (`S_IFREG` + `st_size >= len`) before
//!   `MAP_PRIVATE` `mmap` to prevent `SIGBUS`, zeroizes temporary UTF-8 buffers with
//!   `volatile_zeroize`, and documents every `unsafe` invariant with `// SAFETY:`.

mod compose_and_layout;
mod ffi;
mod state;

#[cfg(test)]
mod tests;

pub use state::{KeyPressAction, XkbKeyboardState};
