//! Click-through empty `0×0` `cairo::Region` input-region helpers for GTK4 shell windows:
//!
//! - **What this module owns**: Applying an empty `0×0` Cairo input region to a window's
//!   `gdk4::Surface` and wiring permanent non-focusable, click-through guards across
//!   `realize` and `map` signals.
//! - **Explicitly does NOT own**: Compositor blur regions (`blur.rs`), FFI symbols (`ffi.rs`),
//!   or GL DMA-BUF reclamation (`gl_reclaim.rs`).
//! - **Safety & degradation invariants**: Safe no-op when a window has no realized `gdk4::Surface`;
//!   zero `unsafe`, zero blocking I/O, and non-focus-stealing by construction.

use gdk4::prelude::*;
use gtk4::prelude::*;

/// Build an empty `0×0` `cairo::Region` so pointer clicks, drags, and scrolls pass straight through.
pub(crate) fn create_empty_input_region() -> cairo::Region {
    let empty = cairo::Region::create();
    debug_assert_eq!(empty.num_rectangles(), 0);
    empty
}

/// Apply an empty `0×0` `cairo::Region` input region onto `window`'s underlying `gdk4::Surface`
/// so pointer clicks, drags, and scroll events pass 100% straight through to client windows below.
pub fn apply_empty_input_region(window: &impl IsA<gtk4::Window>) {
    if let Some(surface) = window.as_ref().surface() {
        let empty = create_empty_input_region();
        surface.set_input_region(Some(&empty));
    }
}

/// Permanently wire `window` as a click-through, non-focusable surface (`realize` + `map` + layout).
pub fn install_click_through_guard(window: &impl IsA<gtk4::Window>) {
    let win = window.as_ref();
    win.set_focusable(false);
    win.set_can_focus(false);
    win.set_can_target(false);

    win.connect_realize(|w| {
        apply_empty_input_region(w);
    });
    win.connect_map(|w| {
        apply_empty_input_region(w);
    });
}
