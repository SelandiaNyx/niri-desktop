//! Native Wayland virtual keyboard (`zwp_virtual_keyboard_manager_v1`) and virtual pointer
//! (`zwlr_virtual_pointer_manager_v1`) engines for terminal-aware auto-paste (`Ctrl+Shift+V` vs
//! `Ctrl+V`) and Wave 3 automated Monkey Testing.
//!
//! ## Submodules
//! - `keymap_consts`: evdev key/button constants, XKB modifier masks, terminal `app_id` list, and
//!   self-contained US evdev `xkb_v1` keymap.
//! - `memfd_and_globals`: paste chord selection, sealed `memfd_create` helper, monotonic clock,
//!   and Wayland registry dispatch state.
//! - `devices`: `VirtualKeyboard` and `VirtualPointer` protocol wrappers.
//! - `tests`: terminal detection and sealed `memfd` keymap unit tests.

mod devices;
mod keymap_consts;
mod memfd_and_globals;
#[cfg(test)]
mod tests;

pub use self::devices::{VirtualKeyboard, VirtualPointer};
pub use self::keymap_consts::{
    MINIMAL_US_EVDEV_XKB_KEYMAP, TERMINAL_APP_IDS, WL_KEY_PRESSED, WL_KEY_RELEASED,
    WL_KEYBOARD_KEYMAP_FORMAT_XKB_V1, evdev_buttons, evdev_keys, xkb_mods,
};
pub use self::memfd_and_globals::{
    PasteChord, ScrollAxis, VirtualInputError, create_memfd_with_bytes, is_terminal_app_id,
    paste_chord_for_app,
};
