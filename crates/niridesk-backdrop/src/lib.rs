//! Zero-GTK shared Cairo, Pango, and GdkPixbuf frosted-glass backdrop renderer used by
//! `niridesk-lock` and `niridesk-greeter`.
//!
//! # Responsibilities
//! - Owns wallpaper decoding, 3-pass separable box blur, RGB24 Cairo surface conversion,
//!   deterministic zero-mean triangular-PDF dithering, and cached full-bleed backdrop rendering.
//! - Owns Spatial Glass v2 geometry radii, Liquid Glass specular rims, contrast scrim halos,
//!   corner ticks, Pango/Cairo typography helpers, and vector battery badge rendering.
//!
//! # Non-Responsibilities
//! - Does NOT depend on `gtk4`, `gdk4`, `libadwaita`, `tokio`, or Wayland protocols.
//! - MUST NOT be depended on by `niridesk-stage`, `niridesk-ctl`, or `niridesk-ipc`, and its
//!   Cairo/Pango/Pixbuf dependencies MUST NOT be folded into `niridesk-design` as optional
//!   features (to avoid Cargo workspace feature unification contaminating `niridesk-stage`).
//!
//! # Safety & Invariants
//! - All rendering is deterministic and side-effect-free (no subprocesses, no network).
//! - Direct `libpangocairo-1.0` FFI calls only pass live valid `cairo_t*` and `PangoLayout*`.

pub mod glass;
pub mod pango_guard;
pub mod text_and_badges;
pub mod wallpaper;

use thiserror::Error;

/// Shared Cairo / Pixbuf rendering error returned by `niridesk-backdrop` consumers.
#[derive(Debug, Error)]
pub enum RenderError {
    #[error("Cairo surface/context error: {0}")]
    Cairo(#[from] cairo::Error),

    #[error("Cairo borrow error: {0}")]
    Borrow(#[from] cairo::BorrowError),

    #[error("PNG output I/O error: {0}")]
    PngIo(#[from] cairo::IoError),

    #[error("file I/O error: {0}")]
    Io(#[from] std::io::Error),

    #[error("invalid output dimensions {width}x{height}")]
    InvalidDimensions { width: i32, height: i32 },
}

pub use glass::{
    add_stop_rgb, capsule_corner_radius, control_corner_radius, draw_architectural_corner_ticks,
    draw_contrast_scrim_halo, draw_liquid_glass_specular_rim, glass_surface_alpha, hero_font_scale,
    optical_scale, pill_corner_radius, rounded_rect, set_rgb_alpha, theme_font_scale,
};
pub use pango_guard::{PangoCairoGuard, ScopedPangoLayout};
pub use text_and_badges::{
    BatteryBadgeSpec, create_pango_layout, draw_battery_badge, draw_centered_text,
    draw_centered_text_inner, draw_vertically_centered_text, hero_clock_colon_rise_ratio,
    pango_weight_from_u16, show_pango_layout, text_shadow_style,
};
pub use wallpaper::{
    BackdropCache, BackdropGradientSpec, apply_triangular_dither_rgb24, box_blur_rgb_3pass,
    extract_rgb_tight, hash_dither_seed, load_wallpaper_pixbuf, pixbuf_to_cairo_rgb24,
    soften_wallpaper_pixbuf_to_surface, triangular_dither_delta,
};
