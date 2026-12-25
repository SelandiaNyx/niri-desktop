//! Focused unit tests for `notifications_keybinds::notif_rules::history_card`.
//!
//! - **Owns**: Headless tests covering whitespace-first bounded Bidi/control sanitization,
//!   `.nd-user-content` fallback semantics, history filtering, error formatting, urgency mapping,
//!   and pure single-language `tr()` copy validation.
//! - **Explicitly does NOT own**: GTK widget runtime tests or SQLite/D-Bus integration tests.

use niridesk_design::{tr, validate_single_language_copy};
use niridesk_ipc::UiLocale;
use niridesk_sys::NotificationRow;

use super::sanitize::{
    filter_history_rows, format_history_error_text, format_test_send_error_text,
    resolve_display_history_row, sanitize_history_display_text, urgency_from_dropdown_index,
};

fn sample_row(app_name: &str, summary: &str, body: &str) -> NotificationRow {
    NotificationRow {
        id: 1,
        external_id: None,
        app_name: app_name.to_string(),
        app_icon: String::new(),
        summary: summary.to_string(),
        body: body.to_string(),
        category: String::new(),
        urgency: 1,
        actions: Vec::new(),
        timestamp_ms: 0,
        read: false,
    }
}

#[test]
fn sanitize_history_display_text_collapses_whitespace_before_control_and_strips_bidi() {
    let hostile = "  \tAlpha\r\n\u{202E}Beta\u{2069}\u{00A0}\u{200B}\x07\x1bGamma\u{FEFF}  ";
    assert_eq!(sanitize_history_display_text(hostile, 64), "Alpha Beta Gamma");

    assert_eq!(
        sanitize_history_display_text("\r\n\t\u{202E}\u{2066}\u{2069}\x00\x07\u{200B}\u{FEFF}", 64),
        ""
    );
    assert_eq!(sanitize_history_display_text("hello", 0), "");
    assert_eq!(sanitize_history_display_text("hello", 1), "…");
    assert_eq!(sanitize_history_display_text("a", 1), "a");
    assert_eq!(sanitize_history_display_text("abc def ghi", 8), "abc def…");
    assert_eq!(sanitize_history_display_text("abcd efgh", 6), "abcd…");
}

#[test]
fn resolve_display_history_row_gates_user_content_and_falls_back_on_hostile_fields() {
    let normal = sample_row("  Steam\nClient ", "\u{202E}Friend\tOnline", "Line 1\r\nLine 2");
    let display = resolve_display_history_row(&normal, UiLocale::ZhCn);
    assert_eq!(display.app_text, "Steam Client");
    assert!(display.app_is_user);
    assert_eq!(display.summary_text, "Friend Online");
    assert!(display.summary_is_user);
    assert_eq!(display.body_text.as_deref(), Some("Line 1 Line 2"));

    let hostile = sample_row("\u{202E}\r\n\x07", "\u{200B}\t\u{2069}", "\x00\u{FEFF}  ");
    for loc in UiLocale::ALL {
        let fb = resolve_display_history_row(&hostile, loc);
        assert!(!fb.app_is_user);
        assert!(!fb.summary_is_user);
        assert!(fb.body_text.is_none());
        assert_eq!(validate_single_language_copy(loc, &fb.app_text), Ok(()));
        assert_eq!(validate_single_language_copy(loc, &fb.summary_text), Ok(()));
    }
}

#[test]
fn filter_history_rows_matches_case_insensitively_across_fields() {
    let rows = vec![
        sample_row("Steam", "Download finished", "Counter-Strike 2"),
        sample_row("Vesktop", "New message", "Check build logs"),
        sample_row("Cargo", "Build ok", "0 warnings"),
    ];

    assert_eq!(filter_history_rows(&rows, "").len(), 3);
    assert_eq!(filter_history_rows(&rows, "   \t ").len(), 3);
    assert_eq!(filter_history_rows(&rows, "steam").len(), 1);
    assert_eq!(filter_history_rows(&rows, "MESSAGE").len(), 1);
    assert_eq!(filter_history_rows(&rows, "warnings").len(), 1);
    assert!(filter_history_rows(&rows, "nonexistent").is_empty());
}

#[test]
fn format_error_texts_sanitize_hostile_payloads_and_omit_empty_parens() {
    for loc in UiLocale::ALL {
        let clean_db = format_history_error_text("\r\n\u{202E}\x07", loc);
        assert!(!clean_db.contains('('));
        assert_eq!(validate_single_language_copy(loc, &clean_db), Ok(()));

        let with_detail = format_history_error_text("sql\r\n\u{202E}error\x07", loc);
        assert!(with_detail.ends_with("(sql error)"));
        assert!(!with_detail.contains('\u{202E}'));

        let clean_send = format_test_send_error_text("\u{200B}\x00", loc);
        assert!(!clean_send.contains('('));
        assert_eq!(validate_single_language_copy(loc, &clean_send), Ok(()));

        let send_detail = format_test_send_error_text("no\tdbus\nowner", loc);
        assert!(send_detail.ends_with("(no dbus owner)"));
    }
}

#[test]
fn urgency_dropdown_mapping_and_card_copy_stay_valid() {
    assert_eq!(urgency_from_dropdown_index(0), 0);
    assert_eq!(urgency_from_dropdown_index(1), 1);
    assert_eq!(urgency_from_dropdown_index(2), 2);
    assert_eq!(urgency_from_dropdown_index(99), 1);

    for loc in UiLocale::ALL {
        for copy in [
            tr(loc, "读取失败", "Read Error"),
            tr(loc, "已读", "Read"),
            tr(loc, "未读", "Unread"),
            tr(loc, "未知应用", "Unknown App"),
            tr(loc, "（无标题通知）", "(Untitled Notification)"),
            tr(
                loc,
                "发送测试桌面通知（实时检验规则与紧急度覆盖）",
                "Send Test Desktop Notification (Verify Filter & Urgency Rules Live)",
            ),
            tr(loc, "应用名称（如：Steam）", "App name (e.g. Steam)"),
            tr(loc, "测试通知应用名称", "Test notification application name"),
            tr(loc, "通知标题", "Notification summary"),
            tr(loc, "测试通知标题", "Test notification summary"),
            tr(loc, "通知正文（可选）", "Notification body (optional)"),
            tr(loc, "测试通知正文", "Test notification body"),
            tr(loc, "测试通知紧急度", "Test notification urgency"),
            tr(
                loc,
                "筛选通知历史（按应用名、标题或正文搜索）",
                "Filter recent notification history by app, summary, or body",
            ),
            tr(loc, "筛选通知历史", "Filter notification history"),
            tr(
                loc,
                "测试通知的应用名称与标题均不能为空。",
                "Test notification application name and summary must not be empty.",
            ),
            tr(
                loc,
                "正在发送测试桌面通知…",
                "Sending test desktop notification…",
            ),
            tr(
                loc,
                "本地 SQLite 归档中暂无历史通知记录，可点击上方发送一条测试通知。",
                "No notifications archived in local SQLite yet. Send a test notification above.",
            ),
            tr(
                loc,
                "未找到匹配筛选条件的通知记录。",
                "No notification history rows match your search filter.",
            ),
        ] {
            assert_eq!(
                validate_single_language_copy(loc, copy),
                Ok(()),
                "copy violation ({loc}): {copy:?}"
            );
        }
    }
}
