//! Display sanitization and finite numeric guards for `"input-fcitx5"` Tier 2 sections.
//!
//! - **Owns**:
//!   - [`sanitize_tooltip_display`]: whitespace-first Bidi/control sanitizer for tooltip strings.
//!   - [`apply_readonly_tooltip`]: applies sanitized read-only tooltips consistently across controls.
//!   - `PAGE_SIZE_*` adjustment constants and [`clamp_page_size_value`] non-finite float guard.
//! - **Does NOT own**: Backend Fcitx5 config keys, filesystem paths, or CLI payloads (all raw
//!   config identifiers such as `~/.config/fcitx5/config` and `Control+space` remain untouched).
//! - **Safety**: Pure helpers, zero `unsafe`, zero panicking paths, bounded character outputs.

use gtk4::prelude::*;

/// Maximum displayed character count (including trailing `'…'`) for read-only tooltips.
pub(super) const RO_TIP_MAX_CHARS: usize = 160;

/// Valid candidate page size bounds and defaults matching `Fcitx5CoreConfig::page_size`.
pub(super) const PAGE_SIZE_MIN: f64 = 3.0;
pub(super) const PAGE_SIZE_MAX: f64 = 10.0;
pub(super) const PAGE_SIZE_DEFAULT: f64 = 7.0;
pub(super) const PAGE_SIZE_STEP: f64 = 1.0;

/// Returns `true` for Unicode Bidi overrides, isolates, marks, and invisible format characters
/// that can spoof visual order or inject hidden tokens inside GTK tooltips or labels.
const fn is_bidi_format_char(c: char) -> bool {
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

/// Sanitize tooltip text for safe single-line GTK display.
///
/// - Collapses `\r`, `\n`, `\t`, and non-control whitespace runs into a single ASCII space
///   **before** checking `char::is_control()`, so line breaks/tabs separate tokens instead of
///   gluing them together.
/// - Strips Unicode Bidi overrides/isolates/marks and remaining C0/C1 control characters.
/// - Truncates to `max_chars` Unicode scalar values ending with `'…'`, trimming any trailing
///   space immediately before `'…'`.
pub(super) fn sanitize_tooltip_display(raw: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }

    let mut cleaned = String::with_capacity(raw.len().min(max_chars.saturating_mul(4)));
    let mut out_len = 0_usize;
    let mut prev_space = true;
    let mut truncated = false;

    for c in raw.chars() {
        if matches!(c, '\r' | '\n' | '\t') || (!c.is_control() && c.is_whitespace()) {
            prev_space = true;
            continue;
        }
        if is_bidi_format_char(c) || c.is_control() {
            continue;
        }
        let need_space = prev_space && !cleaned.is_empty();
        let need = usize::from(need_space) + 1;
        if out_len.saturating_add(need) > max_chars {
            truncated = true;
            break;
        }
        if need_space {
            cleaned.push(' ');
            out_len += 1;
        }
        cleaned.push(c);
        out_len += 1;
        prev_space = false;
    }

    if !truncated {
        return cleaned;
    }

    while out_len >= max_chars && cleaned.pop().is_some() {
        out_len -= 1;
    }
    while cleaned.ends_with(' ') {
        cleaned.pop();
    }
    cleaned.push('…');
    cleaned
}

/// Defense-in-depth clamp for candidate page size rejecting `NaN` and infinities.
pub(super) fn clamp_page_size_value(raw: f64) -> f64 {
    if raw.is_finite() {
        raw.clamp(PAGE_SIZE_MIN, PAGE_SIZE_MAX)
    } else {
        PAGE_SIZE_DEFAULT
    }
}

/// Set a sanitized read-only preview tooltip when `ro` is active and text remains non-empty.
pub(super) fn apply_readonly_tooltip(widget: &impl IsA<gtk4::Widget>, ro: bool, ro_tip: &str) {
    if !ro {
        return;
    }
    let sanitized = sanitize_tooltip_display(ro_tip, RO_TIP_MAX_CHARS);
    if !sanitized.is_empty() {
        widget.set_tooltip_text(Some(&sanitized));
    }
}
