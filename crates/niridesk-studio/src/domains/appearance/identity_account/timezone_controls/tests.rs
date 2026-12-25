//! Unit tests for Bidi/control sanitization and single-language feedback formatting in
//! `appearance::identity_account::timezone_controls`.
//!
//! - **Owns**: Pure verification of `sanitize_tz_display_text`, `safe_localized_timezone_label`,
//!   and dual-locale status/preview formatters without requiring a display server.
//! - **Does NOT own**: Live GTK rendering tests or Polkit integration tests.

use niridesk_ipc::UiLocale;

use super::sanitize::{
    TZ_ERROR_MAX_CHARS, format_bar_preview_tz_label, format_bar_tz_switched_msg,
    format_sync_mode_msg, format_sys_tz_error_msg, format_sys_tz_updated_msg,
    safe_localized_timezone_label, sanitize_tz_display_text,
};

#[test]
fn sanitize_tz_display_text_strips_bidi_controls_and_collapses_whitespace() {
    let hostile = "  \u{202E}Asia/\r\n\t\u{2066}Tokyo\u{2069}\x00\x07\u{200F}\u{061C}\u{FEFF}   Time\u{00A0}Zone  ";
    assert_eq!(sanitize_tz_display_text(hostile, 64), "Asia/ Tokyo Time Zone");
    assert_eq!(
        sanitize_tz_display_text("\r\n\t\u{202A}\u{202B}\u{202C}\u{202D}\u{202E}\u{200E}\x1b", 32),
        ""
    );
}

#[test]
fn sanitize_tz_display_text_truncates_with_ellipsis_and_handles_zero_cap() {
    assert_eq!(sanitize_tz_display_text("Asia/Shanghai", 0), "");
    assert_eq!(sanitize_tz_display_text("abcdef", 4), "abc…");
    let padded = "abc   defgh";
    assert_eq!(sanitize_tz_display_text(padded, 5), "abc…");
    let long_err = "e".repeat(TZ_ERROR_MAX_CHARS + 40);
    let sanitized = sanitize_tz_display_text(&long_err, TZ_ERROR_MAX_CHARS);
    assert_eq!(sanitized.chars().count(), TZ_ERROR_MAX_CHARS);
    assert!(sanitized.ends_with('…'));
}

#[test]
fn safe_localized_timezone_label_localizes_known_and_sanitizes_unknown() {
    assert_eq!(
        safe_localized_timezone_label("Asia/Shanghai", UiLocale::ZhCn),
        "中国上海 (Asia/Shanghai)"
    );
    assert_eq!(
        safe_localized_timezone_label("Asia/Shanghai", UiLocale::EnUs),
        "Shanghai (Asia/Shanghai)"
    );
    assert_eq!(
        safe_localized_timezone_label("Europe/\u{202E}Berlin\n\x07", UiLocale::EnUs),
        "Europe/Berlin"
    );
    assert_eq!(
        safe_localized_timezone_label("\u{202E}\r\n\t", UiLocale::EnUs),
        "UTC"
    );
}

#[test]
fn error_and_status_formatters_strip_bidi_and_handle_empty_inputs() {
    let hostile_err = "polkit\r\n\u{202E}denied:\t\x07auth\u{2066}";
    for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
        let err_msg = format_sys_tz_error_msg(hostile_err, loc);
        assert!(!err_msg.contains(['\r', '\n', '\t', '\x07', '\u{202E}', '\u{2066}']));
        assert!(err_msg.contains("polkit denied: auth"));

        let empty_err = format_sys_tz_error_msg("\u{202E}\n\t", loc);
        assert!(empty_err.contains(match loc {
            UiLocale::ZhCn => "未知错误",
            UiLocale::EnUs => "unknown error",
        }));

        let updated = format_sys_tz_updated_msg("Asia/\u{202E}Tokyo", loc);
        assert!(!updated.contains('\u{202E}'));

        let switched = format_bar_tz_switched_msg("UTC\u{2066}", loc);
        assert!(!switched.contains('\u{2066}'));

        let synced_preview = format_bar_preview_tz_label(true, "UTC", "Asia/Tokyo", loc);
        let manual_preview = format_bar_preview_tz_label(false, "UTC", "Asia/Tokyo", loc);
        assert!(synced_preview.contains("UTC"));
        assert!(manual_preview.contains("Asia/Tokyo"));

        let synced_msg = format_sync_mode_msg(true, "Asia/Tokyo", loc);
        let manual_msg = format_sync_mode_msg(false, "Asia/\u{202E}Tokyo", loc);
        assert!(!synced_msg.is_empty());
        assert!(!manual_msg.contains('\u{202E}'));
    }
}
