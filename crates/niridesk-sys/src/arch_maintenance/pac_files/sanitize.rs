//! Whitespace-first Unicode Bidi and control-character sanitization for `.pacnew`/`.pacsave`
//! display paths and unified diff text.
//!
//! - **What this file owns**: Stripping Bidi override/isolate marks, zero-width format chars, and
//!   unsafe C0/C1/DEL control chars from UI-facing strings (`relative_pac_path`,
//!   `relative_live_path`, `diff_text`) while collapsing whitespace BEFORE `is_control()`.
//! - **Explicitly does NOT touch**: Raw `PathBuf` values used for filesystem I/O or Polkit argv;
//!   those must remain unmodified so operations target the exact on-disk inode path.
//! - **Safety boundaries**: Checking `is_whitespace()` before `is_control()` guarantees `\t`,
//!   `\n`, `\r`, `\x0B`, and `\x0C` become spaces (or preserved line breaks/tabs in diffs) rather
//!   than silently vanishing and gluing adjacent tokens together.

/// Return `true` for Unicode Bidi control/isolate marks and invisible zero-width format chars.
pub(super) fn is_bidi_or_format_char(ch: char) -> bool {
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

/// Sanitize a single-line relative config path for UI labels and diff headers.
///
/// Strips Bidi/format chars, collapses all whitespace BEFORE checking `is_control()`, strips any
/// remaining control chars, trims trailing space, and caps the result at `max_chars`.
pub(in crate::arch_maintenance) fn sanitize_display_path(raw: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }
    let mut out = String::with_capacity(raw.len().min(max_chars.saturating_mul(4)));
    let mut prev_ws = true;
    let mut count = 0_usize;

    for ch in raw.chars() {
        if is_bidi_or_format_char(ch) {
            continue;
        }
        // Check whitespace BEFORE `is_control()` because `\t`, `\n`, `\r`, `\x0B`, `\x0C` match both.
        if ch.is_whitespace() {
            if !prev_ws && count < max_chars {
                out.push(' ');
                count += 1;
                prev_ws = true;
            }
            continue;
        }
        if ch.is_control() {
            continue;
        }
        if count >= max_chars {
            break;
        }
        out.push(ch);
        count += 1;
        prev_ws = false;
    }

    if out.ends_with(' ') {
        out.pop();
    }
    out
}

/// Sanitize multiline unified diff output for safe display.
///
/// Preserves `\n` line breaks and `\t` config indentation, strips Bidi/format marks, normalizes
/// other whitespace (including `\r`, `\x0B`, `\x0C`) to ASCII space BEFORE checking `is_control()`,
/// and drops remaining C0/C1/DEL control characters (e.g. ANSI ESC, NUL, BEL).
pub(super) fn sanitize_diff_text(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        if is_bidi_or_format_char(ch) {
            continue;
        }
        if ch == '\n' || ch == '\t' {
            out.push(ch);
            continue;
        }
        // Check whitespace BEFORE `is_control()` so `\r`, `\x0B`, `\x0C` turn into spaces
        // instead of vanishing and gluing adjacent tokens together.
        if ch.is_whitespace() {
            out.push(' ');
            continue;
        }
        if ch.is_control() {
            continue;
        }
        out.push(ch);
    }
    out
}
