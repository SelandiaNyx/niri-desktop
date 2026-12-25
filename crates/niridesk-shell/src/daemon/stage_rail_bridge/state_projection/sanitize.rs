//! Text sanitization and finite-float clamping guards for Stage rail metadata projection.
//!
//! - Collapses Unicode/ASCII whitespace **before** stripping control characters so `\n`/`\r`/`\t`
//!   become word separators instead of gluing adjacent tokens together.
//! - Strips Unicode Bidi override/isolate and zero-width format characters before display.
//! - Truncates display labels gracefully with `'…'`, trimming trailing space before the ellipsis.
//! - Guards float-to-integer and theme-override projections against `NaN`/`±inf` and out-of-range values.

use niridesk_design::{MAX_OPACITY_OVERRIDE, MIN_OPACITY_OVERRIDE};

/// Return `true` for Unicode Bidi override/isolate and zero-width invisible characters that can
/// spoof or corrupt single-line rail labels.
#[inline]
pub(super) fn is_bidi_or_zero_width(ch: char) -> bool {
    matches!(
        ch,
        '\u{00AD}' // soft hyphen
            | '\u{061C}' // Arabic letter mark
            | '\u{200B}'..='\u{200F}' // ZWSP, ZWNJ, ZWJ, LRM, RLM
            | '\u{202A}'..='\u{202E}' // LRE, RLE, PDF, LRO, RLO
            | '\u{2060}'..='\u{2064}' // word joiner & invisible math operators
            | '\u{2066}'..='\u{2069}' // LRI, RLI, FSI, PDI
            | '\u{FEFF}' // BOM / ZWNBSP
    )
}

/// Sanitize a single-line display label using `O(max_chars)` memory:
/// collapses whitespace before stripping control/Bidi chars, trims ends, and appends `'…'`
/// (with trailing space trimmed before `'…'`) when truncated.
pub(super) fn sanitize_projected_text(raw: &str, max_chars: usize) -> String {
    if max_chars == 0 || raw.is_empty() {
        return String::new();
    }

    let mut out = String::with_capacity(raw.len().min(max_chars.saturating_mul(4)));
    let mut char_count = 0usize;
    let mut pending_space = false;
    let mut has_more = false;

    for ch in raw.chars() {
        // Check whitespace BEFORE `is_control()` because `\n`, `\r`, `\t`, and `\x0C`
        // report true for both predicates; collapsing first preserves word boundaries.
        if ch.is_whitespace() {
            if char_count > 0 {
                pending_space = true;
            }
            continue;
        }
        if ch.is_control() || is_bidi_or_zero_width(ch) {
            continue;
        }

        if pending_space {
            if char_count >= max_chars {
                has_more = true;
                break;
            }
            out.push(' ');
            char_count += 1;
            pending_space = false;
        }

        if char_count >= max_chars {
            has_more = true;
            break;
        }
        out.push(ch);
        char_count += 1;
    }

    if !has_more {
        return out;
    }

    if max_chars == 1 {
        return "…".to_string();
    }
    // Leave one slot for `'…'`, then drop any trailing space so we never emit `"foo …"`.
    out.pop();
    while out.ends_with(' ') {
        out.pop();
    }
    out.push('…');
    out
}

/// Sanitize an identifier (`app_id`, `item_id`, `capsule.id`) by stripping control and
/// Bidi/zero-width characters and capping length without altering internal spaces or adding `'…'`.
pub(super) fn sanitize_projected_id(raw: &str, max_chars: usize) -> String {
    if max_chars == 0 || raw.is_empty() {
        return String::new();
    }
    raw.chars()
        .filter(|&ch| !ch.is_control() && !is_bidi_or_zero_width(ch))
        .take(max_chars)
        .collect()
}

/// Clamp a percentage float into `0..=100`, mapping `NaN` and `±inf` safely to `0`.
#[inline]
pub(super) fn clamp_percent_u8(v: f32) -> u8 {
    if !v.is_finite() {
        return 0;
    }
    v.clamp(0.0, 100.0).round() as u8
}

/// Clamp an optional opacity override into `MIN_OPACITY_OVERRIDE..=MAX_OPACITY_OVERRIDE`,
/// dropping non-finite (`NaN`/`±inf`) values to `None`.
#[inline]
pub(super) fn clamp_optional_opacity(v: Option<f32>) -> Option<f32> {
    v.filter(|op| op.is_finite())
        .map(|op| op.clamp(MIN_OPACITY_OVERRIDE, MAX_OPACITY_OVERRIDE))
}
