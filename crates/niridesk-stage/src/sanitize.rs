//! Shared canonical Unicode Bidi / invisible format predicate for `niridesk-stage`.
//!
//! # Responsibilities
//! - Provides the single crate-wide [`is_bidi_or_invisible_format`] predicate matching the
//!   canonical 17 Unicode Bidi, zero-width, word-joiner, and BOM format code points.
//!
//! # Non-Responsibilities
//! - Zero external dependencies, zero heap allocations, zero GTK/GDK/Cairo/Pango/MPV/`tokio`/
//!   `niridesk-sys` coupling, zero `unsafe`.
//! - Callers retain their own domain-specific whitespace-folding, trimming, and length-capping
//!   wrappers around this predicate.

/// Return `true` for the canonical 17 Unicode invisible/format, BOM, and Bidi control characters
/// that can spoof visual text order (Trojan Source / RLO-style injection).
#[inline]
pub(crate) const fn is_bidi_or_invisible_format(ch: char) -> bool {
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

#[cfg(test)]
mod tests {
    use super::is_bidi_or_invisible_format;

    const CANONICAL_17: [char; 17] = [
        '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}',
        '\u{202B}', '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}',
        '\u{2068}', '\u{2069}', '\u{FEFF}',
    ];

    #[test]
    fn matches_all_canonical_17_code_points() {
        for ch in CANONICAL_17 {
            assert!(
                is_bidi_or_invisible_format(ch),
                "expected U+{:04X} to be flagged",
                ch as u32
            );
        }
    }

    #[test]
    fn rejects_adjacent_and_ordinary_characters() {
        for ch in [
            '\u{061B}', '\u{061D}', '\u{200A}', '\u{2010}', '\u{2029}', '\u{202F}', '\u{205F}',
            '\u{2061}', '\u{2065}', '\u{206A}', '\u{FEFE}', '\u{FF00}', 'A', '0', ' ', '\n', '\t',
            '中', '…', '🔥',
        ] {
            assert!(
                !is_bidi_or_invisible_format(ch),
                "expected U+{:04X} NOT to be flagged",
                ch as u32
            );
        }
    }

    #[test]
    fn predicate_matches_exact_canonical_17_across_all_unicode_scalars() {
        let mut matched: Vec<char> = (0_u32..=char::MAX as u32)
            .filter_map(char::from_u32)
            .filter(|&ch| is_bidi_or_invisible_format(ch))
            .collect();
        let mut expected = CANONICAL_17.to_vec();
        matched.sort_unstable();
        expected.sort_unstable();
        assert_eq!(matched, expected);
    }

    #[test]
    fn control_chars_are_disjoint_from_bidi_predicate_and_covered_together() {
        for code in (0x0000_u32..=0x001F).chain([0x007F]).chain(0x0080..=0x009F) {
            let ch = char::from_u32(code).expect("valid control scalar");
            assert!(ch.is_control(), "expected U+{code:04X} to be control");
            assert!(
                !is_bidi_or_invisible_format(ch),
                "expected control U+{code:04X} to stay disjoint from Bidi predicate"
            );
        }
    }

    #[test]
    fn empty_whitespace_and_bidi_only_inputs_collapse_to_empty() {
        let bidi_only: String = CANONICAL_17.into_iter().collect();
        let bidi_and_ws = format!(" \t\r\n\u{0085}\u{00A0}\u{2003}\u{3000}{bidi_only} ");
        for input in ["", "   ", "\t\r\n\u{0085}\u{00A0}\u{2003}\u{3000}"] {
            assert!(
                !input.chars().any(is_bidi_or_invisible_format),
                "whitespace-only input should not trigger Bidi predicate"
            );
            let cleaned: String = input
                .chars()
                .filter(|&ch| !ch.is_control() && !is_bidi_or_invisible_format(ch))
                .collect();
            assert!(cleaned.trim().is_empty());
        }
        let cleaned_mixed: String = bidi_and_ws
            .chars()
            .filter(|&ch| !ch.is_control() && !is_bidi_or_invisible_format(ch))
            .collect();
        assert!(cleaned_mixed.trim().is_empty());
    }

    #[test]
    fn preserves_safe_ascii_cjk_and_emoji_strings_verbatim() {
        for safe in [
            "Hello, World! 0123-_=+[]{}",
            "初音未来・十周年中文标题",
            "日本語タイトル / 한국어 제목",
            "café — résumé … 100%",
            "🎵🔥",
        ] {
            let cleaned: String = safe
                .chars()
                .filter(|&ch| !ch.is_control() && !is_bidi_or_invisible_format(ch))
                .collect();
            assert_eq!(cleaned, safe);
        }
    }

    #[test]
    fn utf8_multibyte_lengths_and_char_boundary_truncation_with_bidi_chars() {
        assert_eq!('\u{061C}'.len_utf8(), 2);
        for ch in &CANONICAL_17[1..] {
            assert_eq!(ch.len_utf8(), 3, "expected U+{:04X} to be 3 UTF-8 bytes", *ch as u32);
        }

        // Mixed ASCII (1B), U+061C / é (2B), CJK / U+202E / … (3B), emoji (4B).
        let mixed = "A\u{061C}é\u{202E}中\u{2066}文\u{FEFF}🎵\u{0000}B";
        let scrubbed: String = mixed
            .chars()
            .filter(|&ch| !ch.is_control() && !is_bidi_or_invisible_format(ch))
            .collect();
        assert_eq!(scrubbed, "Aé中文🎵B");
        assert_eq!(scrubbed.len(), 1 + 2 + 3 + 3 + 4 + 1);

        // Walking back to `is_char_boundary` at every byte limit yields exact valid prefixes.
        let mut expected_prefixes = vec![""];
        for (idx, ch) in scrubbed.char_indices() {
            expected_prefixes.push(&scrubbed[..idx + ch.len_utf8()]);
        }
        for limit in 0..=scrubbed.len() {
            let mut end = limit;
            while end > 0 && !scrubbed.is_char_boundary(end) {
                end -= 1;
            }
            let prefix = &scrubbed[..end];
            assert!(prefix.len() <= limit);
            assert!(expected_prefixes.contains(&prefix));
        }
    }
}
