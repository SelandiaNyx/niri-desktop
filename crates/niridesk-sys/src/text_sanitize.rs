//! Canonical Unicode Bidi, control, and whitespace text sanitizer shared across NiriDesk crates.
//!
//! - **Owns**: The canonical 17-code-point Bidi/invisible-format predicate plus bounded
//!   space-preserving, single-line, optional single-line, and multiline sanitizers for untrusted
//!   device names, IPC payloads, command diagnostics, and UI display strings.
//! - **Does NOT own**: ANSI/OSC escape parsers, shell quoting, or GTK widgets (never pass
//!   sanitized display text back into shell commands or subprocess arguments).
//! - **Safety invariants**: `sanitize_single_line` checks `is_whitespace()` *before* `is_control()`
//!   so `\r`, `\n`, `\t`, VT, FF, and NEL separate tokens instead of fusing words; capacities use
//!   saturating math and output is bounded by scalar count.

/// Returns `true` for the canonical 17 Unicode Bidi override/isolate/mark and invisible format
/// characters (`U+061C`, `U+200B..=200F`, `U+202A..=202E`, `U+2060`, `U+2066..=2069`, `U+FEFF`).
pub const fn is_bidi_or_invisible_format(ch: char) -> bool {
    matches!(
        ch,
        '\u{061C}' | '\u{200B}'..='\u{200F}' | '\u{202A}'..='\u{202E}'
            | '\u{2060}' | '\u{2066}'..='\u{2069}' | '\u{FEFF}'
    )
}

/// Drops control characters and the canonical 17 Bidi/invisible format characters without
/// collapsing or trimming spaces, bounded to at most `max_chars` Unicode scalar values.
pub fn strip_bidi_and_controls(raw: &str, max_chars: usize) -> String {
    if max_chars == 0 || raw.is_empty() { return String::new(); }
    let mut out = String::with_capacity(raw.len().min(max_chars.saturating_mul(4)));
    let mut count = 0_usize;
    for ch in raw.chars() {
        if ch.is_control() || is_bidi_or_invisible_format(ch) { continue; }
        if count >= max_chars { break; }
        out.push(ch);
        count += 1;
    }
    out
}

/// Sanitizes untrusted single-line text by collapsing whitespace before `char::is_control()`,
/// stripping controls and the 17 Bidi chars, and bounding to `max_chars` scalars with `'…'`.
pub fn sanitize_single_line(raw: &str, max_chars: usize) -> String {
    if max_chars == 0 { return String::new(); }
    let mut out = String::with_capacity(raw.len().min(max_chars.saturating_mul(4)));
    let (mut out_len, mut pending_space, mut truncated) = (0_usize, false, false);
    for ch in raw.chars() {
        // Check whitespace BEFORE is_control() so CR/LF/TAB/VT/FF/NEL act as word separators.
        if ch.is_whitespace() {
            if !out.is_empty() { pending_space = true; }
            continue;
        }
        if ch.is_control() || is_bidi_or_invisible_format(ch) { continue; }
        let need = usize::from(pending_space) + 1;
        if out_len.saturating_add(need) > max_chars {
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
        while out_len >= max_chars && out.pop().is_some() { out_len -= 1; }
        while out.ends_with(' ') { out.pop(); }
        out.push('…');
    }
    out
}

/// Sanitizes untrusted single-line text, returning `None` when no visible characters remain.
pub fn sanitize_single_line_optional(raw: &str, max_chars: usize) -> Option<String> {
    let clean = sanitize_single_line(raw, max_chars);
    if clean.is_empty() { None } else { Some(clean) }
}

/// Sanitizes multiline text: preserves `\n`/`\t`, normalizes `\r\n`/`\r` to `\n`, drops other
/// controls and the canonical 17 Bidi/invisible format chars, bounded to `max_chars` scalars.
pub fn sanitize_multiline(raw: &str, max_chars: usize) -> String {
    if max_chars == 0 || raw.is_empty() { return String::new(); }
    let mut out = String::with_capacity(raw.len().min(max_chars.saturating_mul(4)));
    let (mut count, mut prev_cr) = (0_usize, false);
    for ch in raw.chars() {
        if count >= max_chars { break; }
        if ch == '\r' {
            out.push('\n');
            count += 1;
            prev_cr = true;
        } else if ch == '\n' {
            if !prev_cr { out.push('\n'); count += 1; }
            prev_cr = false;
        } else {
            prev_cr = false;
            if ch != '\t' && (ch.is_control() || is_bidi_or_invisible_format(ch)) { continue; }
            out.push(ch);
            count += 1;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALL_17_BIDI: [char; 17] = [
        '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}',
        '\u{202B}', '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}',
        '\u{2068}', '\u{2069}', '\u{FEFF}',
    ];

    #[test]
    fn bidi_predicate_matches_canonical_17() {
        for ch in ALL_17_BIDI {
            assert!(is_bidi_or_invisible_format(ch), "missing {ch:?}");
        }
        for safe in ['a', ' ', '\n', '\t', '…', '中', '\u{061B}', '\u{200A}', '\u{2010}'] {
            assert!(!is_bidi_or_invisible_format(safe), "false positive {safe:?}");
        }
    }

    #[test]
    fn strip_preserves_spaces_and_bounds_scalars() {
        let mut raw = String::from("  a  b");
        raw.extend(ALL_17_BIDI);
        raw.push_str("\x00\x07\x1b\x7f\r\n\t  c  ");
        assert_eq!(strip_bidi_and_controls(&raw, 64), "  a  b  c  ");
        assert_eq!(strip_bidi_and_controls("你好世界", 2), "你好");
        assert_eq!(strip_bidi_and_controls("", 8), "");
        assert_eq!(strip_bidi_and_controls("abc", 0), "");
    }

    #[test]
    fn single_line_collapses_whitespace_and_truncates() {
        let mut hostile = String::from("  \u{202E}alpha\r\n\t\u{000B}\u{000C}\u{0085}\u{00A0}beta");
        hostile.extend(ALL_17_BIDI);
        hostile.push_str("\x00\x07\x1b\x7fgamma  ");
        assert_eq!(sanitize_single_line(&hostile, 64), "alpha betagamma");
        assert_eq!(sanitize_single_line("a\nb\rc\td\u{000B}e\u{000C}f\u{0085}g", 64), "a b c d e f g");
        assert_eq!(sanitize_single_line("alpha beta", 7), "alpha…");
        assert_eq!(sanitize_single_line("alpha beta", 6), "alpha…");
        assert_eq!(sanitize_single_line("你好世界测试", 4), "你好世…");
        assert_eq!(sanitize_single_line("abc", 1), "…");
        assert_eq!(sanitize_single_line("a", 1), "a");
        assert_eq!(sanitize_single_line("alpha \x07", 5), "alpha");
        assert_eq!(sanitize_single_line("", 8), "");
        assert_eq!(sanitize_single_line("abc", 0), "");
        assert_eq!(sanitize_single_line_optional(" \u{200B}\x07\n ", 8), None);
        assert_eq!(sanitize_single_line_optional("abc", 0), None);
        assert_eq!(sanitize_single_line_optional(" ok ", 8), Some("ok".to_string()));
    }

    #[test]
    fn multiline_normalizes_crlf_and_bounds_scalars() {
        let mut raw = String::from("l1\r\n\tl2\rl3\r\r\nl4");
        raw.extend(ALL_17_BIDI);
        raw.push_str("\x00\x07\x0B\x0C\x1b\x7f\u{0085}!");
        assert_eq!(sanitize_multiline(&raw, 64), "l1\n\tl2\nl3\n\nl4!");
        assert_eq!(sanitize_multiline("a\r\x00\nb", 16), "a\n\nb");
        assert_eq!(sanitize_multiline("你好\r\n世界", 4), "你好\n世");
        assert_eq!(sanitize_multiline("a\r\nb", 2), "a\n");
        assert_eq!(sanitize_multiline("", 8), "");
        assert_eq!(sanitize_multiline("a\nb", 0), "");
    }
}
