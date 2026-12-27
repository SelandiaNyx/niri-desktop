//! Canonical Bidi/control text sanitizer and bounded unsigned-integer token checks for
//! `niridesk-rgb` CLI parsing and human-readable output formatting.
//!
//! - **What this file owns**: [`sanitize_cli_text`] (delegating Bidi filtering to
//!   [`crate::sanitize::is_bidi_or_invisible_format`]), [`is_bounded_ascii_uint`], and shared CLI length limits.
//! - **Does NOT own**: Argument dispatch (`parse`), device probing (`probe`), or formatting
//!   layouts (`execute::format`).
//! - **Safety boundaries**: Pure, allocation-bounded helpers with zero I/O or panics.

/// Maximum character count echoed for invalid CLI tokens inside error messages.
pub(super) const MAX_CLI_ERR_ECHO_CHARS: usize = 64;
/// Maximum character count retained for displayed device/note/hex/error strings (fits 90B hex).
pub(super) const MAX_DISPLAY_TEXT_CHARS: usize = 512;
/// Maximum byte length accepted for unsigned ASCII integer CLI arguments (`u8`/`u16`).
pub(super) const MAX_UINT_TOKEN_BYTES: usize = 10;

/// Strip ANSI CSI/OSC escapes, canonical 17-char Unicode Bidi/format scalars, and control characters
/// from single-line CLI display/error strings, collapsing whitespace runs and capping length to
/// `max_chars`.
pub(super) fn sanitize_cli_text(raw: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }
    let mut out = String::with_capacity(raw.len().min(max_chars));
    let mut chars = raw.chars().peekable();
    let mut pending_space = false;
    let mut count = 0_usize;

    while let Some(ch) = chars.next() {
        if ch == '\x1b' {
            match chars.peek() {
                Some(&'[') => {
                    let _ = chars.next();
                    for seq_ch in chars.by_ref() {
                        if ('@'..='~').contains(&seq_ch) {
                            break;
                        }
                    }
                }
                Some(&']') => {
                    let _ = chars.next();
                    while let Some(seq_ch) = chars.next() {
                        if seq_ch == '\x07' || seq_ch == '\u{009C}' {
                            break;
                        }
                        if seq_ch == '\x1b' && chars.peek() == Some(&'\\') {
                            let _ = chars.next();
                            break;
                        }
                    }
                }
                _ => {}
            }
            continue;
        }
        if crate::sanitize::is_bidi_or_invisible_format(ch) {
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
            if count.saturating_add(1) >= max_chars {
                break;
            }
            out.push(' ');
            count += 1;
            pending_space = false;
        }
        if count >= max_chars {
            break;
        }
        out.push(ch);
        count += 1;
    }
    out
}

/// Return `true` when `raw` is a non-empty, length-bounded string of plain ASCII digits
/// (rejects leading `+`/`-` signs and pathologically long tokens before `from_str`).
pub(super) fn is_bounded_ascii_uint(raw: &str) -> bool {
    !raw.is_empty() && raw.len() <= MAX_UINT_TOKEN_BYTES && raw.bytes().all(|b| b.is_ascii_digit())
}
