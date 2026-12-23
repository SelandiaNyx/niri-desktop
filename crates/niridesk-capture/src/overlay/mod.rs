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
pub use ui_driver::{run_edit_window, run_region_overlay};
