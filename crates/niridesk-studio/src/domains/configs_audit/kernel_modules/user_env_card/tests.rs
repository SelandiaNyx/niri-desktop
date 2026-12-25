//! Unit tests for `configs_audit::kernel_modules::user_env_card`.

use niridesk_design::validate_single_language_copy;
use niridesk_ipc::UiLocale;

use super::format_and_sanitize::{
    SENSITIVE_VALUE_MASK, default_user_env_status_copy, format_env_value_display,
    format_user_env_count_badge, format_user_env_io_error, is_sensitive_env_key,
    sanitize_user_env_display,
};

#[test]
fn sanitize_user_env_display_strips_bidi_controls_collapses_ws_and_trims_ellipsis() {
    let dirty = "  \u{202E}ENV_\u{2066}VAL\u{2069}\r\n\0\u{001B}\u{0085}\u{200E}\u{200F}\u{061C}   next  ";
    let clean = sanitize_user_env_display(dirty, 128);
    assert_eq!(clean, "ENV_VAL next");
    assert!(!clean.chars().any(char::is_control));
    for forbidden in [
        '\u{202A}', '\u{202B}', '\u{202C}', '\u{202D}', '\u{202E}', '\u{2066}', '\u{2067}',
        '\u{2068}', '\u{2069}', '\u{200E}', '\u{200F}', '\u{061C}',
    ] {
        assert!(!clean.contains(forbidden));
    }

    // Bare \r, \n, \t must collapse to ' ' BEFORE `is_control()` drops remaining controls.
    assert_eq!(
        sanitize_user_env_display("foo\nbar\tbaz\rqux", 128),
        "foo bar baz qux"
    );
    // Truncation trims trailing space immediately before '…' and respects max_chars == 0 / 1.
    assert_eq!(sanitize_user_env_display("hello world", 7), "hello…");
    assert_eq!(sanitize_user_env_display("hello world", 6), "hello…");
    assert_eq!(sanitize_user_env_display("hello", 5), "hello");
    assert_eq!(sanitize_user_env_display("hello", 0), "");
    assert_eq!(sanitize_user_env_display("hello", 1), "…");
}

#[test]
fn sensitive_env_masking_and_localized_error_copy_preserve_safety_and_purity() {
    for secret_key in [
        "GITHUB_TOKEN",
        "OPENAI_API_KEY",
        "AWS_SECRET_ACCESS_KEY",
        "PGPASSWORD",
        "CLIENT_SECRET",
        "GIT_CREDENTIAL",
        "DB_PASSWD",
        "AUTH_TOKEN",
    ] {
        assert!(is_sensitive_env_key(secret_key), "{secret_key} must mask");
        assert_eq!(
            format_env_value_display(secret_key, "sk-super-secret-value", 64),
            SENSITIVE_VALUE_MASK
        );
    }

    for normal_key in [
        "EDITOR",
        "PWD",
        "KEYMAP",
        "SSH_AUTH_SOCK",
        "PROTON_ENABLE_WAYLAND",
        "QT_QPA_PLATFORM",
        "GTK_THEME",
    ] {
        assert!(
            !is_sensitive_env_key(normal_key),
            "{normal_key} must stay visible"
        );
        assert_eq!(
            format_env_value_display(normal_key, "wayland\nxcb", 64),
            "wayland xcb"
        );
    }

    for loc in UiLocale::ALL {
        validate_single_language_copy(loc, default_user_env_status_copy(loc)).unwrap();
        validate_single_language_copy(loc, &format_user_env_count_badge(2, loc)).unwrap();
        let raw_err = match loc {
            UiLocale::ZhCn => "写入失败\u{202E}\n请检查权限",
            UiLocale::EnUs => "Write failed\u{202E}\nCheck permissions",
        };
        for is_save in [true, false] {
            let formatted = format_user_env_io_error(loc, is_save, raw_err);
            validate_single_language_copy(loc, &formatted).unwrap();
            assert!(!formatted.contains('\u{202E}'));
            assert!(!formatted.contains('\n'));
            match loc {
                UiLocale::ZhCn => assert!(formatted.contains("写入失败 请检查权限")),
                UiLocale::EnUs => assert!(formatted.contains("Write failed Check permissions")),
            }
        }
    }
}
