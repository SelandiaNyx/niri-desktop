//! Frozen-frame fullscreen GTK4 + `gtk4-layer-shell` interactive capture & annotation overlay
//! (`namespace = "niridesk-capture"`, `Layer::Overlay`, `KeyboardMode::Exclusive`) plus standalone
//! image editor (`niridesk-capture edit <FILE>`).
//!
//! Thin facade coordinating `state`, `copy`, `toolbar`, `pointer_kbd`, `ui_driver`,
//! `canvas_render`, and `magnifier`.
//! Does NOT own screencopy transport (`niridesk-wayland`), CSS generation (`theme.rs`), or vector
//! redaction kernels (`annotations.rs`).

mod canvas_render;
mod copy;
mod magnifier;
mod pointer_kbd;
mod state;
mod toolbar;
mod ui_driver;

#[cfg(test)]
mod tests;

/// Layer-shell surface namespace for Niri blur/layer rules.
pub const LAYER_SHELL_NAMESPACE: &str = "niridesk-capture";

pub use copy::collect_capture_ui_copy;
pub(crate) use ui_driver::run_edit_window_with_options;
pub use ui_driver::{run_edit_window, run_region_overlay};

/// gtk-layer-shell can assert before its own feature probe on non-Wayland
/// displays. Check the live GDK object, even if WAYLAND_DISPLAY is set. Use
/// the type name to reject unknown backends without panicking or adding ABI.
pub(crate) fn layer_shell_supported() -> bool {
    use gdk4::prelude::{DisplayExt, ObjectExt};
    gdk4::Display::default().is_some_and(|display| {
        display.type_().name() == "GdkWaylandDisplay"
            && !display.is_closed()
            && gtk4_layer_shell::is_supported()
    })
}
