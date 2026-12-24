//! Wallpaper decoding, 3-pass separable box blur, Cairo `Rgb24` surface conversion,
//! deterministic triangular-PDF dithering, and cached full-bleed backdrop rendering.
//!
//! # Responsibilities
//! - Loads wallpapers via `gdk_pixbuf::Pixbuf`, center-crops to aspect, optionally blurs at
//!   1/4 resolution via 3-pass box blur, composites theme readability veil / bloom / vignette,
//!   and applies zero-mean triangular-PDF dithering (`±1.5 / 255`) to eliminate 8-bit banding.
//!
//! # Non-Responsibilities
//! - Does NOT read Wayland outputs, state JSON files, or GTK widgets.
//!
//! # Safety & Invariants
//! - Tiny/odd dimensions (`0`, `1`, `2`) return safely without integer underflow or OOB panics.

use std::path::Path;

use cairo::{Context, Format, ImageSurface, LinearGradient, RadialGradient};
use gdk_pixbuf::{Colorspace, InterpType, Pixbuf};
use niridesk_design::{ResolvedTheme, Rgb};

use crate::RenderError;
use crate::glass::{add_stop_rgb, draw_architectural_corner_ticks, set_rgb_alpha};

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

/// Decode a wallpaper image once so multi-monitor surfaces share the source `Pixbuf`.
pub fn load_wallpaper_pixbuf(path: &Path) -> Result<Pixbuf, String> {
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

        let s = scale_factor.clamp(0.75, 4.0);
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

pub fn soften_wallpaper_pixbuf_to_surface(
    src: &Pixbuf,
    target_w: i32,
    target_h: i32,
    blur_enabled: bool,
) -> Result<ImageSurface, String> {
    let sw = src.width().max(1);
    let sh = src.height().max(1);

    let scale = (f64::from(target_w) / f64::from(sw)).max(f64::from(target_h) / f64::from(sh));
    let crop_w = ((f64::from(target_w) / scale).round() as i32).clamp(1, sw);
    let crop_h = ((f64::from(target_h) / scale).round() as i32).clamp(1, sh);
    let crop_x = ((sw - crop_w) / 2).max(0);
    let crop_y = ((sh - crop_h) / 2).max(0);

    let cropped = src.new_subpixbuf(crop_x, crop_y, crop_w, crop_h);

    if !blur_enabled {
        let scaled = cropped
            .scale_simple(target_w, target_h, InterpType::Bilinear)
            .ok_or_else(|| "Pixbuf crisp scale failed".to_string())?;
        return pixbuf_to_cairo_rgb24(&scaled);
    }

    let blur_w = (target_w / 4).clamp(160, 1280);
    let blur_h = (target_h / 4).clamp(90, 720);
    let small = cropped
        .scale_simple(blur_w, blur_h, InterpType::Bilinear)
        .ok_or_else(|| "Pixbuf downscale failed".to_string())?;

    let mut rgb_planar = extract_rgb_tight(&small);
    box_blur_rgb_3pass(&mut rgb_planar, blur_w as usize, blur_h as usize, 7);

    let blurred_pb = Pixbuf::from_mut_slice(
        rgb_planar,
        Colorspace::Rgb,
        false,
        8,
        blur_w,
        blur_h,
        blur_w * 3,
    );
    let upscaled = blurred_pb
        .scale_simple(target_w, target_h, InterpType::Bilinear)
        .ok_or_else(|| "Pixbuf upscale failed".to_string())?;

    pixbuf_to_cairo_rgb24(&upscaled)
}

pub fn extract_rgb_tight(pb: &Pixbuf) -> Vec<u8> {
    let w = pb.width().max(0) as usize;
    let h = pb.height().max(0) as usize;
    let stride = pb.rowstride().max(0) as usize;
    let n_chan = pb.n_channels().max(0) as usize;
    let bytes = pb.read_pixel_bytes();
    let src = bytes.as_ref();

    let mut out = vec![0_u8; w * h * 3];
    if w == 0 || h == 0 || n_chan == 0 {
        return out;
    }
    for y in 0..h {
        let Some(row) = src.get(y * stride..) else {
            break;
        };
        let dst_row = &mut out[y * w * 3..(y + 1) * w * 3];
        if n_chan < 3 {
            for x in 0..w {
                let p = x * n_chan;
                let Some(&gray) = row.get(p) else {
                    break;
                };
                let d = x * 3;
                dst_row[d] = gray;
                dst_row[d + 1] = gray;
                dst_row[d + 2] = gray;
            }
        } else {
            for x in 0..w {
                let p = x * n_chan;
                if p + 2 >= row.len() {
                    break;
                }
                let d = x * 3;
                dst_row[d] = row[p];
                dst_row[d + 1] = row[p + 1];
                dst_row[d + 2] = row[p + 2];
            }
        }
    }
    out
}

pub fn box_blur_rgb_3pass(buf: &mut [u8], w: usize, h: usize, radius: usize) {
    if w < 3 || h < 3 || radius == 0 {
        return;
    }
    let r = radius.min(w / 2).min(h / 2);
    if r == 0 {
        return;
    }
    let mut scratch = vec![0_u8; buf.len()];
    let kernel = (2 * r + 1) as u32;

    for _ in 0..3 {
        for y in 0..h {
            let row_off = y * w * 3;
            let mut sum_r = 0_u32;
            let mut sum_g = 0_u32;
            let mut sum_b = 0_u32;
            for ix in 0..=(2 * r) {
                let cx = ix.saturating_sub(r).min(w - 1);
                let p = row_off + cx * 3;
                sum_r += u32::from(buf[p]);
                sum_g += u32::from(buf[p + 1]);
                sum_b += u32::from(buf[p + 2]);
            }
            for x in 0..w {
                let d = row_off + x * 3;
                scratch[d] = (sum_r / kernel) as u8;
                scratch[d + 1] = (sum_g / kernel) as u8;
                scratch[d + 2] = (sum_b / kernel) as u8;

                let remove_x = x.saturating_sub(r);
                let add_x = (x + r + 1).min(w - 1);
                let pr = row_off + remove_x * 3;
                let pa = row_off + add_x * 3;
                sum_r = sum_r + u32::from(buf[pa]) - u32::from(buf[pr]);
                sum_g = sum_g + u32::from(buf[pa + 1]) - u32::from(buf[pr + 1]);
                sum_b = sum_b + u32::from(buf[pa + 2]) - u32::from(buf[pr + 2]);
            }
        }

        for x in 0..w {
            let mut sum_r = 0_u32;
            let mut sum_g = 0_u32;
            let mut sum_b = 0_u32;
            for iy in 0..=(2 * r) {
                let cy = iy.saturating_sub(r).min(h - 1);
                let p = (cy * w + x) * 3;
                sum_r += u32::from(scratch[p]);
                sum_g += u32::from(scratch[p + 1]);
                sum_b += u32::from(scratch[p + 2]);
            }
            for y in 0..h {
                let d = (y * w + x) * 3;
                buf[d] = (sum_r / kernel) as u8;
                buf[d + 1] = (sum_g / kernel) as u8;
                buf[d + 2] = (sum_b / kernel) as u8;

                let remove_y = y.saturating_sub(r);
                let add_y = (y + r + 1).min(h - 1);
                let pr = (remove_y * w + x) * 3;
                let pa = (add_y * w + x) * 3;
                sum_r = sum_r + u32::from(scratch[pa]) - u32::from(scratch[pr]);
                sum_g = sum_g + u32::from(scratch[pa + 1]) - u32::from(scratch[pr + 1]);
                sum_b = sum_b + u32::from(scratch[pa + 2]) - u32::from(scratch[pr + 2]);
            }
        }
    }
}

pub(crate) fn pixbuf_rows_to_cairo_bgrx(
    src: &[u8],
    w: usize,
    h: usize,
    n_chan: usize,
    src_stride: usize,
    dst_stride: usize,
) -> Result<Vec<u8>, String> {
    if w == 0 || h == 0 || !matches!(n_chan, 1..=4) {
        return Err(format!("Unsupported Pixbuf layout: {w}x{h} ch={n_chan}"));
    }
    let src_row_bytes = w
        .checked_mul(n_chan)
        .ok_or_else(|| "Pixbuf row width overflow".to_string())?;
    let dst_row_bytes = w
        .checked_mul(4)
        .ok_or_else(|| "Cairo row width overflow".to_string())?;
    if src_stride < src_row_bytes || dst_stride < dst_row_bytes {
        return Err("Pixbuf/Cairo rowstride smaller than pixel row".to_string());
    }
    let src_required = src_stride
        .checked_mul(h - 1)
        .and_then(|v| v.checked_add(src_row_bytes))
        .ok_or_else(|| "Pixbuf buffer size overflow".to_string())?;
    if src.len() < src_required {
        return Err("Pixbuf buffer shorter than expected layout".to_string());
    }
    let dst_len = dst_stride
        .checked_mul(h)
        .ok_or_else(|| "Cairo surface size overflow".to_string())?;
    let mut dst_data = vec![0_u8; dst_len];

    for y in 0..h {
        let srow = &src[y * src_stride..y * src_stride + src_row_bytes];
        let drow = &mut dst_data[y * dst_stride..y * dst_stride + dst_row_bytes];
        match n_chan {
            1 => {
                for (x, &luma) in srow.iter().enumerate() {
                    let dp = x * 4;
                    drow[dp..dp + 4].copy_from_slice(&[luma, luma, luma, 0xFF]);
                }
            }
            2 => {
                for (x, chunk) in srow.as_chunks::<2>().0.iter().enumerate() {
                    let luma = chunk[0];
                    let dp = x * 4;
                    drow[dp..dp + 4].copy_from_slice(&[luma, luma, luma, 0xFF]);
                }
            }
            3 => {
                for (x, chunk) in srow.as_chunks::<3>().0.iter().enumerate() {
                    let dp = x * 4;
                    drow[dp..dp + 4].copy_from_slice(&[chunk[2], chunk[1], chunk[0], 0xFF]);
                }
            }
            4 => {
                for (x, chunk) in srow.as_chunks::<4>().0.iter().enumerate() {
                    let dp = x * 4;
                    drow[dp..dp + 4].copy_from_slice(&[chunk[2], chunk[1], chunk[0], 0xFF]);
                }
            }
            _ => return Err(format!("Unsupported Pixbuf channel count: {n_chan}")),
        }
    }
    Ok(dst_data)
}

pub fn pixbuf_to_cairo_rgb24(pb: &Pixbuf) -> Result<ImageSurface, String> {
    if pb.bits_per_sample() != 8 {
        return Err(format!(
            "Unsupported Pixbuf bits_per_sample: {}",
            pb.bits_per_sample()
        ));
    }
    let w = pb.width();
    let h = pb.height();
    let w_u = usize::try_from(w).map_err(|_| "Invalid negative Pixbuf width".to_string())?;
    let h_u = usize::try_from(h).map_err(|_| "Invalid negative Pixbuf height".to_string())?;
    let src_stride =
        usize::try_from(pb.rowstride()).map_err(|_| "Invalid negative rowstride".to_string())?;
    let n_chan =
        usize::try_from(pb.n_channels()).map_err(|_| "Invalid negative channels".to_string())?;
    let dst_stride = Format::Rgb24
        .stride_for_width(u32::try_from(w).map_err(|_| "Invalid width".to_string())?)
        .map_err(|e| e.to_string())?;
    let dst_stride_u =
        usize::try_from(dst_stride).map_err(|_| "Invalid negative Cairo stride".to_string())?;

    let pixel_bytes = pb.read_pixel_bytes();
    let dst_data =
        pixbuf_rows_to_cairo_bgrx(pixel_bytes.as_ref(), w_u, h_u, n_chan, src_stride, dst_stride_u)?;

    ImageSurface::create_for_data(dst_data, Format::Rgb24, w, h, dst_stride)
        .map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use niridesk_design::{ColorMode, EyeCareMode, default_preset};

    #[test]
    fn pixbuf_rows_to_cairo_bgrx_handles_grayscale_rgb_rgba_and_rejects_invalid() {
        // 1-channel grayscale with padded rowstride (2x1, src_stride=4, dst_stride=8)
        assert_eq!(
            pixbuf_rows_to_cairo_bgrx(&[10, 220, 0, 0], 2, 1, 1, 4, 8).unwrap(),
            vec![10, 10, 10, 0xFF, 220, 220, 220, 0xFF]
        );
        // 2-channel gray+alpha (2x1)
        assert_eq!(
            pixbuf_rows_to_cairo_bgrx(&[30, 5, 190, 250], 2, 1, 2, 4, 8).unwrap(),
            vec![30, 30, 30, 0xFF, 190, 190, 190, 0xFF]
        );
        // 3-channel RGB -> Cairo little-endian BGRX
        assert_eq!(
            pixbuf_rows_to_cairo_bgrx(&[1, 2, 3], 1, 1, 3, 3, 4).unwrap(),
            vec![3, 2, 1, 0xFF]
        );
        // 4-channel RGBA -> Cairo BGRX
        assert_eq!(
            pixbuf_rows_to_cairo_bgrx(&[4, 5, 6, 7], 1, 1, 4, 4, 4).unwrap(),
            vec![6, 5, 4, 0xFF]
        );
        // Invalid channel counts & truncated buffers
        assert!(pixbuf_rows_to_cairo_bgrx(&[1], 1, 1, 0, 0, 4).is_err());
        assert!(pixbuf_rows_to_cairo_bgrx(&[1, 2, 3, 4, 5], 1, 1, 5, 5, 4).is_err());
        assert!(pixbuf_rows_to_cairo_bgrx(&[1, 2], 1, 1, 3, 3, 4).is_err());
        assert!(pixbuf_rows_to_cairo_bgrx(&[1, 2, 3], 1, 1, 3, 3, 2).is_err());
    }

    #[test]
    fn triangular_dither_bounds_and_mean() {
        let mut sum = 0.0_f64;
        let mut count = 0_usize;
        for y in 0..32 {
            for x in 0..32 {
                for ch in 0..3 {
                    let d = triangular_dither_delta(x, y, ch);
                    assert!((-1.5..=1.5).contains(&d), "delta out of bounds: {d}");
                    sum += d;
                    count += 1;
                }
            }
        }
        let mean = sum / count as f64;
        assert!(mean.abs() < 0.1, "dither mean should be near zero: {mean}");
    }

    #[test]
    fn box_blur_handles_tiny_and_odd_dimensions() {
        let mut tiny = vec![100_u8; 2 * 2 * 3];
        box_blur_rgb_3pass(&mut tiny, 2, 2, 7);
        assert!(tiny.iter().all(|&v| v == 100));

        let mut odd = vec![0_u8; 5 * 7 * 3];
        odd[0] = 255;
        odd[1] = 128;
        odd[2] = 64;
        box_blur_rgb_3pass(&mut odd, 5, 7, 10);
        assert!(odd[0] < 255);
    }

    #[test]
    fn backdrop_cache_builds_non_degenerate_surface_without_wayland() {
        let theme = default_preset().resolve(ColorMode::Dark, EyeCareMode::Standard, false);
        let cache = BackdropCache::build_with_pixbuf(320, 180, 1.0, &theme, None)
            .expect("backdrop should build offscreen");
        assert_eq!(cache.dimensions(), (320, 180));
        let mut copy = ImageSurface::create(Format::Rgb24, 320, 180).expect("copy surface");
        let cr = Context::new(&copy).expect("context");
        cr.set_source_surface(cache.surface(), 0.0, 0.0).expect("source");
        cr.paint().expect("paint");
        drop(cr);
        copy.flush();
        let data = copy.data().expect("surface pixels readable");
        let first = data[0];
        assert!(
            data.iter().any(|&b| b != first),
            "backdrop frame must not be a uniform solid color"
        );
    }

    fn surface_pixels(surface: &ImageSurface) -> Vec<u8> {
        let mut copy =
            ImageSurface::create(Format::Rgb24, surface.width(), surface.height()).expect("copy");
        let cr = Context::new(&copy).expect("context");
        cr.set_source_surface(surface, 0.0, 0.0).expect("source");
        cr.paint().expect("paint");
        drop(cr);
        copy.flush();
        copy.data().expect("pixels").to_vec()
    }

    fn synthetic_checkerboard_pixbuf(w: i32, h: i32) -> Pixbuf {
        let stride = (w * 3) as usize;
        let mut raw = vec![0_u8; stride * (h as usize)];
        for y in 0..h {
            for x in 0..w {
                let checker = ((x / 8) + (y / 8)) % 2 == 0;
                let off = (y as usize) * stride + (x as usize) * 3;
                raw[off] = if checker { 220 } else { (x * 3) as u8 };
                raw[off + 1] = if checker { (y * 3) as u8 } else { 190 };
                raw[off + 2] = if checker { 80 } else { 230 };
            }
        }
        Pixbuf::from_bytes(
            &glib::Bytes::from_owned(raw),
            Colorspace::Rgb,
            false,
            8,
            w,
            h,
            stride as i32,
        )
    }

    #[test]
    fn headless_offscreen_render_regression_determinism_spec_delta_and_text() {
        let pb = synthetic_checkerboard_pixbuf(64, 64);

        // 1. Determinism & non-degenerate variance across Dark and Light polarities.
        for mode in [ColorMode::Dark, ColorMode::Light] {
            let theme = default_preset().resolve(mode, EyeCareMode::Standard, false);
            let a = BackdropCache::build_with_pixbuf_and_spec(
                320,
                180,
                1.0,
                &theme,
                Some(&pb),
                BackdropGradientSpec::default(),
            )
            .expect("build a");
            let b = BackdropCache::build_with_pixbuf_and_spec(
                320,
                180,
                1.0,
                &theme,
                Some(&pb),
                BackdropGradientSpec::default(),
            )
            .expect("build b");
            let px_a = surface_pixels(a.surface());
            let px_b = surface_pixels(b.surface());
            assert_eq!(px_a, px_b, "identical inputs must render identically ({mode:?})");
            let first = px_a[0];
            assert!(
                px_a.iter().any(|&v| v != first),
                "wallpaper-backed backdrop must not collapse to a solid color ({mode:?})"
            );
            let mean: f64 = px_a.iter().map(|&v| f64::from(v)).sum::<f64>() / px_a.len() as f64;
            assert!(
                (4.0..=251.0).contains(&mean),
                "backdrop luminance mean out of safe range ({mode:?}): {mean}"
            );
        }

        // 2. Lock default vs Greeter fallback gradient spec produces intentional visual delta.
        let dark_theme = default_preset().resolve(ColorMode::Dark, EyeCareMode::Standard, false);
        let lock_bg = BackdropCache::build_with_pixbuf_and_spec(
            320,
            180,
            1.0,
            &dark_theme,
            None,
            BackdropGradientSpec::default(),
        )
        .expect("lock gradient");
        let greeter_bg = BackdropCache::build_with_pixbuf_and_spec(
            320,
            180,
            1.0,
            &dark_theme,
            None,
            BackdropGradientSpec::GREETER,
        )
        .expect("greeter gradient");
        let lock_px = surface_pixels(lock_bg.surface());
        let greeter_px = surface_pixels(greeter_bg.surface());
        let delta_pixels = lock_px
            .iter()
            .zip(greeter_px.iter())
            .filter(|(a, b)| a != b)
            .count();
        assert!(
            delta_pixels > 1000,
            "lock default vs GREETER fallback gradient should differ meaningfully (delta={delta_pixels})"
        );

        // 3. Contrast scrim halo & Pango/Cairo centered text render visibly without Wayland.
        let plain = ImageSurface::create(Format::Rgb24, 320, 180).expect("plain");
        {
            let cr = Context::new(&plain).expect("cr");
            cr.set_source_rgb(0.12, 0.14, 0.18);
            cr.paint().expect("paint bg");
        }
        let plain_px = surface_pixels(&plain);

        let overlaid = ImageSurface::create(Format::Rgb24, 320, 180).expect("overlaid");
        {
            let cr = Context::new(&overlaid).expect("cr");
            cr.set_source_rgb(0.12, 0.14, 0.18);
            cr.paint().expect("paint bg");
            crate::glass::draw_contrast_scrim_halo(
                &cr,
                160.0,
                90.0,
                90.0,
                Rgb::new(0, 0, 0),
                0.55,
            )
            .expect("scrim halo");
            let (tw, th) = crate::text_and_badges::draw_centered_text(
                &cr,
                160.0,
                70.0,
                "12:34",
                "sans-serif",
                36.0,
                pango::Weight::Semibold,
                true,
                0.0,
                Rgb::new(240, 246, 252),
                1.0,
                0.45,
                true,
            );
            assert!(tw > 10.0 && th > 10.0, "text layout size too small: {tw}x{th}");
        }
        let overlaid_px = surface_pixels(&overlaid);
        let changed = plain_px
            .iter()
            .zip(overlaid_px.iter())
            .filter(|(a, b)| a != b)
            .count();
        assert!(
            changed > 500,
            "scrim halo + centered text must visibly alter offscreen buffer (changed={changed})"
        );
    }
}
