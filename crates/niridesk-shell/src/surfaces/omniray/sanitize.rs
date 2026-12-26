//! Shared canonical 17-character Unicode Bidi/ZWSP/BOM and control-character sanitization
//! helpers for untrusted Omni-Ray display strings.
//!
//! - **Owns**: [`is_bidi_format_char`], [`sanitize_single_line`], and [`sanitize_multiline`].
//! - **Does NOT own**: Filesystem/IPC persistence or GTK widget construction.
//! - **Safety invariant**: Strips all 17 canonical Unicode Bidi/format characters
//!   (`U+061C`, `U+200B..=U+200F`, `U+202A..=U+202E`, `U+2060`, `U+2066..=U+2069`, `U+FEFF`).
//!   Whitespace is collapsed *before* `char::is_control()` so `\t`/`\n`/`\r` separate tokens
//!   cleanly instead of gluing adjacent words together.

/// Return `true` for the canonical 17 Unicode Bidi/ZWSP/BOM format characters that can spoof
/// or corrupt rendered UI labels.
#[inline]
pub(super) const fn is_bidi_format_char(ch: char) -> bool {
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

/// Sanitize untrusted text for single-line labels and tooltips: strips the canonical 17 Bidi
/// format characters and ASCII/C1 controls while collapsing whitespace runs to single spaces.
pub(super) fn sanitize_single_line(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut pending_space = false;
    for ch in raw.chars() {
        if is_bidi_format_char(ch) {
            continue;
        }
        if ch.is_whitespace() {
            if !out.is_empty() {
                pending_space = true;
            }
            continue;
        }
        if ch.is_control() {
            continue;
        }
        if pending_space {
            out.push(' ');
            pending_space = false;
        }
        out.push(ch);
    }
    out
}

/// Sanitize untrusted text for multi-line preview labels: strips the canonical 17 Bidi format
/// characters and dangerous ASCII/C1 control characters while preserving `\n` and `\t`.
pub(super) fn sanitize_multiline(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        if is_bidi_format_char(ch) {
            continue;
        }
        if ch.is_control() && ch != '\n' && ch != '\t' {
            continue;
        }
        out.push(ch);
    }
    out
}
