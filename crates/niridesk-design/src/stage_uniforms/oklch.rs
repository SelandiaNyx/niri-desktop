//! Finite-safe OKLCH geodesic color interpolation and scalar helpers for `stage_uniforms`.
//!
//! - **What this file owns**: `sanitize_f32`, `clamp_unit`, `clamp_unit_f64`, `rgba_from_rgb`,
//!   `lerp_f32`, `lerp_vec4`, sRGB ↔ OKLCH conversions in `f64`, constant-hue sRGB gamut
//!   bisection, and `lerp_rgba_oklch`.
//! - **Does NOT own**: Uniform block layout (`ubo`) or policy enums (`policies`).
//! - **Safety invariant**: All clamps fail closed to `0.0` on `NaN`/`±Inf` so corrupted inputs
//!   can never propagate non-finite values through shader uniforms.

use crate::contrast::Rgb;

pub(super) fn sanitize_f32(v: f32) -> f32 {
    if v.is_finite() { v } else { 0.0 }
}

pub(super) fn clamp_unit(v: f32) -> f32 {
    if v.is_finite() {
        v.clamp(0.0, 1.0)
    } else {
        0.0
    }
}

pub(super) fn clamp_unit_f64(v: f64) -> f64 {
    if v.is_finite() {
        v.clamp(0.0, 1.0)
    } else {
        0.0
    }
}

pub(super) fn rgba_from_rgb(rgb: Rgb, alpha: f32) -> [f32; 4] {
    [
        f32::from(rgb.r) / 255.0,
        f32::from(rgb.g) / 255.0,
        f32::from(rgb.b) / 255.0,
        clamp_unit(alpha),
    ]
}

pub(super) fn lerp_f32(a: f32, b: f32, w: f32) -> f32 {
    let sa = sanitize_f32(a);
    let sb = sanitize_f32(b);
    let sw = clamp_unit(w);
    let out = sa + (sb - sa) * sw;
    sanitize_f32(out)
}

pub(super) fn lerp_vec4(a: [f32; 4], b: [f32; 4], w: f32) -> [f32; 4] {
    [
        lerp_f32(a[0], b[0], w),
        lerp_f32(a[1], b[1], w),
        lerp_f32(a[2], b[2], w),
        lerp_f32(a[3], b[3], w),
    ]
}

fn srgb_to_linear_f64(c: f64) -> f64 {
    let x = clamp_unit_f64(c);
    if x <= 0.04045 {
        x / 12.92
    } else {
        ((x + 0.055) / 1.055).powf(2.4)
    }
}

fn linear_to_srgb_f64(c: f64) -> f64 {
    let x = clamp_unit_f64(c);
    if x <= 0.0031308 {
        12.92 * x
    } else {
        1.055 * x.powf(1.0 / 2.4) - 0.055
    }
}

fn srgb_f64_to_oklch(r: f64, g: f64, b: f64) -> (f64, f64, f64) {
    let lr = srgb_to_linear_f64(r);
    let lg = srgb_to_linear_f64(g);
    let lb = srgb_to_linear_f64(b);

    let l = (0.4122214708 * lr + 0.5363325363 * lg + 0.0514459929 * lb)
        .max(0.0)
        .cbrt();
    let m = (0.2119034982 * lr + 0.6806995451 * lg + 0.1073969566 * lb)
        .max(0.0)
        .cbrt();
    let s = (0.0883024619 * lr + 0.2817188376 * lg + 0.6299787005 * lb)
        .max(0.0)
        .cbrt();

    let ok_l = 0.2104542553 * l + 0.7936177850 * m - 0.0040720468 * s;
    let ok_a = 1.9779984951 * l - 2.4285922050 * m + 0.4505937099 * s;
    let ok_b = 0.0259040371 * l + 0.7827717662 * m - 0.8086757660 * s;

    let c = ok_a.hypot(ok_b);
    let h = if c < 1e-6 {
        0.0
    } else {
        ok_b.atan2(ok_a).to_degrees().rem_euclid(360.0)
    };
    (ok_l, c, h)
}

fn oklab_to_linear_srgb_f64(ok_l: f64, ok_a: f64, ok_b: f64) -> (f64, f64, f64) {
    let l_ = ok_l + 0.3963377774 * ok_a + 0.2158037573 * ok_b;
    let m_ = ok_l - 0.1055613458 * ok_a - 0.0638541728 * ok_b;
    let s_ = ok_l - 0.0894841775 * ok_a - 1.2914855480 * ok_b;

    let l = l_ * l_ * l_;
    let m = m_ * m_ * m_;
    let s = s_ * s_ * s_;

    (
        4.0767416621 * l - 3.3077115913 * m + 0.2309699292 * s,
        -1.2684380046 * l + 2.6097574011 * m - 0.3413193965 * s,
        -0.0041960863 * l - 0.7034186147 * m + 1.7076147010 * s,
    )
}

fn oklch_to_srgb_f64(l: f64, c: f64, h_deg: f64) -> (f64, f64, f64) {
    let l_clamped = clamp_unit_f64(l);
    if l_clamped <= 1e-6 {
        return (0.0, 0.0, 0.0);
    }
    if l_clamped >= 1.0 - 1e-6 {
        return (1.0, 1.0, 1.0);
    }
    let safe_h = if h_deg.is_finite() { h_deg } else { 0.0 };
    let (sin_h, cos_h) = safe_h.rem_euclid(360.0).to_radians().sin_cos();
    let target_c = if c.is_finite() { c.max(0.0) } else { 0.0 };

    let in_gamut = |chroma: f64| -> bool {
        let (r, g, b) = oklab_to_linear_srgb_f64(l_clamped, chroma * cos_h, chroma * sin_h);
        (-1e-5..=1.0 + 1e-5).contains(&r)
            && (-1e-5..=1.0 + 1e-5).contains(&g)
            && (-1e-5..=1.0 + 1e-5).contains(&b)
    };

    // Constant-hue chroma bisection keeps saturated transitions inside sRGB without clipping.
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

    let (lr, lg, lb) = oklab_to_linear_srgb_f64(l_clamped, safe_c * cos_h, safe_c * sin_h);
    (
        linear_to_srgb_f64(lr),
        linear_to_srgb_f64(lg),
        linear_to_srgb_f64(lb),
    )
}

pub(super) fn lerp_rgba_oklch(from: [f32; 4], to: [f32; 4], w: f64) -> [f32; 4] {
    let sw = clamp_unit_f64(w);
    let (l1, c1, h1) = srgb_f64_to_oklch(
        f64::from(from[0]),
        f64::from(from[1]),
        f64::from(from[2]),
    );
    let (l2, c2, h2) = srgb_f64_to_oklch(
        f64::from(to[0]),
        f64::from(to[1]),
        f64::from(to[2]),
    );

    let l = l1 + (l2 - l1) * sw;
    let c = c1 + (c2 - c1) * sw;
    // Inherit the chromatic endpoint's hue when crossing achromatic gray/white/black so transitions
    // never sweep spuriously through hue 0 degrees.
    let h = if c1 < 1e-5 {
        h2
    } else if c2 < 1e-5 {
        h1
    } else {
        let mut delta = (h2 - h1).rem_euclid(360.0);
        if delta > 180.0 {
            delta -= 360.0;
        }
        (h1 + delta * sw).rem_euclid(360.0)
    };

    let (r, g, b) = oklch_to_srgb_f64(l, c, h);
    let a1 = clamp_unit_f64(f64::from(from[3]));
    let a2 = clamp_unit_f64(f64::from(to[3]));
    let a = a1 + (a2 - a1) * sw;
    [
        clamp_unit_f64(r) as f32,
        clamp_unit_f64(g) as f32,
        clamp_unit_f64(b) as f32,
        clamp_unit_f64(a) as f32,
    ]
}
