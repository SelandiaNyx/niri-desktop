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
