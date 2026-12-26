//! Finite-float geometry, scale, alpha, radius, stroke, phase, and Pango guards for
//! `niridesk-greeter::renderer::capsule_icons`.
//!
//! - **Owns**: Numeric sanitization before handing coordinates, widths, radii, scales, alphas,
//!   stroke widths, arc phases, and Pango layout sizes/widths to Cairo/Pango.
//! - **Does NOT own**: Drawing primitives, text sanitization (`chrome_widgets/guards.rs`), or
//!   localized copy (`types_copy.rs`).
//! - **Why this matters**: In Rust, `f64::NAN.clamp(lo, hi)` returns `NaN`, and `phase * TAU` can
//!   overflow to `inf` for extreme finite values. Feeding `NaN` or `±inf` into Cairo (`arc`,
//!   `move_to`, `set_line_width`, `set_source_rgba`) poisons the `Context` status permanently, and
//!   converting overflowing floats to Pango `i32` widths produces garbage or saturated layouts.

use niridesk_design::tokens::is_bidi_format_char;

use super::super::types_copy::HitRect;

/// Upper bound on font pixel sizes passed into Pango to prevent extreme allocation/overflow.
pub(super) const MAX_FONT_PX: f64 = 512.0;

#[inline]
pub(super) fn finite_or(value: f64, fallback: f64) -> f64 {
    if value.is_finite() { value } else { fallback }
}

/// Sanitize a HiDPI scale factor, defaulting non-finite or non-positive inputs to `1.0`.
#[inline]
pub(super) fn safe_scale(raw: f64) -> f64 {
    if raw.is_finite() && raw > 0.0 {
        raw.clamp(0.25, 8.0)
    } else {
        1.0
    }
}

/// Sanitize a theme font scale factor, defaulting non-finite or non-positive inputs to `1.0`.
#[inline]
pub(super) fn safe_font_scale(raw: f64) -> f64 {
    if raw.is_finite() && raw > 0.0 {
        raw.clamp(0.85, 1.35)
    } else {
        1.0
    }
}

/// Sanitize a Cairo opacity into `[0.0, 1.0]` (`NaN`/`±inf` degrade to `0.0`).
#[inline]
pub(super) fn safe_alpha(raw: f64) -> f64 {
    if raw.is_finite() {
        raw.clamp(0.0, 1.0)
    } else {
        0.0
    }
}

/// Sanitize a non-negative corner radius into `[0.0, max_r]` (`NaN`/`±inf` degrade to `0.0`).
#[inline]
pub(super) fn safe_radius(raw: f64, max_r: f64) -> f64 {
    let cap = if max_r.is_finite() && max_r > 0.0 {
        max_r
    } else {
        0.0
    };
    if raw.is_finite() {
        raw.clamp(0.0, cap)
    } else {
        0.0
    }
}

/// Sanitize a Cairo stroke line width to a finite value `>= min_w`.
#[inline]
pub(super) fn safe_stroke_width(raw: f64, min_w: f64) -> f64 {
    let floor = if min_w.is_finite() && min_w > 0.0 {
        min_w
    } else {
        1.0
    };
    if raw.is_finite() {
        raw.max(floor)
    } else {
        floor
    }
}

/// Normalize an animation phase into `[0.0, 1.0)` so `phase * TAU` can never overflow or yield `NaN`.
#[inline]
pub(super) fn safe_phase(raw: f64) -> f64 {
    if raw.is_finite() {
        raw.rem_euclid(1.0)
    } else {
        0.0
    }
}

/// Sanitize a strictly positive font pixel size into `[1.0, MAX_FONT_PX]`.
#[inline]
pub(super) fn safe_font_px(raw: f64, fallback: f64) -> f64 {
    let base = if raw.is_finite() && raw > 0.0 {
        raw
    } else if fallback.is_finite() {
        fallback
    } else {
        1.0
    };
    base.clamp(1.0, MAX_FONT_PX)
}

/// Compute a finite capsule accent spine width clamped to `[2.0 * s, 3.5 * s]` for sanitized
/// positive scales, preventing `min > max` panics or `NaN`/`±inf` propagation on direct calls.
#[inline]
pub(super) fn safe_spine_width(accent_spine_px: u16, s: f64) -> f64 {
    let s = safe_scale(s);
    let lo = 2.0 * s;
    let hi = 3.5 * s;
    let raw = f64::from(accent_spine_px) * s;
    if raw.is_finite() {
        raw.clamp(lo, hi)
    } else {
        hi
    }
}

/// Convert a positive pixel width into a Pango layout width `i32` (`>= 1`) without overflow.
#[inline]
pub(super) fn safe_pango_width_i32(width_px: f64) -> i32 {
    let scaled = width_px * f64::from(pango::SCALE);
    if !scaled.is_finite() || scaled <= 0.0 {
        return 1;
    }
    let limit = f64::from(i32::MAX / 2);
    scaled.round().clamp(1.0, limit) as i32
}

/// Validate that a `HitRect` has all-finite coordinates and strictly positive dimensions.
#[inline]
pub(super) fn safe_hit_rect(rect: HitRect) -> Option<HitRect> {
    if rect.x.is_finite()
        && rect.y.is_finite()
        && rect.w.is_finite()
        && rect.h.is_finite()
        && rect.w > 0.0
        && rect.h > 0.0
    {
        Some(rect)
    } else {
        None
    }
}

/// Sanitize a single-line untrusted PAM visible prompt with whitespace-first invisible format/Bidi
/// and control filtering and strict `<= max_chars` length (reserving one slot for `'…'` on truncation).
pub(super) fn sanitize_prompt_display(raw: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }
    let mut out = String::with_capacity(raw.len().min(max_chars.saturating_mul(4)));
    let mut count = 0_usize;
    let mut prev_ws = true;
    let mut truncated = false;
    for ch in raw.chars() {
        if matches!(ch, '\r' | '\n' | '\t') || (!ch.is_control() && ch.is_whitespace()) {
            prev_ws = true;
            continue;
        }
        if is_bidi_format_char(ch) || ch.is_control() {
            continue;
        }
        if prev_ws && !out.is_empty() {
            if count >= max_chars {
                truncated = true;
                break;
            }
            out.push(' ');
            count += 1;
        }
        if count >= max_chars {
            truncated = true;
            break;
        }
        out.push(ch);
        count += 1;
        prev_ws = false;
    }
    while out.ends_with(' ') {
        out.pop();
        count = count.saturating_sub(1);
    }
    if truncated {
        while count >= max_chars && out.pop().is_some() {
            count -= 1;
        }
        while out.ends_with(' ') {
            out.pop();
        }
        out.push('…');
    }
    out
}

/// Sanitize single-line visible user input while preserving normal internal `' '` spaces,
/// normalizing `\r`/`\n`/`\t` and non-`' '` whitespace to `' '` BEFORE `is_control()`,
/// stripping invisible format/Bidi and control chars, and capping at `max_chars` without ellipsis mutation.
pub(super) fn sanitize_visible_input(raw: &str, max_chars: usize) -> String {
    let mut out = String::with_capacity(raw.len().min(max_chars.saturating_mul(4)));
    let mut count = 0_usize;
    for ch in raw.chars() {
        if count >= max_chars {
            break;
        }
        if ch == ' ' || matches!(ch, '\r' | '\n' | '\t') || (!ch.is_control() && ch.is_whitespace())
        {
            out.push(' ');
            count += 1;
            continue;
        }
        if is_bidi_format_char(ch) || ch.is_control() {
            continue;
        }
        out.push(ch);
        count += 1;
    }
    out
}

/// Validate finite center coordinates, scale, and opacity for vector icon helpers.
/// Returns `None` when the icon should be skipped to avoid poisoning Cairo.
#[inline]
pub(super) fn safe_icon_params(cx: f64, cy: f64, s: f64, alpha: f64) -> Option<(f64, f64)> {
    if !cx.is_finite() || !cy.is_finite() {
        return None;
    }
    let clamped_alpha = safe_alpha(alpha);
    if clamped_alpha <= 0.0 {
        return None;
    }
    Some((safe_scale(s), clamped_alpha))
}
