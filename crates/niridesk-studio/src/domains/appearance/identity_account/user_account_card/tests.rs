//! Headless unit tests for Bidi/control sanitization and localized formatters in
//! `appearance::identity_account::user_account_card`.
//!
//! - **Owns**: Pure verification of `sanitize_account_display_text`, `format_user_display_name`,
//!   `format_shell_option_label`, `is_admin_group_name`, `sanitize_group_chip`, and dual-locale
//!   Polkit `chsh` confirmation/status formatters without requiring a display server.
//! - **Does NOT own**: Live GTK rendering or Polkit integration tests.

use niridesk_ipc::UiLocale;

use super::sanitize::{
    MAX_ERROR_CHARS, MAX_GROUP_CHIP_CHARS, MAX_SHELL_PATH_CHARS, format_shell_changed_msg,
    format_shell_confirm_body, format_shell_failed_msg, format_shell_option_label,
    format_user_display_name, is_admin_group_name, sanitize_account_display_text,
    sanitize_group_chip, sanitize_shell_path_display,
};

#[test]
fn sanitize_collapses_whitespace_before_controls_and_strips_bidi() {
    let hostile = "  \u{202E}alice\r\n\t\u{2066}smith\u{2069}\x00\x07\u{200B}\u{200F}\u{061C}\u{2060}\u{FEFF}  \u{00A0}dev  ";
    assert_eq!(sanitize_account_display_text(hostile, 64), "alice smith dev");
    assert_eq!(
        sanitize_account_display_text(
            "\r\n\t\u{202A}\u{202B}\u{202C}\u{202D}\u{202E}\u{200E}\x1b\u{200B}",
            32
        ),
        ""
    );
}

#[test]
fn sanitize_bounds_scalar_length_and_trims_space_before_ellipsis() {
    assert_eq!(sanitize_account_display_text("alice", 0), "");
    assert_eq!(sanitize_account_display_text("alice", 1), "…");
    assert_eq!(sanitize_account_display_text("abcdef", 4), "abc…");
    assert_eq!(sanitize_account_display_text("abc   defgh", 5), "abc…");

    // Multibyte CJK scalar counting stays UTF-8 safe.
    assert_eq!(sanitize_account_display_text("你好世界测试", 4), "你好世…");

    let long_err = "x".repeat(MAX_ERROR_CHARS + 50);
    let capped = sanitize_account_display_text(&long_err, MAX_ERROR_CHARS);
    assert_eq!(capped.chars().count(), MAX_ERROR_CHARS);
    assert!(capped.ends_with('…'));
}

#[test]
fn user_display_name_sanitizes_and_deduplicates_real_name() {
    assert_eq!(
        format_user_display_name("alice", "Alice\r\n\u{202E}Doe"),
        "alice (Alice Doe)"
    );
    assert_eq!(format_user_display_name("alice", "alice"), "alice");
    assert_eq!(format_user_display_name("alice", "\u{202E}\t\n"), "alice");
    assert_eq!(format_user_display_name("\u{202E}\x07", "\r\n"), "—");
    assert_eq!(
        format_user_display_name("\u{2066}", "Only\u{200B}Real"),
        "OnlyReal"
    );
}

#[test]
fn shell_labels_and_paths_sanitize_and_cap_length() {
    assert_eq!(
        format_shell_option_label("/usr/bin/fish"),
        "Fish (/usr/bin/fish)"
    );
    assert_eq!(format_shell_option_label("/bin/bash"), "Bash (/bin/bash)");
    assert_eq!(format_shell_option_label("/bin/zsh"), "Zsh (/bin/zsh)");
    // Spoofed Bidi/newline path is sanitized for display without matching the trusted Fish label.
    assert_eq!(
        format_shell_option_label("/usr/bin/\u{202E}fish\n"),
        "/usr/bin/fish"
    );
    assert_eq!(sanitize_shell_path_display("\u{202E}\r\n\x07"), "—");

    let long_shell = format!("/usr/local/bin/{}", "s".repeat(MAX_SHELL_PATH_CHARS + 20));
    let capped = format_shell_option_label(&long_shell);
    assert_eq!(capped.chars().count(), MAX_SHELL_PATH_CHARS);
    assert!(capped.ends_with('…'));
}

#[test]
fn group_chips_sanitize_and_admin_check_requires_exact_raw_name() {
    assert!(is_admin_group_name("wheel"));
    assert!(is_admin_group_name("sudo"));
    assert!(!is_admin_group_name("wheel\u{202E}"));
    assert!(!is_admin_group_name("video"));

    assert_eq!(
        sanitize_group_chip("video\r\n\u{202E}render"),
        Some("video render".to_string())
    );
    assert_eq!(sanitize_group_chip("\u{202E}\t\x00"), None);

    let long_group = "g".repeat(MAX_GROUP_CHIP_CHARS + 10);
    let capped = sanitize_group_chip(&long_group).expect("non-empty group");
    assert_eq!(capped.chars().count(), MAX_GROUP_CHIP_CHARS);
    assert!(capped.ends_with('…'));
}

#[test]
fn chsh_formatters_strip_bidi_stay_pure_single_language_and_fallback_cleanly() {
    let hostile_user = "alice\u{202E}\r\n";
    let hostile_shell = "/bin/\u{2066}fish\t\x07";
    let hostile_err = "polkit\r\n\u{202E}denied:\t\x07auth\u{2066}";

    for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
        let confirm = format_shell_confirm_body(hostile_user, hostile_shell, loc);
        assert!(!confirm.contains(['\r', '\n', '\t', '\x07', '\u{202E}', '\u{2066}']));
        assert!(confirm.contains("alice"));
        assert!(confirm.contains("/bin/fish"));

        let changed = format_shell_changed_msg(hostile_shell, loc);
        assert!(!changed.contains(['\r', '\n', '\t', '\x07', '\u{202E}', '\u{2066}']));
        assert!(changed.contains("/bin/fish"));

        let failed = format_shell_failed_msg(hostile_err, loc);
        assert!(!failed.contains(['\r', '\n', '\t', '\x07', '\u{202E}', '\u{2066}']));
        assert!(failed.contains("polkit denied: auth"));

        let empty_failed = format_shell_failed_msg("\u{202E}\r\n\x07", loc);
        match loc {
            UiLocale::ZhCn => {
                assert!(empty_failed.contains("未知错误"));
                assert!(!confirm.contains("Shell"));
            }
            UiLocale::EnUs => {
                assert!(empty_failed.contains("unknown error"));
                assert!(confirm.chars().all(|c| !('\u{4E00}'..='\u{9FFF}').contains(&c)));
                assert!(changed.chars().all(|c| !('\u{4E00}'..='\u{9FFF}').contains(&c)));
                assert!(failed.chars().all(|c| !('\u{4E00}'..='\u{9FFF}').contains(&c)));
                assert!(empty_failed.chars().all(|c| !('\u{4E00}'..='\u{9FFF}').contains(&c)));
            }
        }
    }
}
