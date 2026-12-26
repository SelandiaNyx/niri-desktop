//! Canonical Unicode Bidi and invisible format character predicate for `niridesk-capture`.
//!
//! - **What this file owns**: [`is_bidi_or_invisible_format`], the single source of truth for
//!   the canonical 17-scalar Trojan Source / UI-spoofing blocklist used by QR previews, Pin-to-Screen
//!   titles/badges, toolbar inline annotations, OCR/status sanitizers, and Niri IPC diagnostics.
//! - **Does NOT own**: ANSI CSI stripping, whitespace collapsing, length capping, or I/O.
//! - **Safety boundaries**: Pure `const fn`, allocation-free, panic-free, zero external deps.

/// Return `true` for the canonical 17 invisible Unicode format/Bidi override or isolate
/// scalars (`U+061C`, `U+200B..=U+200F`, `U+202A..=U+202E`, `U+2060`, `U+2066..=U+2069`,
/// `U+FEFF`) that can spoof UI labels, toasts, window titles, or terminal output.
#[must_use]
pub const fn is_bidi_or_invisible_format(ch: char) -> bool {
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

/// All 17 canonical Bidi/invisible format scalars in ascending codepoint order for unit tests.
#[cfg(test)]
pub(crate) const BIDI_ALL_17: &str = "\u{061C}\u{200B}\u{200C}\u{200D}\u{200E}\u{200F}\u{202A}\u{202B}\u{202C}\u{202D}\u{202E}\u{2060}\u{2066}\u{2067}\u{2068}\u{2069}\u{FEFF}";

#[cfg(test)]
mod tests {
    use super::{BIDI_ALL_17, is_bidi_or_invisible_format};

    #[test]
    fn matches_exact_canonical_17_scalars() {
        let matched: Vec<char> = BIDI_ALL_17.chars().collect();
        assert_eq!(matched.len(), 17);
        for ch in matched {
            assert!(
                is_bidi_or_invisible_format(ch),
                "expected U+{:04X} to be flagged",
                ch as u32
            );
        }
    }

    #[test]
    fn allows_printable_ascii_cjk_and_standard_whitespace() {
        for ch in ['A', 'z', '0', ' ', '\t', '\n', '\r', '-', '/', '中', '文'] {
            assert!(
                !is_bidi_or_invisible_format(ch),
                "expected U+{:04X} to remain allowed",
                ch as u32
            );
        }
    }

    #[test]
    fn excludes_adjacent_non_format_scalars() {
        for ch in [
            '\u{061B}', '\u{061D}', '\u{200A}', '\u{2010}', '\u{2029}', '\u{202F}', '\u{205F}',
            '\u{2061}', '\u{2065}', '\u{206A}', '\u{FEFE}',
        ] {
            assert!(
                !is_bidi_or_invisible_format(ch),
                "adjacent scalar U+{:04X} must not be flagged",
                ch as u32
            );
        }
    }
}
