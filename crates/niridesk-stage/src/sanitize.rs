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
}
