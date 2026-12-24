//! Cached full-bleed backdrop rendering, bounded wallpaper loading, and triangular-PDF dithering.
//!
//! - **What this file owns**: `MAX_BACKDROP_IMAGE_BYTES`, `MAX_BACKDROP_PIXELS`,
//!   `BackdropGradientSpec`, `load_wallpaper_pixbuf`, `BackdropCache`, `hash_dither_seed`,
//!   `triangular_dither_delta`, and `apply_triangular_dither_rgb24`.
//! - **Safety invariants**: Rejects non-regular files, `> 64 MiB` images, and `> 64 MP` headers
//!   before full pixel allocation; guards `scale_factor` against `NaN`/`±Inf`.

use std::path::Path;

use cairo::{Context, Format, ImageSurface, LinearGradient, RadialGradient};
use gdk_pixbuf::Pixbuf;
use niridesk_design::{ResolvedTheme, Rgb};

use super::blur_and_convert::soften_wallpaper_pixbuf_to_surface;
use crate::RenderError;
use crate::glass::{add_stop_rgb, draw_architectural_corner_ticks, set_rgb_alpha};

/// Maximum wallpaper file size decoded by `niridesk-backdrop` (`64 MiB`).
pub const MAX_BACKDROP_IMAGE_BYTES: u64 = 64 * 1024 * 1024;
/// Maximum wallpaper pixel count decoded by `niridesk-backdrop` (`64 MP`, above 8K).
pub const MAX_BACKDROP_PIXELS: u64 = 64_000_000;

/// Subtle dark-mode fallback gradient tuning when no wallpaper image is loaded.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BackdropGradientSpec {
    pub accent_mix_dark: f64,
    pub accent_mix_light: f64,
    pub secondary_mix_dark: f64,
    pub secondary_mix_light: f64,
}

impl Default for BackdropGradientSpec {
    fn default() -> Self {
        Self {
            accent_mix_dark: 0.08,
            accent_mix_light: 0.05,
            secondary_mix_dark: 0.06,
            secondary_mix_light: 0.04,
        }
    }
}

impl BackdropGradientSpec {
    /// Greeter's subtle extra depth when no wallpaper image is configured.
    pub const GREETER: Self = Self {
        accent_mix_dark: 0.09,
        accent_mix_light: 0.05,
        secondary_mix_dark: 0.07,
        secondary_mix_light: 0.04,
    };
}

/// Decode a wallpaper image once (with file-type, `64 MiB`, and `64 MP` header pre-checks) so
/// multi-monitor surfaces share the source `Pixbuf`.
pub fn load_wallpaper_pixbuf(path: &Path) -> Result<Pixbuf, String> {
    let meta = std::fs::metadata(path)
        .map_err(|e| format!("failed to stat wallpaper '{}': {e}", path.display()))?;
    if !meta.is_file() {
        return Err(format!("wallpaper path is not a regular file: {}", path.display()));
    }
    if meta.len() > MAX_BACKDROP_IMAGE_BYTES {
        return Err("wallpaper file exceeds 64 MiB safety limit".to_string());
    }
    if let Some((_, w, h)) = Pixbuf::file_info(path)
        && (w <= 0 || h <= 0 || (w as u64).saturating_mul(h as u64) > MAX_BACKDROP_PIXELS)
    {
        return Err("wallpaper dimensions exceed 64 MP safety limit".to_string());
    }
    Pixbuf::from_file(path).map_err(|e| e.to_string())
}

/// Pre-rendered full-bleed dimmed, softly diffused, vignetted, and triangular-dithered backdrop
/// cached per physical output resolution so interactive frames paint in `<2ms` even at `3840x2160`.
pub struct BackdropCache {
    phys_width: i32,
    phys_height: i32,
    surface: ImageSurface,
}

impl BackdropCache {
    pub const fn dimensions(&self) -> (i32, i32) {
        (self.phys_width, self.phys_height)
    }

    pub fn surface(&self) -> &ImageSurface {
        &self.surface
    }

    /// Build or rebuild the cached physical-pixel backdrop using the default gradient spec.
    pub fn build(
        phys_width: i32,
        phys_height: i32,
        scale_factor: f64,
        theme: &ResolvedTheme,
        wallpaper_path: Option<&Path>,
    ) -> Result<Self, RenderError> {
        let decoded = wallpaper_path.and_then(|p| load_wallpaper_pixbuf(p).ok());
        Self::build_with_pixbuf(phys_width, phys_height, scale_factor, theme, decoded.as_ref())
    }

    /// Build or rebuild the cached backdrop using a pre-decoded shared `Pixbuf`.
    pub fn build_with_pixbuf(
        phys_width: i32,
        phys_height: i32,
        scale_factor: f64,
        theme: &ResolvedTheme,
        source_pixbuf: Option<&Pixbuf>,
    ) -> Result<Self, RenderError> {
        Self::build_with_pixbuf_and_spec(
            phys_width,
            phys_height,
            scale_factor,
            theme,
            source_pixbuf,
            BackdropGradientSpec::default(),
        )
    }

    /// Build or rebuild the cached backdrop with explicit fallback gradient weights.
    pub fn build_with_pixbuf_and_spec(
        phys_width: i32,
        phys_height: i32,
        scale_factor: f64,
        theme: &ResolvedTheme,
        source_pixbuf: Option<&Pixbuf>,
        gradient_spec: BackdropGradientSpec,
    ) -> Result<Self, RenderError> {
        if phys_width <= 0 || phys_height <= 0 {
            return Err(RenderError::InvalidDimensions {
                width: phys_width,
                height: phys_height,
            });
        }

        let mut surface = ImageSurface::create(Format::Rgb24, phys_width, phys_height)?;
        let cr = Context::new(&surface)?;
        let w = f64::from(phys_width);
        let h = f64::from(phys_height);
        let r = &theme.roles;
        let dark = theme.mode.is_dark();

        let loaded_wallpaper = source_pixbuf.and_then(|pb| {
            soften_wallpaper_pixbuf_to_surface(
                pb,
                phys_width,
                phys_height,
                theme.elevation.niri_blur_enabled,
            )
            .ok()
        });

        if let Some(wp_surf) = loaded_wallpaper {
            cr.set_source_surface(&wp_surf, 0.0, 0.0)?;
            cr.paint()?;

            // When wallpaper blur is disabled via `theme.elevation.niri_blur_enabled = false`,
            // deepen the readability veil slightly so typography over crisp photos stays legible.
            let unblurred_lift: f64 = if theme.elevation.niri_blur_enabled {
                0.0
            } else {
                0.10
            };
            let (veil_rgb, veil_alpha) = if dark {
                (r.surface_sunken, (0.56 + unblurred_lift).min(0.76))
            } else {
                (r.surface_card, (0.46 + unblurred_lift).min(0.66))
            };
            set_rgb_alpha(&cr, veil_rgb, veil_alpha);
            cr.rectangle(0.0, 0.0, w, h);
            cr.fill()?;
        } else {
            let bg_grad = LinearGradient::new(0.0, 0.0, w * 0.85, h);
            let c0 = r.surface_sunken;
            let c1 = r.background.mix(
                r.accent,
                if dark {
                    gradient_spec.accent_mix_dark
                } else {
                    gradient_spec.accent_mix_light
                },
            );
            let c2 = r.surface_low.mix(
                r.secondary,
                if dark {
                    gradient_spec.secondary_mix_dark
                } else {
                    gradient_spec.secondary_mix_light
                },
            );
            add_stop_rgb(&bg_grad, 0.0, c0, 1.0);
            add_stop_rgb(&bg_grad, 0.52, c1, 1.0);
            add_stop_rgb(&bg_grad, 1.0, c2, 1.0);
            cr.set_source(&bg_grad)?;
            cr.rectangle(0.0, 0.0, w, h);
            cr.fill()?;
        }

        let bloom = RadialGradient::new(w * 0.5, h * 0.24, w * 0.02, w * 0.5, h * 0.24, w * 0.44);
        add_stop_rgb(&bloom, 0.0, r.accent, if dark { 0.11 } else { 0.07 });
        add_stop_rgb(&bloom, 0.55, r.secondary, if dark { 0.03 } else { 0.02 });
        add_stop_rgb(&bloom, 1.0, r.background, 0.0);
        cr.set_source(&bloom)?;
        cr.rectangle(0.0, 0.0, w, h);
        cr.fill()?;

        let vig = RadialGradient::new(w * 0.5, h * 0.48, h * 0.22, w * 0.5, h * 0.50, w * 0.72);
        let edge_pole = if dark {
            Rgb::BLACK.mix(r.surface_sunken, 0.35)
        } else {
            r.surface_sunken.mix(r.ink, 0.12)
        };
        add_stop_rgb(&vig, 0.0, edge_pole, 0.0);
        add_stop_rgb(&vig, 0.65, edge_pole, if dark { 0.34 } else { 0.10 });
        add_stop_rgb(&vig, 1.0, edge_pole, if dark { 0.74 } else { 0.22 });
        cr.set_source(&vig)?;
        cr.rectangle(0.0, 0.0, w, h);
        cr.fill()?;

        let s = if scale_factor.is_finite() {
            scale_factor.clamp(0.75, 4.0)
        } else {
            1.0
        };
        draw_architectural_corner_ticks(&cr, w, h, s, theme);

        drop(cr);
        surface.flush();
        let stride = surface.stride() as usize;
        if let Ok(mut data) = surface.data() {
            apply_triangular_dither_rgb24(
                &mut data,
                phys_width as usize,
                phys_height as usize,
                stride,
            );
        }

        Ok(Self {
            phys_width,
            phys_height,
            surface,
        })
    }
}

#[inline]
pub fn hash_dither_seed(x: usize, y: usize, channel: usize) -> u64 {
    let mut z = (x as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15)
        ^ (y as u64).wrapping_mul(0xBF58_476D_1CE4_E5B9)
        ^ ((channel as u64).wrapping_add(1)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

/// Zero-mean deterministic triangular-PDF dither delta in `[-1.5, +1.5]` 8-bit LSB units
/// (`±1.5 / 255` normalized) to eliminate smooth 8-bit radial/linear gradient banding.
#[inline]
pub fn triangular_dither_delta(x: usize, y: usize, channel: usize) -> f64 {
    let h = hash_dither_seed(x, y, channel);
    const INV_24: f64 = 1.0 / ((1_u64 << 24) as f64);
    let u1 = ((h & 0x00FF_FFFF) as f64) * INV_24;
    let u2 = (((h >> 24) & 0x00FF_FFFF) as f64) * INV_24;
    ((u1 + u2) - 1.0) * 1.5
}

pub fn apply_triangular_dither_rgb24(data: &mut [u8], width: usize, height: usize, stride: usize) {
    for y in 0..height {
        let row_start = y * stride;
        let Some(row) = data.get_mut(row_start..row_start + width * 4) else {
            break;
        };
        for (x, px_bytes) in row.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            let px = u32::from_ne_bytes([px_bytes[0], px_bytes[1], px_bytes[2], px_bytes[3]]);
            let r = f64::from((px >> 16) & 0xFF);
            let g = f64::from((px >> 8) & 0xFF);
            let b = f64::from(px & 0xFF);
            let nr = (r + triangular_dither_delta(x, y, 0))
                .round()
                .clamp(0.0, 255.0) as u32;
            let ng = (g + triangular_dither_delta(x, y, 1))
                .round()
                .clamp(0.0, 255.0) as u32;
            let nb = (b + triangular_dither_delta(x, y, 2))
                .round()
                .clamp(0.0, 255.0) as u32;
            let out = (px & 0xFF00_0000) | (nr << 16) | (ng << 8) | nb;
            px_bytes.copy_from_slice(&out.to_ne_bytes());
        }
    }
}
