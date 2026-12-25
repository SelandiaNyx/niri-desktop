//! Unit tests for `fcitx5_studio::snapshot_sync` display sanitization and formatters.

use niridesk_design::validate_single_language_copy;
use niridesk_ipc::UiLocale;

use super::sanitize::{
    format_hero_group_summary, format_im_update_error, format_session_env_summary,
    sanitize_fcitx5_display_text,
};

#[test]
fn sanitize_fcitx5_display_text_collapses_whitespace_strips_bidi_and_trims_ellipsis() {
    let dirty = "  pinyin\u{202E}\u{0007}\r\n\t  cloud\u{2066}\u{200F}\u{061C}\u{001B}  mode  ";
    let clean = sanitize_fcitx5_display_text(dirty, 96);
    assert_eq!(clean, "pinyin cloud mode");
    assert!(!clean.chars().any(char::is_control));

    // Whitespace (\r, \n, \t) must collapse to single spaces BEFORE control filtering.
    assert_eq!(
        sanitize_fcitx5_display_text("line1\nline2\tcol\rend", 96),
        "line1 line2 col end"
    );

    // Trailing space before ellipsis must be trimmed so output never ends with " …".
    assert_eq!(sanitize_fcitx5_display_text("hello world", 7), "hello…");
    assert_eq!(sanitize_fcitx5_display_text("hello world", 6), "hello…");
    assert_eq!(sanitize_fcitx5_display_text("hello", 5), "hello");
    assert_eq!(sanitize_fcitx5_display_text("hello", 1), "…");
    assert_eq!(sanitize_fcitx5_display_text("hello", 0), "");
}

#[test]
fn hero_env_and_error_formatters_sanitize_values_and_preserve_clean_defaults() {
    assert_eq!(
        format_hero_group_summary(
            Some("\u{202E}\n\t"),
            Some(" us\u{0007}\tdvorak "),
            Some("rime\u{2066}\u{001B}"),
        ),
        "Default (us dvorak) · rime"
    );
    assert_eq!(
        format_hero_group_summary(None, None, None),
        "Default (us) · -"
    );

    assert_eq!(
        format_session_env_summary(None, None, None),
        "Wayland text-input-v3"
    );
    assert_eq!(
        format_session_env_summary(Some("@im=fcitx\u{202E}\n"), None, Some("fcitx\twayland")),
        "XMODIFIERS=@im=fcitx · QT_IM_MODULE=fcitx wayland"
    );

    for loc in UiLocale::ALL {
        let prefix = format_im_update_error("", loc);
        assert_eq!(validate_single_language_copy(loc, &prefix), Ok(()));
        let msg = format_im_update_error("bad\u{202E}\nprofile\u{0007}", loc);
        assert!(!msg.contains('\n'));
        assert!(!msg.contains('\u{202E}'));
        assert!(!msg.contains('\u{0007}'));
        assert!(msg.ends_with("bad profile"));
    }
}
