//! ANSI, Unicode Bidi, and Control-Character Sanitization for `app_store_and_netsec::repo_upgrade`.
//!
//! - **What this file owns**:
//!   - `is_bidi_or_format_char`: detects Unicode Bidi isolate/override marks and invisible
//!     zero-width format characters that bypass `char::is_control()`.
//!   - `strip_ansi_sequences`: removes ANSI CSI (`\x1b[...`) and OSC (`\x1b]...\x07`/`\x1b\\`)
//!     escape sequences before parsing or rendering.
//!   - `sanitize_single_line`: whitespace-first single-line sanitizer collapsing `\t`/`\n`/`\r`
//!     to single spaces BEFORE stripping remaining control characters so adjacent tokens never glue.
//!   - `sanitize_append_description`: bounded multi-line description accumulator preventing
//!     unbounded allocations from noisy or adversarial AUR helper output.
//!   - `format_output_tail`: line-preserving, Bidi-safe, UTF-8-boundary-clamped Polkit output tail.
//! - **Explicitly does NOT touch**: Subprocess execution, package validation, or Polkit policies.
//! - **Safety & fault-isolation boundaries**: Pure string functions with zero I/O, zero `unsafe`,
//!   and zero panics (all slicing guards UTF-8 char boundaries explicitly).

use crate::app_store_and_netsec::strip_ansi_escapes;

/// Maximum Unicode scalar characters retained in a package version field.
pub(super) const MAX_VERSION_CHARS: usize = 64;
/// Maximum Unicode scalar characters retained in a package description field.
pub(super) const MAX_DESCRIPTION_CHARS: usize = 512;
/// Maximum Unicode scalar characters retained in a single-line subprocess error message.
pub(super) const MAX_ERROR_CHARS: usize = 512;
/// Maximum Unicode scalar characters retained in a Snapper snapshot identifier.
pub(super) const MAX_SNAPSHOT_ID_CHARS: usize = 64;
/// Maximum trailing lines kept in `PackageOpOutcome::output_tail`.
pub(super) const MAX_OUTPUT_TAIL_LINES: usize = 32;
/// Maximum UTF-8 bytes kept in `PackageOpOutcome::output_tail`.
pub(super) const MAX_OUTPUT_TAIL_BYTES: usize = 4096;

/// Return `true` for Unicode Bidi control/isolate marks and invisible zero-width format chars
/// that are NOT classified as `char::is_control()`.
pub(super) fn is_bidi_or_format_char(c: char) -> bool {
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

/// Strip ANSI OSC (`\x1b]...\x07` or `\x1b]...\x1b\\`) and CSI (`\x1b[...[@-~]`) escape sequences.
///
/// Why OSC runs before CSI: hyperlink/title sequences (`\x1b]8;;url\x07`) can embed arbitrary
/// printable text and terminators; stripping them first ensures leftover payloads do not corrupt
/// header or indentation detection in `parse_pacman_ss_output`.
pub(super) fn strip_ansi_sequences(raw: &str) -> String {
    if !raw.contains('\x1b') {
        return raw.to_string();
    }
    let mut no_osc = String::with_capacity(raw.len());
    let mut chars = raw.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\x1b' && chars.peek() == Some(&']') {
            chars.next();
            while let Some(osc_ch) = chars.next() {
                if osc_ch == '\n' {
                    // Never let an unterminated OSC sequence swallow subsequent package lines.
                    no_osc.push('\n');
                    break;
                }
                if osc_ch == '\x07' {
                    break;
                }
                if osc_ch == '\x1b' && chars.peek() == Some(&'\\') {
                    chars.next();
                    break;
                }
            }
        } else {
            no_osc.push(ch);
        }
    }
    strip_ansi_escapes(&no_osc)
}

/// Strip ANSI escapes and Bidi/format chars, collapse whitespace BEFORE `is_control()` (so
/// `\t`, `\n`, `\r`, `\x0B`, `\x0C` turn into single spaces instead of gluing tokens), drop any
/// remaining control chars, trim edges, and cap length to `max_chars` Unicode scalar values.
pub(super) fn sanitize_single_line(raw: &str, max_chars: usize) -> String {
    if max_chars == 0 || raw.is_empty() {
        return String::new();
    }
    let no_ansi = strip_ansi_sequences(raw);
    let mut out = String::new();
    let mut prev_ws = true;
    let mut count = 0_usize;

    for ch in no_ansi.chars() {
        if is_bidi_or_format_char(ch) {
            continue;
        }
        // Check whitespace BEFORE `is_control()` because `\t`/`\n`/`\r`/`\x0B`/`\x0C` match both.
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

/// Append a sanitized description continuation chunk onto `dest` without exceeding `max_chars`.
pub(super) fn sanitize_append_description(dest: &mut String, raw_piece: &str, max_chars: usize) {
    let used = dest.chars().count();
    let sep = usize::from(!dest.is_empty());
    if used.saturating_add(sep) >= max_chars {
        return;
    }
    let budget = max_chars - used - sep;
    let cleaned = sanitize_single_line(raw_piece, budget);
    if cleaned.is_empty() {
        return;
    }
    if !dest.is_empty() {
        dest.push(' ');
    }
    dest.push_str(&cleaned);
}

/// Build a sanitized, bounded multiline tail from captured subprocess stdout/stderr buffers.
///
/// Preserves `\n` line boundaries while stripping ANSI CSI/OSC sequences, Bidi/format chars, and
/// non-newline control chars on every retained line, then clamps the tail to at most
/// [`MAX_OUTPUT_TAIL_LINES`] lines and [`MAX_OUTPUT_TAIL_BYTES`] bytes on a UTF-8 char boundary.
pub(super) fn format_output_tail(stdout: &[u8], stderr: &[u8]) -> String {
    let out_s = String::from_utf8_lossy(stdout);
    let err_s = String::from_utf8_lossy(stderr);

    let mut raw_lines: Vec<&str> = Vec::new();
    let out_trim = out_s.trim_end();
    if !out_trim.is_empty() {
        raw_lines.extend(out_trim.lines());
    }
    let err_trim = err_s.trim_end();
    if !err_trim.is_empty() {
        raw_lines.extend(err_trim.lines());
    }

    let start_idx = raw_lines.len().saturating_sub(MAX_OUTPUT_TAIL_LINES);
    let tail_joined = raw_lines[start_idx..]
        .iter()
        .map(|line| sanitize_single_line(line, MAX_OUTPUT_TAIL_BYTES))
        .collect::<Vec<_>>()
        .join("\n");

    if tail_joined.len() <= MAX_OUTPUT_TAIL_BYTES {
        return tail_joined;
    }

    // Clamp cleanly forward to a valid UTF-8 char boundary from the tail offset.
    let mut byte_start = tail_joined.len().saturating_sub(MAX_OUTPUT_TAIL_BYTES);
    while byte_start < tail_joined.len() && !tail_joined.is_char_boundary(byte_start) {
        byte_start += 1;
    }
    tail_joined[byte_start..].to_string()
}
