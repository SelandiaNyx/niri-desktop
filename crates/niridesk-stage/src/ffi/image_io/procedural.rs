//! Zero-I/O procedural atmospheric wallpaper synthesizer for `niridesk-stage`.
//!
//! # Responsibilities
//! - Synthesizes deterministic sRGB `RGBA8` textures derived from a [`ResolvedTheme`] for instant
//!   headless smoke testing and missing-wallpaper fallback so Snell refraction and Fresnel edge
//!   highlights always have rich multi-frequency content.
//!
//! # Non-Responsibilities
//! - Performs no disk I/O and loads no external libraries.

use niridesk_design::ResolvedTheme;

use super::DecodedRgbaImage;

/// Generate a crisp, zero-I/O procedural atmospheric wallpaper derived from `theme`.
///
/// Dimensions are clamped to `1..=4096` per axis.
pub fn generate_procedural_wallpaper_rgba(
    width: u32,
    height: u32,
    theme: &ResolvedTheme,
) -> DecodedRgbaImage {
    let w = width.clamp(1, 4096);
    let h = height.clamp(1, 4096);
    let mut rgba = vec![0u8; (w as usize) * (h as usize) * 4];

    let bg = theme.roles.background;
    let card = theme.roles.surface_high;
    let accent = theme.roles.accent;
    let secondary = theme.roles.secondary;

    let inv_w = 1.0 / (w.max(1) as f32);
    let inv_h = 1.0 / (h.max(1) as f32);

    for y in 0..h {
        let v = y as f32 * inv_h;
        for x in 0..w {
            let u = x as f32 * inv_w;

            // Smooth atmospheric gradient + diagonal ribbon bands for clear refraction visibility.
            let g1 = (u * 0.7 + v * 0.3).clamp(0.0, 1.0).powf(1.2);
            let glow_a = (-(u - 0.22).powi(2) * 9.0 - (v - 0.30).powi(2) * 9.0).exp();
            let glow_b = (-(u - 0.78).powi(2) * 7.5 - (v - 0.68).powi(2) * 7.5).exp();
            let rib = 0.5 + 0.5 * ((u * 18.0 + v * 9.0) * std::f32::consts::PI).sin();
            let wave = (0.04 * rib * (0.4 + 0.6 * glow_a + 0.4 * glow_b)).clamp(0.0, 0.18);

            let mix_ch = |a: u8, b: u8, c: u8, d: u8| -> u8 {
                let base = f32::from(a) * (1.0 - g1) + f32::from(b) * g1;
                let with_glows = base
                    + (f32::from(c) - base) * (glow_a * 0.55)
                    + (f32::from(d) - base) * (glow_b * 0.45);
                let out = with_glows + (255.0 - with_glows) * wave;
                out.round().clamp(0.0, 255.0) as u8
            };

            let off = ((y as usize) * (w as usize) + (x as usize)) * 4;
            rgba[off] = mix_ch(bg.r, card.r, accent.r, secondary.r);
            rgba[off + 1] = mix_ch(bg.g, card.g, accent.g, secondary.g);
            rgba[off + 2] = mix_ch(bg.b, card.b, accent.b, secondary.b);
            rgba[off + 3] = 255;
        }
    }

    DecodedRgbaImage {
        width: w,
        height: h,
        rgba,
    }
}
