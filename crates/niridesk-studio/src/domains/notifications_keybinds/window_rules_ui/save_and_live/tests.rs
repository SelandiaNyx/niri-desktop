//! Unit tests for `window_rules_ui::save_and_live` pure sanitization, filtering/sorting,
//! error formatting, and rule upsert helpers.

use niridesk_design::validate_single_language_copy;
use niridesk_ipc::UiLocale;
use niridesk_sys::{CustomWindowRule, NiriWindow, NiriWindowLayout};

use super::super::templates_helpers::format_picked_window_status;
use super::sanitize::{
    WINDOW_APP_ID_MAX_CHARS, filter_and_sort_live_windows, format_save_error_message,
    sanitize_display_text, upsert_window_rule,
};

fn mock_window(id: u64, app_id: Option<&str>, is_focused: bool) -> NiriWindow {
    NiriWindow {
        id,
        title: Some(format!("Window {id}")),
        app_id: app_id.map(str::to_string),
        pid: None,
        workspace_id: Some(1),
        is_focused,
        is_floating: false,
        is_urgent: false,
        layout: NiriWindowLayout::default(),
        focus_timestamp: None,
    }
}

fn mock_rule(id: &str, name: &str) -> CustomWindowRule {
    CustomWindowRule {
        id: id.to_string(),
        name: name.to_string(),
        app_id_regex: "^firefox$".to_string(),
        title_regex: None,
        open_floating: false,
        open_maximized: false,
        open_fullscreen: false,
        opacity: None,
        block_out_from_screencast: false,
        default_column_width_proportion: None,
        open_on_workspace: None,
        enabled: true,
    }
}

#[test]
fn sanitize_display_text_strips_bidi_and_control_and_truncates_cleanly() {
    // Collapse line breaks/tabs into a single space before stripping control & Bidi chars.
    let raw = "  \u{202E}org.app\r\n\t\u{200E}demo\u{2066}\u{0007}  \u{061C}name\u{2069} ";
    assert_eq!(sanitize_display_text(raw, 64), "org.app demo name");

    // Trim trailing space before ellipsis on truncation.
    assert_eq!(sanitize_display_text("alpha beta gamma", 7), "alpha…");
    assert_eq!(sanitize_display_text("alpha beta", 0), "");
    assert_eq!(sanitize_display_text("exact", 5), "exact");
}

#[test]
fn filter_and_sort_live_windows_drops_invisible_ids_and_orders_focused_first() {
    let windows = vec![
        mock_window(10, None, true),
        mock_window(11, Some("   \t\n  "), false),
        mock_window(12, Some("\u{202E}\u{200F}"), false),
        mock_window(20, Some("zen-browser"), false),
        mock_window(30, Some("alacritty"), false),
        mock_window(25, Some("alacritty"), false),
        mock_window(40, Some("mpv"), true),
    ];

    let ordered = filter_and_sort_live_windows(windows);
    let summary: Vec<(u64, &str, bool)> = ordered
        .iter()
        .map(|w| (w.id, w.app_id.as_deref().unwrap_or(""), w.is_focused))
        .collect();

    assert_eq!(
        summary,
        vec![
            (40, "mpv", true),
            (25, "alacritty", false),
            (30, "alacritty", false),
            (20, "zen-browser", false),
        ]
    );
}

#[test]
fn format_save_error_message_sanitizes_multiline_and_bidi_errors() {
    assert_eq!(
        format_save_error_message("Save failed", "\u{202E}line1\n\tline2\u{0000}\u{2069}"),
        "Save failed (line1 line2)"
    );
    assert_eq!(
        format_save_error_message("Save failed", " \u{200E}\r\n "),
        "Save failed"
    );

    let sanitized_id = sanitize_display_text("org.foo\u{202E}bar", WINDOW_APP_ID_MAX_CHARS);
    assert_eq!(sanitized_id, "org.foobar");
    assert_eq!(
        validate_single_language_copy(
            UiLocale::ZhCn,
            &format_picked_window_status("示例应用", UiLocale::ZhCn),
        ),
        Ok(())
    );
    assert_eq!(
        validate_single_language_copy(
            UiLocale::EnUs,
            &format_picked_window_status(&sanitized_id, UiLocale::EnUs),
        ),
        Ok(())
    );
}

#[test]
fn upsert_window_rule_updates_matching_id_in_place_and_appends_new() {
    let initial = vec![mock_rule("r1", "First"), mock_rule("r2", "Second")];

    let updated = upsert_window_rule(&initial, mock_rule("r1", "First Updated"));
    assert_eq!(updated.len(), 2);
    assert_eq!(updated[0].id, "r1");
    assert_eq!(updated[0].name, "First Updated");
    assert_eq!(updated[1].id, "r2");

    let appended = upsert_window_rule(&updated, mock_rule("r3", "Third"));
    assert_eq!(appended.len(), 3);
    assert_eq!(appended[2].id, "r3");
    assert_eq!(appended[2].name, "Third");
}
