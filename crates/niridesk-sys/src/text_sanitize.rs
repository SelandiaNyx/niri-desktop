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
// `niridesk-sys` does not depend on `niridesk-design` (foundation crate stays theme-free),
// so it keeps this single canonical 17-code-point definition locally instead of delegating.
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
        for safe in [
            'a', ' ', '\n', '\r', '\t', '…', '中', '🦀', '\x00', '\x7F', '\u{0085}',
            '\u{061B}', '\u{061D}', '\u{200A}', '\u{2010}', '\u{2029}', '\u{202F}',
            '\u{205F}', '\u{2061}', '\u{2065}', '\u{206A}', '\u{FEFE}', '\u{FFFD}',
        ] {
            assert!(!is_bidi_or_invisible_format(safe), "false positive {safe:?}");
        }
    }

    #[test]
    fn bidi_all_17_stripped_by_all_sanitizers() {
        for ch in ALL_17_BIDI {
            let wrapped = format!("x{ch}y");
            assert_eq!(strip_bidi_and_controls(&wrapped, 8), "xy", "strip {ch:?}");
            assert_eq!(sanitize_single_line(&wrapped, 8), "xy", "single {ch:?}");
            assert_eq!(sanitize_single_line_optional(&wrapped, 8), Some("xy".to_string()), "opt {ch:?}");
            assert_eq!(sanitize_multiline(&wrapped, 8), "xy", "multi {ch:?}");
            let only = ch.to_string();
            assert_eq!(strip_bidi_and_controls(&only, 8), "", "strip only {ch:?}");
            assert_eq!(sanitize_single_line(&only, 8), "", "single only {ch:?}");
            assert_eq!(sanitize_single_line_optional(&only, 8), None, "opt only {ch:?}");
            assert_eq!(sanitize_multiline(&only, 8), "", "multi only {ch:?}");
        }
    }

    #[test]
    fn c0_and_c1_controls_exhaustively_handled() {
        let controls = ('\u{0000}'..='\u{001F}')
            .chain(std::iter::once('\u{007F}'))
            .chain('\u{0080}'..='\u{009F}');
        let mut count = 0_usize;
        for ch in controls {
            count += 1;
            let wrapped = format!("a{ch}b");
            assert_eq!(strip_bidi_and_controls(&wrapped, 8), "ab", "strip {ch:?}");
            let expected_single = if matches!(
                ch,
                '\t' | '\n' | '\u{000B}' | '\u{000C}' | '\r' | '\u{0085}'
            ) {
                "a b"
            } else {
                "ab"
            };
            assert_eq!(sanitize_single_line(&wrapped, 8), expected_single, "single {ch:?}");
            let expected_multi = match ch {
                '\t' => "a\tb",
                '\n' | '\r' => "a\nb",
                _ => "ab",
            };
            assert_eq!(sanitize_multiline(&wrapped, 8), expected_multi, "multi {ch:?}");
        }
        assert_eq!(count, 65);
    }

    #[test]
    fn strip_preserves_spaces_and_bounds_scalars() {
        let mut raw = String::from("  a  b");
        raw.extend(ALL_17_BIDI);
        raw.push_str("\x00\x07\x1b\x7f\r\n\t  c  ");
        assert_eq!(strip_bidi_and_controls(&raw, 64), "  a  b  c  ");
        assert_eq!(strip_bidi_and_controls("a\u{00A0}b\u{2003}c\u{3000}d", 16), "a\u{00A0}b\u{2003}c\u{3000}d");
        assert_eq!(strip_bidi_and_controls("你好世界", 2), "你好");
        assert_eq!(strip_bidi_and_controls("你好世界", 4), "你好世界");
        assert_eq!(strip_bidi_and_controls("🦀é你", 2), "🦀é");
        assert_eq!(strip_bidi_and_controls("🦀é你", 3), "🦀é你");
        assert_eq!(strip_bidi_and_controls("\x00\u{200B}🦀", 1), "🦀");
        assert_eq!(strip_bidi_and_controls("ab", 1), "a");
        assert_eq!(strip_bidi_and_controls("", 8), "");
        assert_eq!(strip_bidi_and_controls("abc", 0), "");
    }

    #[test]
    fn single_line_whitespace_first_and_collapse() {
        let mut hostile = String::from("  \u{202E}alpha\r\n\t\u{000B}\u{000C}\u{0085}\u{00A0}beta");
        hostile.extend(ALL_17_BIDI);
        hostile.push_str("\x00\x07\x1b\x7fgamma  ");
        assert_eq!(sanitize_single_line(&hostile, 64), "alpha betagamma");
        assert_eq!(sanitize_single_line("a\nb\rc\td\u{000B}e\u{000C}f\u{0085}g", 64), "a b c d e f g");
        assert_eq!(sanitize_single_line("\u{2003}\u{2028}a\u{2029}\u{3000}b\u{00A0}\t\r\nc\u{200B} \x07 d", 64), "a b c d");
        assert_eq!(sanitize_single_line("a\x07\u{202E}b", 64), "ab");
    }

    #[test]
    fn single_line_truncation_and_boundaries() {
        assert_eq!(sanitize_single_line("alpha beta", 11), "alpha beta");
        assert_eq!(sanitize_single_line("alpha beta", 10), "alpha beta");
        assert_eq!(sanitize_single_line("alpha beta", 9), "alpha be…");
        assert_eq!(sanitize_single_line("alpha beta", 7), "alpha…");
        assert_eq!(sanitize_single_line("alpha beta", 6), "alpha…");
        assert_eq!(sanitize_single_line("a b", 2), "a…");
        assert_eq!(sanitize_single_line("ab c", 2), "a…");
        assert_eq!(sanitize_single_line("a b c", 3), "a…");
        assert_eq!(sanitize_single_line("你好世界测试", 4), "你好世…");
        assert_eq!(sanitize_single_line("你好世界", 4), "你好世界");
        assert_eq!(sanitize_single_line("🦀é你", 3), "🦀é你");
        assert_eq!(sanitize_single_line("🦀é你a", 3), "🦀é…");
        assert_eq!(sanitize_single_line("🦀", 1), "🦀");
        assert_eq!(sanitize_single_line("🦀a", 1), "…");
        assert_eq!(sanitize_single_line("abc", 1), "…");
        assert_eq!(sanitize_single_line("a", 1), "a");
        assert_eq!(sanitize_single_line("a ", 1), "a");
        assert_eq!(sanitize_single_line("a\u{200B}", 1), "a");
        assert_eq!(sanitize_single_line("a\u{200B}b", 1), "…");
        assert_eq!(sanitize_single_line("alpha \x07", 5), "alpha");
        assert_eq!(sanitize_single_line("alpha\u{200B}", 5), "alpha");
        assert_eq!(sanitize_single_line("", 8), "");
        assert_eq!(sanitize_single_line("abc", 0), "");
    }

    #[test]
    fn single_line_optional_edge_cases() {
        assert_eq!(sanitize_single_line_optional("", 8), None);
        assert_eq!(sanitize_single_line_optional("   \t\r\n\u{0085}\u{00A0}\u{3000}  ", 8), None);
        assert_eq!(sanitize_single_line_optional(" \u{200B}\x07\n ", 8), None);
        assert_eq!(sanitize_single_line_optional("\u{202E}\u{2066}\u{FEFF}", 8), None);
        assert_eq!(sanitize_single_line_optional("\x00\x1b\x7f\u{009F}", 8), None);
        assert_eq!(sanitize_single_line_optional("abc", 0), None);
        assert_eq!(sanitize_single_line_optional(" ok ", 8), Some("ok".to_string()));
        assert_eq!(sanitize_single_line_optional("a\r\nb\tc", 5), Some("a b c".to_string()));
        assert_eq!(sanitize_single_line_optional("a", 1), Some("a".to_string()));
        assert_eq!(sanitize_single_line_optional("ab", 1), Some("…".to_string()));
        assert_eq!(sanitize_single_line_optional("🦀é", 2), Some("🦀é".to_string()));
    }

    #[test]
    fn multiline_normalizes_crlf_and_bounds_scalars() {
        let mut raw = String::from("l1\r\n\tl2\rl3\r\r\nl4");
        raw.extend(ALL_17_BIDI);
        raw.push_str("\x00\x07\x0B\x0C\x1b\x7f\u{0085}!");
        assert_eq!(sanitize_multiline(&raw, 64), "l1\n\tl2\nl3\n\nl4!");
        assert_eq!(sanitize_multiline("\r\n", 8), "\n");
        assert_eq!(sanitize_multiline("\r", 8), "\n");
        assert_eq!(sanitize_multiline("\r\r", 8), "\n\n");
        assert_eq!(sanitize_multiline("\n\r", 8), "\n\n");
        assert_eq!(sanitize_multiline("\n\r\n", 8), "\n\n");
        assert_eq!(sanitize_multiline("a\r", 8), "a\n");
        assert_eq!(sanitize_multiline("a\r\x00\nb", 16), "a\n\nb");
        assert_eq!(sanitize_multiline("a\r\u{200B}\nb", 16), "a\n\nb");
        assert_eq!(sanitize_multiline("a\r\nb", 3), "a\nb");
        assert_eq!(sanitize_multiline("a\r\nb", 2), "a\n");
        assert_eq!(sanitize_multiline("\r\nb", 1), "\n");
        assert_eq!(sanitize_multiline("\x00\u{200B}🦀", 1), "🦀");
        assert_eq!(sanitize_multiline("你好\r\n世界", 4), "你好\n世");
        assert_eq!(sanitize_multiline("é\r\n你🦀", 4), "é\n你🦀");
        assert_eq!(sanitize_multiline("é\r\n你🦀", 3), "é\n你");
        assert_eq!(sanitize_multiline("", 8), "");
        assert_eq!(sanitize_multiline("a\nb", 0), "");
    }
}
