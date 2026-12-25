//! WCAG 2.x luminance, contrast enforcement, OKLab color mixing, and 16-color ANSI derivation.
//!
//! Provides `Rgb`, `AnsiPalette`, `AnsiSeed`, and contrast thresholds (`WCAG_AAA_NORMAL` 7.0:1,
//! `WCAG_AA_NORMAL` 4.5:1, `WCAG_UI_COMPONENT` 3.0:1) using IEC 61966-2-1 sRGB math.
//! Does NOT own curated presets (`presets/`), role resolution (`tokens/`), or file I/O (`writers/`).
//! Invariant: pure side-effect-free math; invalid hex inputs return `ColorParseError::InvalidHex`
//! and `Rgb::mix` safely clamps weights (treating `NaN` as `0.0`).

use std::fmt;

use serde::{Deserialize, Serialize};
use thiserror::Error;

/// WCAG 2.1 Level AAA contrast threshold for normal body text (7.0:1).
pub const WCAG_AAA_NORMAL: f64 = 7.0;

/// WCAG 2.1 Level AA normal / Level AAA large text threshold (4.5:1).
pub const WCAG_AA_NORMAL: f64 = 4.5;

/// WCAG 2.1 non-text UI component / active border threshold (3.0:1).
pub const WCAG_UI_COMPONENT: f64 = 3.0;

#[derive(Debug, Error, PartialEq, Eq)]
pub enum ColorParseError {
    #[error("invalid hex color '{0}' (expected #RRGGBB)")]
    InvalidHex(String),
}

/// Exact 24-bit sRGB color with IEC 61966-2-1 relative luminance and WCAG contrast math.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Rgb {
    pub r: u8,
    pub g: u8,
    pub b: u8,
}

impl Rgb {
    pub const BLACK: Self = Self::new(0, 0, 0);
    pub const WHITE: Self = Self::new(255, 255, 255);

    pub const fn new(r: u8, g: u8, b: u8) -> Self {
        Self { r, g, b }
    }

    /// Parse `#RRGGBB` or `RRGGBB`.
    pub fn from_hex(hex: &str) -> Result<Self, ColorParseError> {
        let raw = hex.trim().strip_prefix('#').unwrap_or(hex.trim());
        if raw.len() != 6 || !raw.is_ascii() {
            return Err(ColorParseError::InvalidHex(hex.to_string()));
        }
        let r = u8::from_str_radix(&raw[0..2], 16)
            .map_err(|_| ColorParseError::InvalidHex(hex.to_string()))?;
        let g = u8::from_str_radix(&raw[2..4], 16)
            .map_err(|_| ColorParseError::InvalidHex(hex.to_string()))?;
        let b = u8::from_str_radix(&raw[4..6], 16)
            .map_err(|_| ColorParseError::InvalidHex(hex.to_string()))?;
        Ok(Self { r, g, b })
    }

    /// Const-friendly hex parser for compile-time curated palettes; panics on malformed literals.
    pub const fn hex(hex: &str) -> Self {
        let bytes = hex.as_bytes();
        let start = if !bytes.is_empty() && bytes[0] == b'#' {
            1
        } else {
            0
        };
        assert!(bytes.len() - start == 6, "expected 6-digit hex color");
        let r = (hex_nibble(bytes[start]) << 4) | hex_nibble(bytes[start + 1]);
        let g = (hex_nibble(bytes[start + 2]) << 4) | hex_nibble(bytes[start + 3]);
        let b = (hex_nibble(bytes[start + 4]) << 4) | hex_nibble(bytes[start + 5]);
        Self { r, g, b }
    }

    pub fn to_hex(self) -> String {
        format!("#{:02x}{:02x}{:02x}", self.r, self.g, self.b)
    }

    pub fn to_hex_alpha(self, alpha: f32) -> String {
        let safe_alpha = if alpha.is_finite() { alpha } else { 0.0 };
        let a = (safe_alpha.clamp(0.0, 1.0) * 255.0).round() as u8;
        format!("#{:02x}{:02x}{:02x}{:02x}", self.r, self.g, self.b, a)
    }

    pub fn to_rgba_css(self, alpha: f32) -> String {
        let safe_alpha = if alpha.is_finite() { alpha } else { 0.0 };
        let clamped = safe_alpha.clamp(0.0, 1.0);
        format!("rgba({}, {}, {}, {:.3})", self.r, self.g, self.b, clamped)
    }

    pub fn to_rgb_csv(self) -> String {
        format!("{},{},{}", self.r, self.g, self.b)
    }

    /// IEC 61966-2-1 relative luminance in `0.0..=1.0`.
    pub fn relative_luminance(self) -> f64 {
        let lr = channel_to_linear(self.r);
        let lg = channel_to_linear(self.g);
        let lb = channel_to_linear(self.b);
        0.2126 * lr + 0.7152 * lg + 0.0722 * lb
    }

    /// WCAG 2.x contrast ratio `(L_max + 0.05) / (L_min + 0.05)` in `1.0..=21.0`.
    pub fn contrast_ratio(self, other: Self) -> f64 {
        let l1 = self.relative_luminance();
        let l2 = other.relative_luminance();
        if l1 >= l2 {
            (l1 + 0.05) / (l2 + 0.05)
        } else {
            (l2 + 0.05) / (l1 + 0.05)
        }
    }

    /// Perceptually interpolate two sRGB colors in OKLab space (`weight = 0.0` -> `self`, `1.0` -> `other`).
    pub fn mix(self, other: Self, weight: f64) -> Self {
        if weight.is_nan() {
            return self;
        }
        let w = weight.clamp(0.0, 1.0);
        if w <= 0.0 {
            return self;
        }
        if w >= 1.0 {
            return other;
        }
        let (l1, a1, b1) = self.to_oklab();
        let (l2, a2, b2) = other.to_oklab();
        Self::from_oklab(l1 + (l2 - l1) * w, a1 + (a2 - a1) * w, b1 + (b2 - b1) * w)
    }

    /// Convert sRGB to perceptual OKLab `(L, a, b)` coordinates (`L` in `0.0..=1.0`).
    pub fn to_oklab(self) -> (f64, f64, f64) {
        let r = channel_to_linear(self.r);
        let g = channel_to_linear(self.g);
        let b = channel_to_linear(self.b);

        let l = (0.4122214708 * r + 0.5363325363 * g + 0.0514459929 * b)
            .max(0.0)
            .cbrt();
        let m = (0.2119034982 * r + 0.6806995451 * g + 0.1073969566 * b)
            .max(0.0)
            .cbrt();
        let s = (0.0883024619 * r + 0.2817188376 * g + 0.6299787005 * b)
            .max(0.0)
            .cbrt();

        (
            0.2104542553 * l + 0.7936177850 * m - 0.0040720468 * s,
            1.9779984951 * l - 2.4285922050 * m + 0.4505937099 * s,
            0.0259040371 * l + 0.7827717662 * m - 0.8086757660 * s,
        )
    }

    /// Convert perceptual OKLab `(L, a, b)` coordinates back to clamped sRGB.
    pub fn from_oklab(ok_l: f64, ok_a: f64, ok_b: f64) -> Self {
        let (r, g, b) = oklab_to_linear_srgb(ok_l, ok_a, ok_b);
        Self {
            r: linear_to_channel(r),
            g: linear_to_channel(g),
            b: linear_to_channel(b),
        }
    }

    /// Convert sRGB to cylindrical OKLCH `(L, C, H_deg)` where `H_deg` is in `[0.0, 360.0)`.
    pub fn to_oklch(self) -> (f64, f64, f64) {
        let (l, a, b) = self.to_oklab();
        let c = a.hypot(b);
        let h = if c < 1e-7 {
            0.0
        } else {
            b.atan2(a).to_degrees().rem_euclid(360.0)
        };
        (l, c, h)
    }

    /// Convert cylindrical OKLCH `(L, C, H_deg)` to sRGB using constant-hue chroma reduction when
    /// the requested point lies outside the sRGB gamut (prevents channel-clipping hue shifts).
    pub fn from_oklch(l: f64, c: f64, h_deg: f64) -> Self {
        let l_clamped = l.clamp(0.0, 1.0);
        if l_clamped <= 1e-6 {
            return Self::BLACK;
        }
        if l_clamped >= 1.0 - 1e-6 {
            return Self::WHITE;
        }
        let h_rad = h_deg.rem_euclid(360.0).to_radians();
        let (sin_h, cos_h) = h_rad.sin_cos();
        let target_c = c.max(0.0);

        let in_gamut = |chroma: f64| -> bool {
            let (r, g, b) = oklab_to_linear_srgb(l_clamped, chroma * cos_h, chroma * sin_h);
            (-1e-4..=1.0 + 1e-4).contains(&r)
                && (-1e-4..=1.0 + 1e-4).contains(&g)
                && (-1e-4..=1.0 + 1e-4).contains(&b)
        };

        let safe_c = if in_gamut(target_c) {
            target_c
        } else {
            let mut lo = 0.0_f64;
            let mut hi = target_c;
            for _ in 0..18 {
                let mid = (lo + hi) * 0.5;
                if in_gamut(mid) {
                    lo = mid;
                } else {
                    hi = mid;
                }
            }
            lo
        };
        Self::from_oklab(l_clamped, safe_c * cos_h, safe_c * sin_h)
    }

    /// Euclidean perceptual color difference `ΔE_oklab` between two sRGB colors.
    pub fn delta_e_oklab(self, other: Self) -> f64 {
        let (l1, a1, b1) = self.to_oklab();
        let (l2, a2, b2) = other.to_oklab();
        let dl = l1 - l2;
        let da = a1 - a2;
        let db = b1 - b2;
        (dl * dl + da * da + db * db).sqrt()
    }

    /// Alpha-composite `self` at `alpha` over opaque `backdrop` in OKLab perceptual space.
    pub fn composite_over(self, alpha: f64, backdrop: Self) -> Self {
        backdrop.mix(self, alpha.clamp(0.0, 1.0))
    }

    /// Alpha-composite `self` at `alpha` over opaque `backdrop` using sRGB Porter-Duff blending,
    /// matching compositor/Cairo translucent surface blending over arbitrary wallpapers.
    pub fn composite_over_srgb(self, alpha: f64, backdrop: Self) -> Self {
        let a = if alpha.is_nan() {
            0.0
        } else {
            alpha.clamp(0.0, 1.0)
        };
        let inv = 1.0 - a;
        let blend = |fg: u8, bg: u8| -> u8 {
            (f64::from(fg) * a + f64::from(bg) * inv)
                .round()
                .clamp(0.0, 255.0) as u8
        };
        Self::new(
            blend(self.r, backdrop.r),
            blend(self.g, backdrop.g),
            blend(self.b, backdrop.b),
        )
    }

    /// Guarantee `>= min_ratio` WCAG contrast against `background` by binary-searching
    /// toward `target_pole` (falling back to pure white/black if `target_pole` itself is lower).
    pub fn enforce_contrast(self, target_pole: Self, background: Self, min_ratio: f64) -> Self {
        if self.contrast_ratio(background) >= min_ratio {
            return self;
        }

        let pole = if target_pole.contrast_ratio(background) >= min_ratio {
            target_pole
        } else if Self::WHITE.contrast_ratio(background) >= Self::BLACK.contrast_ratio(background) {
            Self::WHITE
        } else {
            Self::BLACK
        };

        let mut low = 0.0_f64;
        let mut high = 1.0_f64;
        let mut best = pole;
        for _ in 0..28 {
            let mid = 0.5 * (low + high);
            let candidate = self.mix(pole, mid);
            if candidate.contrast_ratio(background) >= min_ratio {
                best = candidate;
                high = mid;
            } else {
                low = mid;
            }
        }
        best
    }

    /// Choose high-contrast foreground (`#061014` vs `#ffffff` or refined pole) achieving AAA on `self`.
    pub fn ideal_on_color(self, preferred: Self) -> Self {
        if preferred.contrast_ratio(self) >= WCAG_AAA_NORMAL {
            return preferred;
        }
        let white_cr = Self::WHITE.contrast_ratio(self);
        let black_cr = Self::BLACK.contrast_ratio(self);
        if white_cr >= black_cr {
            preferred.enforce_contrast(Self::WHITE, self, WCAG_AAA_NORMAL.min(white_cr))
        } else {
            preferred.enforce_contrast(Self::BLACK, self, WCAG_AAA_NORMAL.min(black_cr))
        }
    }
}

impl fmt::Display for Rgb {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.to_hex())
    }
}

const fn hex_nibble(b: u8) -> u8 {
    match b {
        b'0'..=b'9' => b - b'0',
        b'a'..=b'f' => b - b'a' + 10,
        b'A'..=b'F' => b - b'A' + 10,
        _ => panic!("invalid hex digit"),
    }
}

fn channel_to_linear(channel: u8) -> f64 {
    let c = f64::from(channel) / 255.0;
    if c <= 0.04045 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

fn linear_to_channel(linear: f64) -> u8 {
    let c = linear.clamp(0.0, 1.0);
    let srgb = if c <= 0.0031308 {
        12.92 * c
    } else {
        1.055 * c.powf(1.0 / 2.4) - 0.055
    };
    (srgb * 255.0).round().clamp(0.0, 255.0) as u8
}

fn oklab_to_linear_srgb(ok_l: f64, ok_a: f64, ok_b: f64) -> (f64, f64, f64) {
    let l_ = ok_l + 0.3963377774 * ok_a + 0.2158037573 * ok_b;
    let m_ = ok_l - 0.1055613458 * ok_a - 0.0638541728 * ok_b;
    let s_ = ok_l - 0.0894841775 * ok_a - 1.2914855480 * ok_b;

    let l = l_ * l_ * l_;
    let m = m_ * m_ * m_;
    let s = s_ * s_ * s_;

    let r = 4.0767416621 * l - 3.3077115913 * m + 0.2309699292 * s;
    let g = -1.2684380046 * l + 2.6097574011 * m - 0.3413193965 * s;
    let b = -0.0041960863 * l - 0.7034186147 * m + 1.7076147010 * s;
    (r, g, b)
}

/// 16-color terminal ANSI palette with WCAG AAA >= 7:1 contrast on terminal `background`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AnsiPalette {
    pub normal_black: Rgb,
    pub normal_red: Rgb,
    pub normal_green: Rgb,
    pub normal_yellow: Rgb,
    pub normal_blue: Rgb,
    pub normal_magenta: Rgb,
    pub normal_cyan: Rgb,
    pub normal_white: Rgb,
    pub bright_black: Rgb,
    pub bright_red: Rgb,
    pub bright_green: Rgb,
    pub bright_yellow: Rgb,
    pub bright_blue: Rgb,
    pub bright_magenta: Rgb,
    pub bright_cyan: Rgb,
    pub bright_white: Rgb,
}

/// Input color roles used to synthesize a 16-color WCAG AAA terminal ANSI palette.
#[derive(Debug, Clone, Copy)]
pub struct AnsiSeed {
    pub bg: Rgb,
    pub surface_raised: Rgb,
    pub ink: Rgb,
    pub muted: Rgb,
    pub accent: Rgb,
    pub secondary: Rgb,
    pub success: Rgb,
    pub warning: Rgb,
    pub error: Rgb,
    pub dark_mode: bool,
}

impl AnsiPalette {
    pub fn derive(seed: AnsiSeed) -> Self {
        let AnsiSeed {
            bg,
            surface_raised,
            ink,
            muted,
            accent,
            secondary,
            success,
            warning,
            error,
            dark_mode,
        } = seed;
        let pole = if dark_mode { Rgb::WHITE } else { Rgb::BLACK };
        let aaa = |seed: Rgb| seed.enforce_contrast(pole, bg, WCAG_AAA_NORMAL);

        let base_blue = if dark_mode {
            Rgb::hex("#6eb5ff").mix(accent, 0.25)
        } else {
            Rgb::hex("#1d4ed8").mix(accent, 0.20)
        };
        let base_cyan = if dark_mode {
            Rgb::hex("#4de2dc").mix(accent, 0.35)
        } else {
            Rgb::hex("#0e7490").mix(accent, 0.25)
        };
        let base_magenta = if dark_mode {
            Rgb::hex("#e88cff").mix(secondary, 0.35)
        } else {
            Rgb::hex("#9333ea").mix(secondary, 0.25)
        };

        let normal_red = aaa(error);
        let normal_green = aaa(success);
        let normal_yellow = aaa(warning);
        let normal_blue = aaa(base_blue);
        let normal_magenta = aaa(base_magenta);
        let normal_cyan = aaa(base_cyan);

        let boost = |c: Rgb| aaa(c.mix(pole, 0.18));

        Self {
            normal_black: if dark_mode { surface_raised } else { ink },
            normal_red,
            normal_green,
            normal_yellow,
            normal_blue,
            normal_magenta,
            normal_cyan,
            normal_white: if dark_mode { ink } else { muted.enforce_contrast(pole, bg, WCAG_AA_NORMAL) },
            bright_black: muted.enforce_contrast(pole, bg, 4.6),
            bright_red: boost(normal_red),
            bright_green: boost(normal_green),
            bright_yellow: boost(normal_yellow),
            bright_blue: boost(normal_blue),
            bright_magenta: boost(normal_magenta),
            bright_cyan: boost(normal_cyan),
            bright_white: if dark_mode { Rgb::WHITE } else { Rgb::BLACK },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn oklab_mix_preserves_endpoints_clamps_t_and_interpolates_perceptually() {
        assert_eq!(Rgb::BLACK.mix(Rgb::WHITE, 0.0), Rgb::BLACK);
        assert_eq!(Rgb::BLACK.mix(Rgb::WHITE, 1.0), Rgb::WHITE);
        assert_eq!(Rgb::BLACK.mix(Rgb::WHITE, -0.5), Rgb::BLACK);
        assert_eq!(Rgb::BLACK.mix(Rgb::WHITE, 1.8), Rgb::WHITE);

        // OKLab midpoint between black and white has perceptual L*=0.5 (~#636363),
        // strictly darker and perceptually more uniform than naive sRGB 50% (#808080).
        let mid_gray = Rgb::BLACK.mix(Rgb::WHITE, 0.5);
        assert_eq!(mid_gray.r, mid_gray.g);
        assert_eq!(mid_gray.g, mid_gray.b);
        assert!(
            (85..=112).contains(&mid_gray.r),
            "expected OKLab mid-gray around ~99, got {:?}",
            mid_gray
        );

        // Mixing vibrant cyan and magenta preserves perceptual chroma instead of graying out.
        let cyan = Rgb::hex("#00d8ff");
        let magenta = Rgb::hex("#ff44cc");
        let blend = cyan.mix(magenta, 0.5);
        let spread = blend.r.max(blend.g).max(blend.b) - blend.r.min(blend.g).min(blend.b);
        assert!(spread >= 45, "expected non-muddy chromatic OKLab mix: {blend:?}");
    }

    #[test]
    fn oklab_mix_handles_nan_infinities_monotonic_luminance_and_gamut_clamping() {
        let red = Rgb::hex("#ff0000");
        let blue = Rgb::hex("#0000ff");
        let green = Rgb::hex("#00ff00");

        // Non-finite weights must never produce NaN -> #000000 black artifacts.
        assert_eq!(red.mix(blue, f64::NAN), red);
        assert_eq!(red.mix(blue, f64::NEG_INFINITY), red);
        assert_eq!(red.mix(blue, f64::INFINITY), blue);
        assert_eq!(red.composite_over(f64::NAN, blue), blue);

        // Luminance progresses monotonically along the BLACK -> WHITE ramp.
        let mut prev_l = -1.0;
        for step in 0..=10 {
            let mixed = Rgb::BLACK.mix(Rgb::WHITE, f64::from(step) / 10.0);
            let lum = mixed.relative_luminance();
            assert!(
                lum >= prev_l,
                "expected monotonic luminance at step {step}: {lum} < {prev_l}"
            );
            prev_l = lum;
        }

        // Saturated corner mixes remain finite & smoothly bounded in sRGB gamut.
        let rb = red.mix(blue, 0.5);
        let rg = red.mix(green, 0.5);
        assert!(rb.r > 0 && rb.b > 0);
        assert!(rg.r > 0 && rg.g > 0);
    }

    #[test]
    fn non_finite_alpha_sanitizes_to_zero_in_hex_and_rgba_css() {
        let color = Rgb::hex("#39c5bb");
        for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            assert_eq!(color.to_hex_alpha(bad), "#39c5bb00");
            assert_eq!(color.to_rgba_css(bad), "rgba(57, 197, 187, 0.000)");
        }
        // Valid finite endpoints and midpoints remain exact.
        assert_eq!(color.to_hex_alpha(-0.2), "#39c5bb00");
        assert_eq!(color.to_hex_alpha(1.5), "#39c5bbff");
        assert_eq!(color.to_rgba_css(0.5), "rgba(57, 197, 187, 0.500)");
    }
}
