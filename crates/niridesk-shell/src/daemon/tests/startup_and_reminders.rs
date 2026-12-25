//! Unit tests for startup timer teardown safety and calendar reminder notification sanitization.

use niridesk_ipc::UiLocale;

use super::super::startup_wiring::{
    build_calendar_reminder_notification, remove_source_if_live, sanitize_calendar_reminder_title,
};

#[test]
fn calendar_reminder_title_strips_bidi_zero_width_and_control_with_whitespace_first() {
    let raw = "  Alpha\n\u{202E}\tBeta\u{0000}\u{200B}Gamma\r\n\u{061C}\u{200E}\u{200F}\u{202A}\u{202B}\u{202C}\u{202D}\u{2066}\u{2067}\u{2068}\u{2069}\u{00AD}\u{200C}\u{200D}\u{2060}\u{2061}\u{2062}\u{2063}\u{2064}\u{FEFF}\x1b[31m\x07\x7f\u{009B}\x0b\x0c\u{0085}\u{00A0}\u{3000}Delta  ";
    assert_eq!(sanitize_calendar_reminder_title(raw), "Alpha BetaGamma [31m Delta");

    let notif_en = build_calendar_reminder_notification(
        UiLocale::EnUs,
        "2026-12-25",
        "Team\n\u{202E}Sync\u{200B}\tNow\x07".to_string(),
        Some("09:15"),
    );
    assert_eq!(notif_en.summary, "Team Sync Now");
    assert_eq!(notif_en.body, "2026-12-25 09:15");
    assert_eq!(notif_en.app_name, "Calendar");

    let notif_zh = build_calendar_reminder_notification(
        UiLocale::ZhCn,
        "2026-12-25",
        "季度\r\n\u{2066}复盘\u{FEFF}\x00会".to_string(),
        None,
    );
    assert_eq!(notif_zh.summary, "季度 复盘会");
    assert_eq!(notif_zh.body, "2026-12-25 · 全天提醒");
    assert_eq!(notif_zh.app_name, "日历提醒");
}

#[test]
fn calendar_reminder_title_handles_empty_and_all_invisible_inputs() {
    assert_eq!(sanitize_calendar_reminder_title(""), "");
    assert_eq!(sanitize_calendar_reminder_title("   \t\r\n\u{3000}  "), "");
    assert_eq!(
        sanitize_calendar_reminder_title("\u{202E}\u{2066}\u{200B}\u{FEFF}\x00\x07\x1b\u{009B}"),
        ""
    );

    let notif = build_calendar_reminder_notification(
        UiLocale::EnUs,
        "2026-12-25",
        "\u{202E}\u{200B}\n\t\x00".to_string(),
        None,
    );
    assert_eq!(notif.summary, "");
    assert_eq!(notif.app_name, "Calendar");
    assert_eq!(notif.category, "calendar.reminder");
    assert_eq!(notif.desktop_entry, "org.niridesk.Shell");
}

#[test]
fn calendar_reminder_notification_preserves_clean_multilingual_text() {
    let notif = build_calendar_reminder_notification(
        UiLocale::ZhCn,
        "2026-12-26",
        "  \u{FEFF}体检 · Café\t🎂\u{200B}  ".to_string(),
        Some("08:30"),
    );
    assert_eq!(notif.summary, "体检 · Café 🎂");
    assert_eq!(notif.body, "2026-12-26 08:30");
}

#[test]
fn startup_timer_remove_source_if_live_clears_slot_and_handles_stale_id() {
    crate::run_on_gtk_test_thread(|| {
        let mut empty_slot: Option<glib::SourceId> = None;
        assert!(!remove_source_if_live(&mut empty_slot));
        assert!(empty_slot.is_none());

        let live_sid = glib::timeout_add_seconds_local(60, || glib::ControlFlow::Continue);
        assert!(
            glib::MainContext::default()
                .find_source_by_id(&live_sid)
                .is_some_and(|src| !src.is_destroyed())
        );
        let mut live_slot = Some(live_sid);
        assert!(remove_source_if_live(&mut live_slot));
        assert!(live_slot.is_none());
        assert!(!remove_source_if_live(&mut live_slot));
        assert!(live_slot.is_none());

        let stale_sid = glib::timeout_add_seconds_local(60, || glib::ControlFlow::Continue);
        if let Some(src) = glib::MainContext::default().find_source_by_id(&stale_sid) {
            src.destroy();
        }
        let mut stale_slot = Some(stale_sid);
        assert!(!remove_source_if_live(&mut stale_slot));
        assert!(stale_slot.is_none());
    });
}
