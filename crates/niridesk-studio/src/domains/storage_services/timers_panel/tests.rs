//! Unit tests for `timers_panel` single-language copy purity and schedule line formatting.
//!
//! - **Owns**: Offline pure-logic tests without requiring a live GTK display.

use niridesk_design::{tr, validate_single_language_copy};
use niridesk_ipc::UiLocale;
use niridesk_sys::{SystemdTimerInfo, TimerScope};

use super::formatters::{
    format_timer_count_badge, format_timer_duration_localized, format_timer_schedule_lines,
};

#[test]
fn timers_panel_copy_and_duration_formatting_pass_single_language_audit() {
    for loc in UiLocale::ALL {
        let cnt = format_timer_count_badge(9, loc);
        assert_eq!(validate_single_language_copy(loc, &cnt), Ok(()));

        for usec in [
            500_000,
            42_000_000,
            960_000_000,
            1_000_000_000,
            3 * 3_600_000_000 + 15 * 60_000_000,
            2 * 86_400_000_000 + 5 * 3_600_000_000,
        ] {
            let d = format_timer_duration_localized(usec, loc);
            assert_eq!(
                validate_single_language_copy(loc, &d),
                Ok(()),
                "duration violation ({loc:?}): {d:?}"
            );
        }

        for s in [
            tr(
                loc,
                "systemd 定时任务与计划调度",
                "Systemd Timers & Scheduled Tasks",
            ),
            tr(
                loc,
                "查看用户与系统级定时器的下次运行时间、上次触发记录与自启状态，支持安全启停与立即运行。",
                "Inspect user and system systemd timers with next and last trigger schedules, toggle boot activation, or run tasks immediately.",
            ),
            tr(loc, "系统级定时器", "System Timers"),
            tr(loc, "用户定时器", "User Timers"),
            tr(
                loc,
                "搜索定时器或关联服务名称（例如 snapper-cleanup.timer、fstrim.timer、paccache.timer）…",
                "Filter timer or target service units (e.g. snapper-cleanup.timer, paccache.timer, fstrim.timer)...",
            ),
            tr(loc, "刷新任务", "Refresh"),
            tr(loc, "监听中", "Active"),
            tr(loc, "未激活", "Inactive"),
            tr(loc, "立即运行", "Run Now"),
            tr(loc, "启用", "Enable"),
            tr(loc, "禁用", "Disable"),
            tr(loc, "触发单元：", "Activates:"),
            tr(loc, "核心保护", "Protected"),
            tr(
                loc,
                "系统安全与密钥同步关键定时器受保护，禁止关闭。",
                "Critical system security/keyring timer is protected against disabling.",
            ),
            tr(
                loc,
                "关键系统安全定时器受保护，禁止关闭。",
                "Critical system timer is protected against disabling.",
            ),
        ] {
            assert_eq!(
                validate_single_language_copy(loc, s),
                Ok(()),
                "copy violation for {loc:?}: {s:?}"
            );
        }
    }
}

#[test]
fn format_timer_schedule_lines_handles_scheduled_text_and_unscheduled_in_both_locales() {
    let text_timer = SystemdTimerInfo {
        unit: "fstrim.timer".into(),
        activates: "fstrim.service".into(),
        description: "Discard unused blocks".into(),
        scope: TimerScope::System,
        active_state: "active".into(),
        sub_state: "waiting".into(),
        enabled_state: "enabled".into(),
        next_unix_usec: None,
        left_usec: None,
        last_unix_usec: None,
        passed_usec: None,
        next_text: Some("Mon 2026-12-28 00:00:00".into()),
        left_text: Some("3 days left".into()),
        last_text: Some("Mon 2026-12-21 00:00:00".into()),
        passed_text: Some("4 days ago".into()),
        is_protected: false,
    };
    let (next_en, last_en) = format_timer_schedule_lines(&text_timer, UiLocale::EnUs);
    assert_eq!(next_en, "Next: Mon 2026-12-28 00:00:00 (3 days left)");
    assert_eq!(last_en, "Last: Mon 2026-12-21 00:00:00 (4 days ago)");

    let unscheduled = SystemdTimerInfo {
        next_text: None,
        left_text: None,
        last_text: None,
        passed_text: None,
        ..text_timer
    };
    let (next_zh, last_zh) = format_timer_schedule_lines(&unscheduled, UiLocale::ZhCn);
    assert_eq!(next_zh, "下次运行：未排程");
    assert_eq!(last_zh, "上次触发：尚无记录");
}
