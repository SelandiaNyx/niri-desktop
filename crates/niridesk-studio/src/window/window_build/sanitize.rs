//! Whitespace-first Bidi and control-character sanitization for external strings rendered
//! inside Studio's window chrome (e.g. the headerbar `niri --version` badge).
//!
//! - **Owns**: Pure text normalization separating untrusted subprocess output from GTK labels.
//! - **Does NOT own**: Locale validation (`niridesk_design::validate_single_language_copy`) or
//!   badge phrasing (`nav_history::format_niri_version_badge`).
//! - **Safety invariant**: All whitespace (including `\r`, `\n`, `\t`, and non-ASCII spaces) is
//!   collapsed to single ASCII `' '` *before* `char::is_control()` runs, so line breaks and tabs
//!   never fuse adjacent tokens into a single spoofed identifier.

/// Returns `true` for Unicode Bidi override/isolate/mark and zero-width format characters that
/// can reorder or hide glyphs in a single-line header badge.
fn is_bidi_or_invisible_format(ch: char) -> bool {
    matches!(
        ch,
        '\u{061C}'
            | '\u{200B}'..='\u{200F}'
            | '\u{202A}'..='\u{202E}'
            | '\u{2060}'
            | '\u{2066}'..='\u{2069}'
            | '\u{FEFF}'
    )
}

/// Upper bound on normalized `niri --version` characters rendered in the headerbar badge.
const MAX_NIRI_VERSION_CHARS: usize = 64;

/// Normalize external version output for display in the headerbar badge:
/// 1. Collapse `\r`, `\n`, `\t`, and any Unicode whitespace into a single ASCII `' '` first.
/// 2. Drop remaining control characters and Bidi/zero-width format characters.
/// 3. Bound allocation inside the loop to `MAX_NIRI_VERSION_CHARS` (reserving `'…'` on truncation).
pub(in crate::window) fn sanitize_niri_version_input(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len().min(MAX_NIRI_VERSION_CHARS.saturating_mul(4)));
    let mut out_len = 0_usize;
    let mut pending_space = false;
    let mut truncated = false;

    for ch in raw.chars() {
        // Collapse whitespace (including \r, \n, \t, NBSP, etc.) BEFORE is_control() so
        // line breaks separate tokens cleanly instead of silently concatenating them.
        if ch.is_whitespace() {
            if !out.is_empty() {
                pending_space = true;
            }
            continue;
        }
        if ch.is_control() || is_bidi_or_invisible_format(ch) {
            continue;
        }
        let need = usize::from(pending_space) + 1;
        if out_len.saturating_add(need) > MAX_NIRI_VERSION_CHARS {
            truncated = true;
            break;
        }
        if pending_space {
            out.push(' ');
            out_len += 1;
            pending_space = false;
        }
        out.push(ch);
        out_len += 1;
    }

    if truncated {
        while out_len >= MAX_NIRI_VERSION_CHARS && out.pop().is_some() {
            out_len -= 1;
        }
        while out.ends_with(' ') {
            out.pop();
        }
        out.push('…');
    }
    out
}
