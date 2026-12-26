//! Shared canonical 17-character Unicode Bidi/ZWSP/BOM and control-character sanitization
//! helpers for untrusted Omni-Ray display strings.
//!
//! - **Owns**: [`is_bidi_format_char`], [`sanitize_single_line`], and [`sanitize_multiline`].
//! - **Does NOT own**: Filesystem/IPC persistence or GTK widget construction.
//! - **Safety invariant**: Strips all 17 canonical Unicode Bidi/format characters
//!   (`U+061C`, `U+200B..=U+200F`, `U+202A..=U+202E`, `U+2060`, `U+2066..=U+2069`, `U+FEFF`).
//!   Whitespace is collapsed *before* `char::is_control()` so `\t`/`\n`/`\r` separate tokens
//!   cleanly instead of gluing adjacent words together.

/// Re-export of the canonical 17 Unicode Bidi/ZWSP/BOM format predicate shared by sibling
/// `omniray/` modules.
pub(super) use niridesk_sys::text_sanitize::is_bidi_or_invisible_format as is_bidi_format_char;

/// Sanitize untrusted text for single-line labels and tooltips: strips the canonical 17 Bidi
/// format characters and ASCII/C1 controls while collapsing whitespace runs to single spaces.
pub(super) fn sanitize_single_line(raw: &str) -> String {
    niridesk_sys::text_sanitize::sanitize_single_line(raw, usize::MAX)
}

/// Sanitize untrusted text for multi-line preview labels: strips the canonical 17 Bidi format
/// characters and dangerous ASCII/C1 control characters (including `\r`) while preserving `\n`
/// and `\t`.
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
