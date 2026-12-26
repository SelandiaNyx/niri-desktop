//! Perceptual OKLab / OKLCH conversions, constant-hue gamut mapping, mixing, and compositing.
//!
//! ## What This Module Owns
//! - `Rgb::{mix, to_oklab, from_oklab, to_oklch, from_oklch, delta_e_oklab}`.
//! - Alpha compositing over opaque backdrops in OKLab (`composite_over`) and sRGB Porter-Duff
//!   (`composite_over_srgb`), plus the inverse `oklab_to_linear_srgb` matrix.
//!
//! ## What This Module Does NOT Own
//! - Hex parsing/formatting, sRGB transfer curves, or WCAG contrast solvers (`rgb.rs`).
//! - Premultiplied CSS `color-mix()` flattening (`crate::css_flatten`).
//!
//! ## Invariants
//! - `mix` guards `NaN` weights by returning `self` and clamps infinities to endpoints (`0.0`/`1.0`).
//! - `from_oklch` binary-searches chroma at constant hue before rounding so out-of-gamut colors
//!   never suffer per-channel clipping hue shifts.
//! - `composite_over_srgb` treats `NaN` alpha as `0.0` and clamps finite alpha to `0.0..=1.0`.

use super::Rgb;
use super::rgb::{channel_to_linear, linear_to_channel};

impl Rgb {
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
        if !ok_l.is_finite() || !ok_a.is_finite() || !ok_b.is_finite() {
            return Self::BLACK;
        }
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
        if l.is_nan() {
            return Self::BLACK;
        }
        let l_clamped = l.clamp(0.0, 1.0);
        if l_clamped <= 1e-6 {
            return Self::BLACK;
        }
        if l_clamped >= 1.0 - 1e-6 {
            return Self::WHITE;
        }
        let safe_h = if h_deg.is_finite() { h_deg } else { 0.0 };
        let h_rad = safe_h.rem_euclid(360.0).to_radians();
        let (sin_h, cos_h) = h_rad.sin_cos();
        let target_c = if c.is_finite() { c.max(0.0) } else { 0.0 };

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
