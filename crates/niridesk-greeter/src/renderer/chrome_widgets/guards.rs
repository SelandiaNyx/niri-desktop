//! Finite-float geometry/scale guards and Unicode Bidi/control text sanitization for
//! `niridesk-greeter::renderer::chrome_widgets`.
//!
//! - **Owns**: Numeric sanitization before passing coordinates, widths, radii, scales, alphas,
//!   and Pango scaled integers to Cairo/Pango, plus display-text sanitization for external
//!   user/session/layout/PAM strings.
//! - **Does NOT own**: Drawing primitives or localized copy.
//! - **Why this matters**: In Rust, `f64::NAN.clamp(lo, hi)` returns `NaN`, and feeding `NaN` or
//!   `±inf` into Cairo/Pango poisons the graphics context or produces wildly overflowing `i32`
//!   widths. Likewise, invisible Unicode format/Bidi controls (`U+061C`, `U+200B..=U+200F`,
//!   `U+202A..=U+202E`, `U+2060`, `U+2066..=U+2069`, `U+FEFF`) or control bytes in user/session
//!   or PAM strings can spoof displayed text or inject line breaks inside single-line pills.

use super::super::types_copy::HitRect;

/// Maximum characters rendered inside the keyboard layout micro-pill.
pub(super) const MAX_LAYOUT_TAG_CHARS: usize = 16;
/// Maximum characters rendered inside a user or session selector pill before ellipsis.
pub(super) const MAX_SELECTOR_LABEL_CHARS: usize = 128;
/// Maximum characters rendered inside a miniature keycap (`F2`, `F3`, `Tab`).
pub(super) const MAX_KEYCAP_CHARS: usize = 8;
/// Upper bound on font pixel sizes passed into Pango to prevent extreme allocation/overflow.
pub(super) const MAX_FONT_PX: f64 = 512.0;

#[inline]
pub(super) fn finite_or(value: f64, fallback: f64) -> f64 {
    if value.is_finite() { value } else { fallback }
}

/// Sanitize a HiDPI/optical scale factor, defaulting non-finite or non-positive inputs to `1.0`.
#[inline]
pub(super) fn safe_scale(raw: f64) -> f64 {
    if raw.is_finite() && raw > 0.0 {
        raw.clamp(0.25, 8.0)
    } else {
        1.0
    }
}

/// Sanitize a strictly positive dimension or font size.
#[inline]
pub(super) fn safe_positive(raw: f64, fallback: f64) -> f64 {
    if raw.is_finite() && raw > 0.0 {
        raw
    } else {
        fallback
    }
}

/// Sanitize a Cairo opacity into `[0.0, 1.0]` (handles `NaN` and `±inf`, unlike bare `.clamp`).
#[inline]
pub(super) fn safe_alpha(raw: f64) -> f64 {
    if raw.is_finite() {
        raw.clamp(0.0, 1.0)
    } else {
        0.0
    }
}

/// Sanitize a corner radius into `[0.0, box_h * 0.5]`.
#[inline]
pub(super) fn safe_radius(raw: f64, box_h: f64) -> f64 {
    let cap = if box_h.is_finite() && box_h > 0.0 {
        box_h * 0.5
    } else {
        0.0
    };
    if raw.is_finite() {
        raw.clamp(0.0, cap)
    } else {
        0.0
    }
}

/// Convert a pixel value into a signed Pango scaled `i32` (for letter spacing) without overflow.
#[inline]
pub(super) fn safe_pango_i32(value_px: f64) -> i32 {
    let scaled = value_px * f64::from(pango::SCALE);
    if !scaled.is_finite() {
        return 0;
    }
    let limit = f64::from(i32::MAX / 2);
    scaled.round().clamp(-limit, limit) as i32
}

/// Convert a positive pixel width into a Pango layout width `i32` (`>= 1`).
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

/// Returns `true` for invisible Unicode format/Bidi controls (`U+061C`, `U+200B..=U+200F`,
/// `U+202A..=U+202E`, `U+2060`, `U+2066..=U+2069`, `U+FEFF`) capable of visual spoofing.
#[inline]
pub(super) const fn is_bidi_format_char(c: char) -> bool {
    matches!(
        c,
        '\u{061C}'
            | '\u{200B}'..='\u{200F}'
            | '\u{202A}'..='\u{202E}'
            | '\u{2060}'
            | '\u{2066}'..='\u{2069}'
            | '\u{FEFF}'
    )
}

/// Sanitize untrusted single-line display text (user/session/layout strings):
/// 1. Drop invisible Unicode format/Bidi override/isolate/mark codepoints.
/// 2. Collapse whitespace runs (`is_whitespace()`, including `\t`/`\n`/`\r`) into a single `' '`
///    **before** checking `is_control()`, so line breaks/tabs separate tokens while non-whitespace
///    controls (`\0`, `\x07`, `\x1b`, `\x7f`, C1) are removed without adding spurious spaces.
/// 3. Trim leading/trailing spaces and truncate to `max_chars` with `'…'` (trimming any trailing
///    space immediately before `'…'`).
pub(in crate::renderer) fn sanitize_display_text(raw: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }

    let mut out = String::with_capacity(raw.len());
    let mut prev_space = true;
    for c in raw.chars() {
        if is_bidi_format_char(c) {
            continue;
        }
        if c.is_whitespace() {
            if !prev_space {
                out.push(' ');
                prev_space = true;
            }
            continue;
        }
        if c.is_control() {
            continue;
        }
        out.push(c);
        prev_space = false;
    }
    while out.ends_with(' ') {
        out.pop();
    }

    if out.chars().count() <= max_chars {
        return out;
    }
    if max_chars == 1 {
        return "…".to_string();
    }
    let mut truncated: String = out.chars().take(max_chars - 1).collect();
    while truncated.ends_with(' ') {
        truncated.pop();
    }
    truncated.push('…');
    truncated
}

/// Strip invisible Unicode format/Bidi and non-space control characters while preserving
/// intentional multi-space visual separators in static localized UI strings (e.g., `"   ·   "`
/// or `"⇪  "`).
pub(super) fn sanitize_preserving_spacing(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for c in raw.chars() {
        if is_bidi_format_char(c) {
            continue;
        }
        if c != ' ' && c.is_whitespace() {
            out.push(' ');
            continue;
        }
        if c.is_control() {
            continue;
        }
        out.push(c);
    }
    out
}
