//! Finite Cairo/Pango geometry, scale, alpha, and phase guards for `capsule_chrome`.
//!
//! - **Owns**: Pure numeric sanitizers preventing `NaN`, `±Inf`, or non-positive sizes from
//!   reaching Cairo paths, arc angles, stroke widths, or Pango font descriptions.
//! - **Does NOT own**: Any drawing calls or theme/layout policy.
//! - **Safety invariant**: All valid finite inputs pass through unchanged so visual output
//!   matches the unguarded formulas bit-for-bit.

/// Returns `value` when finite, otherwise `fallback`.
#[inline]
pub(super) fn finite_or(value: f64, fallback: f64) -> f64 {
    if value.is_finite() { value } else { fallback }
}

/// Returns `true` when both coordinates are finite (`!NaN && !±Inf`).
#[inline]
pub(super) fn is_finite_point(x: f64, y: f64) -> bool {
    x.is_finite() && y.is_finite()
}

/// Returns `true` when all rectangle components are finite and dimensions are strictly positive.
#[inline]
pub(super) fn is_finite_rect(x: f64, y: f64, w: f64, h: f64) -> bool {
    x.is_finite() && y.is_finite() && w.is_finite() && h.is_finite() && w > 0.0 && h > 0.0
}

/// Returns `scale` when finite and strictly positive, otherwise falls back to `1.0`.
#[inline]
pub(super) fn finite_scale(scale: f64) -> f64 {
    if scale.is_finite() && scale > 0.0 {
        scale
    } else {
        1.0
    }
}

/// Normalizes an animation phase into `[0.0, 1.0)`, returning `0.0` for non-finite inputs.
#[inline]
pub(super) fn finite_phase(phase: f64) -> f64 {
    if phase.is_finite() {
        let p = phase.rem_euclid(1.0);
        if p >= 1.0 { 0.0 } else { p }
    } else {
        0.0
    }
}

/// Clamps an opacity value into `[0.0, 1.0]`, returning `0.0` for non-finite inputs.
#[inline]
pub(super) fn finite_alpha(alpha: f64) -> f64 {
    if alpha.is_finite() {
        alpha.clamp(0.0, 1.0)
    } else {
        0.0
    }
}

/// Clamps a Pango letter-spacing attribute value safely inside `i32` bounds.
#[inline]
pub(super) fn safe_letter_spacing(px: f64) -> i32 {
    let scaled = finite_or(px * f64::from(pango::SCALE), 0.0);
    scaled.clamp(f64::from(i32::MIN), f64::from(i32::MAX)) as i32
}

/// Ensures a Pango absolute font size in pixels is finite and at least `1.0`.
#[inline]
pub(super) fn safe_font_px(px: f64) -> Option<f64> {
    if px.is_finite() && px > 0.0 {
        Some(px.max(1.0))
    } else {
        None
    }
}

/// Computes a finite capsule elevation shadow layer opacity, mapping non-finite inputs to `0.0`.
#[inline]
pub(super) fn safe_shadow_alpha(shadow_alpha: f32, dark: bool) -> f64 {
    let raw = finite_or(f64::from(shadow_alpha), 0.0);
    if dark {
        (raw * 0.30).clamp(0.08, 0.16)
    } else {
        (raw * 0.14).clamp(0.03, 0.08)
    }
}

/// Computes a finite capsule accent spine width clamped to `[2.0 * s, 3.5 * s]` for positive
/// finite scales, preventing `min > max` panics or `NaN`/`±Inf` propagation on invalid scales.
#[inline]
pub(super) fn safe_spine_width(accent_spine_px: u16, s: f64) -> f64 {
    let s = finite_scale(s);
    let lo = 2.0 * s;
    let hi = 3.5 * s;
    if !lo.is_finite() || !hi.is_finite() || lo > hi {
        return 2.0;
    }
    let raw = f64::from(accent_spine_px) * s;
    if raw.is_finite() {
        raw.clamp(lo, hi)
    } else {
        hi
    }
}
