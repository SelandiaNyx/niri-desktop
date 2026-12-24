//! Wallpaper decoding, 3-pass separable box blur, Cairo `Rgb24` surface conversion,
//! deterministic triangular-PDF dithering, and cached full-bleed backdrop rendering.
//!
//! ## Submodules
//! - `cache`: size- and dimension-bounded `load_wallpaper_pixbuf` (`64 MiB` / `64 MP`),
//!   `BackdropGradientSpec`, `BackdropCache` (NaN-safe `scale_factor`), and triangular-PDF dithering.
//! - `blur_and_convert`: checked `soften_wallpaper_pixbuf_to_surface`, `extract_rgb_tight`,
//!   bounds-checked `box_blur_rgb_3pass`, and 1/2/3/4-channel `pixbuf_rows_to_cairo_bgrx`.
//! - `tests`: unit tests covering grayscale/RGBA conversion, dithering, bounds guards, and
//!   headless offscreen regression snapshots.
//!
//! - **Zero-GTK invariant**: Must never depend on `gtk4`, `gdk4`, or `libadwaita`.

mod blur_and_convert;
mod cache;
#[cfg(test)]
mod tests;

pub use blur_and_convert::{
    box_blur_rgb_3pass, extract_rgb_tight, pixbuf_to_cairo_rgb24,
    soften_wallpaper_pixbuf_to_surface,
};
pub use cache::{
    BackdropCache, BackdropGradientSpec, MAX_BACKDROP_IMAGE_BYTES, MAX_BACKDROP_PIXELS,
    apply_triangular_dither_rgb24, hash_dither_seed, load_wallpaper_pixbuf,
    triangular_dither_delta,
};
