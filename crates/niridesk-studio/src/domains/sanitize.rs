//! Canonical single-line text and error sanitizer shared across NiriDesk Studio domains.
//!
//! - **Owns**: The Studio re-export surface over `niridesk_sys::text_sanitize` for stripping the
//!   17 Unicode Bidi/invisible format characters, collapsing whitespace before control filtering,
//!   and scalar-bounded ellipsis truncation for untrusted GTK labels, tooltips, and toast messages.
//! - **Does NOT own**: Domain-specific GTK widgets, ANSI escape parsers, or CLI argument escaping
//!   (never pass sanitized UI strings back to shell commands or subprocess arguments).
//! - **Safety invariant**: Unicode whitespace (`\r`, `\n`, `\t`, spaces, `\u{000B}`, `\u{000C}`,
//!   `\u{0085}`, NBSP, etc.) is collapsed to a single ASCII `' '` *before* `char::is_control()` so
//!   line breaks separate tokens instead of fusing adjacent words into a spoofed identifier.

pub use niridesk_sys::text_sanitize::{
    is_bidi_or_invisible_format, sanitize_single_line, sanitize_single_line_optional,
};

/// Sanitize backend error details for safe bounded single-line display in UI toasts and labels.
pub fn sanitize_error_text(raw: &str, max_chars: usize) -> String {
    sanitize_single_line(raw, max_chars)
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALL_17_BIDI_CHARS: [char; 17] = [
        '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}',
        '\u{202B}', '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}',
        '\u{2068}', '\u{2069}', '\u{FEFF}',
    ];

    #[test]
    fn bidi_predicate_matches_exact_canonical_17_code_points() {
        for ch in ALL_17_BIDI_CHARS {
            assert!(is_bidi_or_invisible_format(ch), "missing {ch:?}");
        }
        for safe in ['a', ' ', '\n', '\t', '…', '中', '\u{061B}', '\u{200A}', '\u{2010}'] {
            assert!(!is_bidi_or_invisible_format(safe), "false positive {safe:?}");
        }
    }

    #[test]
    fn strips_all_17_bidi_and_collapses_whitespace_before_controls() {
        let mut hostile =
            String::from("  \u{202E}alpha\r\n\t\u{000B}\u{000C}\u{0085}\u{00A0}\u{3000}beta");
        for ch in ALL_17_BIDI_CHARS {
            hostile.push(ch);
        }
        hostile.push_str("\x00\x07\x1b\x7fgamma  ");
        assert_eq!(sanitize_single_line(&hostile, 64), "alpha betagamma");
        assert_eq!(sanitize_error_text("err\n\tline\x07\u{202E}!", 64), "err line!");
        assert_eq!(
            sanitize_single_line("a\nb\rc\td\u{000B}e\u{000C}f\u{0085}g", 64),
            "a b c d e f g"
        );
    }

    #[test]
    fn handles_empty_invisible_only_and_zero_cap() {
        assert_eq!(sanitize_single_line("", 16), "");
        assert_eq!(sanitize_single_line("abc", 0), "");
        assert_eq!(sanitize_single_line(" \r\n\t\x07\u{202E}\u{FEFF} ", 16), "");
        assert_eq!(sanitize_single_line_optional("", 16), None);
        assert_eq!(sanitize_single_line_optional("abc", 0), None);
        assert_eq!(sanitize_single_line_optional(" \u{200B}\x07\n ", 16), None);
        assert_eq!(sanitize_single_line_optional(" ok ", 16), Some("ok".to_string()));
    }

    #[test]
    fn truncates_scalar_safely_and_trims_space_before_ellipsis() {
        assert_eq!(sanitize_single_line("alpha beta", 7), "alpha…");
        assert_eq!(sanitize_single_line("alpha beta", 6), "alpha…");
        assert_eq!(sanitize_single_line("你好世界测试", 4), "你好世…");
        assert_eq!(sanitize_single_line("abc", 1), "…");
        assert_eq!(sanitize_single_line("a", 1), "a");
        assert_eq!(sanitize_single_line("alpha \x07", 5), "alpha");

        let long = "错误 ".repeat(40);
        let clean = sanitize_error_text(&long, 19);
        assert!(clean.ends_with('…'));
        assert!(!clean.ends_with(" …"));
        assert!(clean.chars().count() <= 19);
    }
}
