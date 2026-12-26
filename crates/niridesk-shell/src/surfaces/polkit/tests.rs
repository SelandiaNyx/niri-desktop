//! Unit tests for Polkit prompt sanitization and single-language static copy purity.

use niridesk_design::validate_single_language_copy;
use niridesk_ipc::UiLocale;

use super::sanitize::{
    MAX_POLKIT_ACTION_ID_CHARS, MAX_POLKIT_ERROR_CHARS, MAX_POLKIT_MESSAGE_CHARS,
    MAX_POLKIT_USERNAME_CHARS, sanitize_polkit_text,
};
use super::{ALL_STATIC_COPY_PAIRS, tr_pair};

#[test]
fn sanitize_polkit_text_strips_bidi_controls_and_caps_length() {
    let spoofed = "  \u{202E}Admin\u{2066}\0\x07\x1B\u{0085}\u{200E}\u{200F}\u{061C}\r\n\tAction\u{2069}   \u{202A}Now\u{202C}  ";
    assert_eq!(sanitize_polkit_text(spoofed, 64), "Admin Action Now");

    // Control/Bidi-only payloads collapse to empty so callers fall back to localized defaults.
    assert_eq!(
        sanitize_polkit_text("\0\r\n\t\x1B\u{202E}\u{2067}\u{200F}\u{061C}   ", 64),
        ""
    );

    // Truncation reserves a slot for '…' and strictly obeys `max_chars`.
    let long_msg = "a".repeat(MAX_POLKIT_MESSAGE_CHARS + 40);
    let capped_msg = sanitize_polkit_text(&long_msg, MAX_POLKIT_MESSAGE_CHARS);
    assert_eq!(capped_msg.chars().count(), MAX_POLKIT_MESSAGE_CHARS);
    assert!(capped_msg.ends_with('…'));

    let long_action = "org.example.action.".repeat(20);
    let capped_action = sanitize_polkit_text(&long_action, MAX_POLKIT_ACTION_ID_CHARS);
    assert_eq!(capped_action.chars().count(), MAX_POLKIT_ACTION_ID_CHARS);
    assert!(capped_action.ends_with('…'));

    let long_user = "u".repeat(MAX_POLKIT_USERNAME_CHARS + 10);
    let capped_user = sanitize_polkit_text(&long_user, MAX_POLKIT_USERNAME_CHARS);
    assert_eq!(capped_user.chars().count(), MAX_POLKIT_USERNAME_CHARS);
    assert!(capped_user.ends_with('…'));

    let long_err = "e".repeat(MAX_POLKIT_ERROR_CHARS + 15);
    let capped_err = sanitize_polkit_text(&long_err, MAX_POLKIT_ERROR_CHARS);
    assert_eq!(capped_err.chars().count(), MAX_POLKIT_ERROR_CHARS);
    assert!(capped_err.ends_with('…'));

    // Edge cases: trailing space stripped before ellipsis and zero max length.
    assert_eq!(sanitize_polkit_text("hello world", 7), "hello…");
    assert_eq!(sanitize_polkit_text("hello", 0), "");
    assert_eq!(sanitize_polkit_text("hello", 1), "…");
}

#[test]
fn polkit_static_copy_passes_single_language_audit() {
    assert!(ALL_STATIC_COPY_PAIRS.len() >= 18);
    for locale in [UiLocale::ZhCn, UiLocale::EnUs] {
        for &pair in ALL_STATIC_COPY_PAIRS {
            let text = tr_pair(locale, pair);
            assert_eq!(
                validate_single_language_copy(locale, text),
                Ok(()),
                "Polkit static copy violation for {locale:?}: {text:?}"
            );
        }
    }
}

const CANONICAL_17_BIDI: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}',
    '\u{202B}', '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}',
    '\u{2068}', '\u{2069}', '\u{FEFF}',
];

#[test]
fn sanitize_polkit_text_strips_all_17_canonical_bidi_chars_and_preserves_neighbors() {
    for ch in CANONICAL_17_BIDI {
        let input = format!("left{ch}right");
        assert_eq!(
            sanitize_polkit_text(&input, 64),
            "leftright",
            "Bidi char U+{:04X} must be stripped",
            ch as u32
        );
    }

    let mut combined = String::from("safe");
    combined.extend(CANONICAL_17_BIDI);
    combined.push_str("text");
    assert_eq!(sanitize_polkit_text(&combined, 64), "safetext");

    // Non-Bidi neighbors and punctuation remain untouched.
    assert_eq!(
        sanitize_polkit_text("a\u{061B}\u{2010}中…b", 64),
        "a\u{061B}\u{2010}中…b"
    );
}

#[test]
fn sanitize_polkit_text_truncation_boundaries_zero_one_exact_and_over() {
    // max_chars == 0 always returns empty.
    for input in ["", "a", "你好", "   ", "\u{202E}\x07\u{0085}"] {
        assert_eq!(sanitize_polkit_text(input, 0), "");
    }

    // max_chars == 1: empty/noise stays empty, single visible scalar fits, multi-scalar becomes '…'.
    assert_eq!(sanitize_polkit_text("", 1), "");
    assert_eq!(sanitize_polkit_text("   ", 1), "");
    assert_eq!(sanitize_polkit_text("\u{202E}\x07\u{0085}", 1), "");
    assert_eq!(sanitize_polkit_text("a", 1), "a");
    assert_eq!(sanitize_polkit_text(" a ", 1), "a");
    assert_eq!(sanitize_polkit_text("\u{202E}a\u{2069}", 1), "a");
    assert_eq!(sanitize_polkit_text("ab", 1), "…");
    assert_eq!(sanitize_polkit_text("a b", 1), "…");
    assert_eq!(sanitize_polkit_text("中", 1), "中");
    assert_eq!(sanitize_polkit_text("中文", 1), "…");

    // Exact fit vs over-by-1 across ASCII, CJK, whitespace-control separators, and stripped chars.
    assert_eq!(sanitize_polkit_text("abcde", 5), "abcde");
    assert_eq!(sanitize_polkit_text("  abcde  ", 5), "abcde");
    assert_eq!(sanitize_polkit_text("abcdef", 5), "abcd…");
    assert_eq!(sanitize_polkit_text("你好世界", 4), "你好世界");
    assert_eq!(sanitize_polkit_text("你好世界", 3), "你好…");
    assert_eq!(sanitize_polkit_text("abc d", 4), "abc…");
    assert_eq!(sanitize_polkit_text("abc de", 5), "abc…");
    assert_eq!(sanitize_polkit_text("ab c", 3), "ab…");
    assert_eq!(sanitize_polkit_text("a\u{0085}b", 2), "a…");
    assert_eq!(sanitize_polkit_text("a\u{0085}b", 3), "a b");
    assert_eq!(sanitize_polkit_text("a\u{202E}b\x07c\u{0085}d", 5), "abc d");

    // Exact fit vs over-by-1 for all 4 production Polkit length constants.
    for (limit, fill) in [
        (MAX_POLKIT_MESSAGE_CHARS, 'm'),
        (MAX_POLKIT_ACTION_ID_CHARS, 'a'),
        (MAX_POLKIT_USERNAME_CHARS, 'u'),
        (MAX_POLKIT_ERROR_CHARS, 'e'),
    ] {
        let exact: String = std::iter::repeat_n(fill, limit).collect();
        assert_eq!(sanitize_polkit_text(&exact, limit), exact);

        let over: String = std::iter::repeat_n(fill, limit + 1).collect();
        let truncated = sanitize_polkit_text(&over, limit);
        assert_eq!(truncated.chars().count(), limit);
        assert!(truncated.ends_with('…'));
    }
}

#[test]
fn sanitize_polkit_text_control_chars_c0_del_c1_vt_ff_nel_and_whitespace_collapse() {
    // Polkit delegates to `niridesk_sys::text_sanitize::sanitize_single_line`, which checks
    // `is_whitespace()` before `is_control()`, so CR/LF/TAB/VT/FF/NEL collapse to spaces.
    assert_eq!(
        sanitize_polkit_text("a\rb\nc\td\x0Be\x0Cf\u{0085}g", 64),
        "a b c d e f g"
    );

    // Non-whitespace Unicode space separators collapse to a single ASCII space.
    assert_eq!(
        sanitize_polkit_text(
            "a\u{00A0}\u{1680}\u{2003}\u{200A}\u{2028}\u{2029}\u{202F}\u{205F}\u{3000}b",
            64
        ),
        "a b"
    );

    // Non-whitespace C0 controls, DEL, and non-NEL C1 controls are stripped without inserting spaces.
    assert_eq!(
        sanitize_polkit_text(
            "a\x00b\x01c\x07d\x08e\x0Ef\x1Bg\x1Fh\x7Fi\u{0080}j\u{0081}k\u{0084}l\u{0086}m\u{0090}n\u{009B}o\u{009C}p\u{009D}q\u{009F}r",
            64
        ),
        "abcdefghijklmnopqr"
    );

    // Whitespace, control, and Bidi-only payloads collapse to empty string.
    let mut only_noise = String::from(
        "  \r\n\t\x0B\x0C\u{0085}\u{00A0}\u{2003}\u{2028}\u{2029}\u{3000}\x00\x07\x1B\x7F\u{0080}\u{009B}\u{009F}",
    );
    only_noise.extend(CANONICAL_17_BIDI);
    assert_eq!(sanitize_polkit_text(&only_noise, 64), "");
}
