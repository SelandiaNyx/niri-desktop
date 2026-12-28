//! Wallpaper fit-mode math, layer configuration, hardware decoding policy, and
//! viewport transform calculations matching `niridesk-sys::wallpaper_engine`.
//!
//! This module is split into focused submodules:
//! - [`types`]: layer/fit enums, display geometry options, and `#RRGGBB` color sanitization.
//! - [`geometry`]: effective fit resolution, destination draw-rect math, UV transforms, and scale-120 rounding.
//! - [`mpv_policy`]: `libmpv` scaling properties and `hwdec` fallback chains.
//!
//! Does not perform Wayland I/O, EGL calls, or filesystem access. All helpers are pure and
//! degrade invalid inputs safely (e.g. clamping non-finite values and falling back to `Contain`
//! or `#0b0f14`).

mod geometry;
mod mpv_policy;
mod types;

#[cfg(test)]
mod tests;

/// Wayland `zwlr_layer_shell_v1` namespace for all wallpaper surfaces.
pub const LAYER_SHELL_NAMESPACE: &str = "niridesk-wallpaper";

/// Maximum aspect-ratio mismatch ratio before `WallpaperFitMode::Auto` switches
/// from `Cover` (full-bleed) to `Contain` (letterboxed/pillarboxed).
pub const AUTO_FIT_ASPECT_THRESHOLD: f64 = 1.25;

/// Default solid background hex color (matches `WallpaperDisplayPrefs::default()`).
pub const DEFAULT_BG_HEX: &str = "#0b0f14";

pub use geometry::{
    DrawRect, compute_draw_rect, physical_size_from_scale_120, resolve_effective_fit_mode,
};
pub use mpv_policy::{MpvScaleProperties, build_hwdec_fallback_chain, mpv_scale_properties};
pub(crate) use types::to_wlr_layer;
pub use types::{
    FitDisplayOptions, WallpaperFitMode, WallpaperLayer, parse_bg_hex_rgb, sanitize_bg_hex,
};
