//! Unit tests for `timers_panel` single-language copy purity, duration/count formatting,
//! text sanitization bounds, and schedule line formatting.
//!
//! - **Owns**: Deterministic, display-free pure-Rust edge-case tests with zero hardcoded host
//!   paths, zero `env::set_var`, and no live GTK display requirement.
//! - **Does NOT own**: Live GTK row interactions or `niridesk-sys` `systemctl` execution tests.

use niridesk_design::{tr, validate_single_language_copy};
use niridesk_ipc::UiLocale;
use niridesk_sys::{SystemdTimerInfo, TimerScope};

use super::formatters::{
    MAX_TIMER_ERROR_CHARS, MAX_TIMER_UNIT_CHARS, format_timer_count_badge,
    format_timer_duration_localized, format_timer_schedule_lines, sanitize_timer_text,
};
use super::rows::has_target_unit;
use crate::domains::sanitize::is_bidi_or_invisible_format;

type DurationCase = (u64, &'static str, &'static str);
type CountBadgeCase = (usize, &'static str, &'static str);
type CopyPair = (&'static str, &'static str);

const ALL_17_BIDI_CHARS: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}',
    '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
    '\u{FEFF}',
];

const USEC_PER_SEC: u64 = 1_000_000;
/// Matches private `MAX_TIMER_SCHEDULE_CHARS` cap in `timers_panel/formatters.rs`.
const MAX_TIMER_SCHEDULE_CHARS: usize = 96;
/// Fixed Unix timestamp (`2023-11-14T22:13:20Z`) for timezone-independent shape checks.
const SAMPLE_UNIX_USEC: u64 = 1_700_000_000 * USEC_PER_SEC;

fn make_timer(scope: TimerScope) -> SystemdTimerInfo {
    SystemdTimerInfo {
        unit: "fstrim.timer".into(),
        activates: "fstrim.service".into(),
        description: "Discard unused blocks".into(),
        scope,
        active_state: "active".into(),
        sub_state: "waiting".into(),
        enabled_state: "enabled".into(),
        next_unix_usec: None,
        left_usec: None,
        last_unix_usec: None,
        passed_usec: None,
        next_text: None,
        left_text: None,
        last_text: None,
        passed_text: None,
        is_protected: false,
    }
}

fn assert_no_control_or_bidi(text: &str) {
    assert!(
        !text
            .chars()
            .any(|ch| ch.is_control() || is_bidi_or_invisible_format(ch)),
        "leaked control/bidi character in {text:?}"
    );
}

fn assert_clean_single_line_copy(loc: UiLocale, text: &str) {
    assert!(!text.is_empty(), "localized copy must not be empty ({loc:?})");
    assert_eq!(
        text,
        text.trim(),
        "localized copy has outer whitespace ({loc:?}): {text:?}"
    );
    assert_no_control_or_bidi(text);
    assert_eq!(
        validate_single_language_copy(loc, text),
        Ok(()),
        "copy purity violation ({loc:?}): {text:?}"
    );
}

fn is_formatted_local_datetime(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() == 19
        && b[4] == b'-'
        && b[7] == b'-'
        && b[10] == b' '
        && b[13] == b':'
        && b[16] == b':'
        && [0, 1, 2, 3, 5, 6, 8, 9, 11, 12, 14, 15, 17, 18]
            .into_iter()
            .all(|i| b[i].is_ascii_digit())
}

#[test]
fn timers_panel_constants_satisfy_compile_time_invariants() {
    const { assert!(MAX_TIMER_UNIT_CHARS == 128) };
    const { assert!(MAX_TIMER_ERROR_CHARS >= 80) };
    const { assert!(MAX_TIMER_ERROR_CHARS <= 512) };
    const { assert!(MAX_TIMER_SCHEDULE_CHARS > 0) };
    const { assert!(MAX_TIMER_SCHEDULE_CHARS <= MAX_TIMER_UNIT_CHARS) };
    const { assert!(ALL_17_BIDI_CHARS.len() == 17) };
    const { assert!(UiLocale::ALL.len() == 2) };
}

#[test]
fn timers_panel_copy_and_badges_pass_single_language_audit() {
    const STATIC_COPY: &[CopyPair] = &[
        (
            "systemd 定时任务与计划调度",
            "Systemd Timers & Scheduled Tasks",
        ),
        (
            "查看用户与系统级定时器的下次运行时间、上次触发记录与自启状态，支持安全启停与立即运行。",
            "Inspect user and system systemd timers with next and last trigger schedules, toggle boot activation, or run tasks immediately.",
        ),
        ("系统级定时器", "System Timers"),
        ("用户定时器", "User Timers"),
        ("加载中…", "Loading..."),
        (
            "搜索定时器或关联服务名称（例如 snapper-cleanup.timer、fstrim.timer、paccache.timer）…",
            "Filter timer or target service units (e.g. snapper-cleanup.timer, paccache.timer, fstrim.timer)...",
        ),
        ("搜索定时器或关联服务名称", "Filter systemd timers"),
        (
            "正在后台读取 systemd 定时任务列表…",
            "Loading systemd timer schedules in the background...",
        ),
        ("刷新任务", "Refresh"),
        (
            "当前作用域下没有匹配的 systemd 定时任务。",
            "No matching systemd timers found in this scope.",
        ),
        ("定时任务", "Timer"),
        ("监听中", "Active"),
        ("失败", "Failed"),
        ("未激活", "Inactive"),
        ("未指定", "Unspecified"),
        ("立即运行", "Run Now"),
        ("只读预览模式", "Read-only preview"),
        (
            "立即手动触发执行该定时器关联的用户任务",
            "Trigger the target user service immediately",
        ),
        (
            "通过 Polkit 鉴权立即手动运行该系统定时任务",
            "Trigger this system scheduled task immediately via Polkit",
        ),
        (
            "已取消管理员鉴权，未触发定时任务。",
            "Polkit authorization cancelled; task not triggered.",
        ),
        ("未知错误", "Unknown error"),
        (
            "系统级定时任务将通过 Polkit 请求管理员鉴权并立即开始执行。",
            "Running a system scheduled task immediately requests Polkit administrator authentication.",
        ),
        ("鉴权并运行", "Authorize & Run"),
        ("启用", "Enable"),
        ("禁用", "Disable"),
        ("启用定时器", "Enable Timer"),
        ("禁用定时器", "Disable Timer"),
        (
            "已取消管理员鉴权，定时器状态未更改。",
            "Polkit authorization cancelled; timer unchanged.",
        ),
        (
            "禁用用户定时器后，对应后台自动任务将不再按计划运行。",
            "Disabling this user timer stops its scheduled background execution.",
        ),
        (
            "修改系统级定时器启用状态将通过 Polkit 请求管理员鉴权。",
            "Modifying system timer activation requires Polkit administrator authentication.",
        ),
        ("日志", "Logs"),
        (
            "查看该定时任务关联服务的日志输出",
            "Inspect live journal logs for this timer's target unit",
        ),
        ("定义", "Unit"),
        ("触发单元：", "Activates:"),
        ("核心保护", "Protected"),
        (
            "系统安全与密钥同步关键定时器受保护，禁止关闭。",
            "Critical system security/keyring timer is protected against disabling.",
        ),
        (
            "关键系统安全定时器受保护，禁止关闭。",
            "Critical system timer is protected against disabling.",
        ),
    ];

    let badge_cases: [CountBadgeCase; 4] = [
        (0, "0 个定时任务", "0 Timers"),
        (1, "1 个定时任务", "1 Timers"),
        (40, "40 个定时任务", "40 Timers"),
        (9_999, "9999 个定时任务", "9999 Timers"),
    ];

    for loc in UiLocale::ALL {
        for (count, zh_expected, en_expected) in badge_cases {
            let badge = format_timer_count_badge(count, loc);
            assert_eq!(badge, if loc.is_zh() { zh_expected } else { en_expected });
            assert_clean_single_line_copy(loc, &badge);
        }
        let max_badge = format_timer_count_badge(usize::MAX, loc);
        assert!(max_badge.contains(&usize::MAX.to_string()));
        assert_clean_single_line_copy(loc, &max_badge);

        for &(zh, en) in STATIC_COPY {
            assert_clean_single_line_copy(loc, tr(loc, zh, en));
        }
    }
}

#[test]
fn format_timer_duration_localized_covers_all_unit_boundaries() {
    let cases: [DurationCase; 16] = [
        (0, "不足 1秒", "<1s"),
        (1, "不足 1秒", "<1s"),
        (999_999, "不足 1秒", "<1s"),
        (USEC_PER_SEC, "1秒", "1s"),
        (59 * USEC_PER_SEC + 999_999, "59秒", "59s"),
        (60 * USEC_PER_SEC, "1分钟", "1m"),
        (61 * USEC_PER_SEC, "1分 1秒", "1m 1s"),
        (3_599 * USEC_PER_SEC, "59分 59秒", "59m 59s"),
        (3_600 * USEC_PER_SEC, "1小时", "1h"),
        (3_659 * USEC_PER_SEC, "1小时", "1h"),
        (3_660 * USEC_PER_SEC, "1小时 1分", "1h 1m"),
        (86_399 * USEC_PER_SEC, "23小时 59分", "23h 59m"),
        (86_400 * USEC_PER_SEC, "1天", "1d"),
        (86_400 * USEC_PER_SEC + 3_599 * USEC_PER_SEC, "1天", "1d"),
        (90_000 * USEC_PER_SEC, "1天 1小时", "1d 1h"),
        (172_800 * USEC_PER_SEC + 5 * 3_600 * USEC_PER_SEC, "2天 5小时", "2d 5h"),
    ];

    for (usec, zh_expected, en_expected) in cases {
        let zh = format_timer_duration_localized(usec, UiLocale::ZhCn);
        let en = format_timer_duration_localized(usec, UiLocale::EnUs);
        assert_eq!(zh, zh_expected, "usec={usec} ZhCn");
        assert_eq!(en, en_expected, "usec={usec} EnUs");
        assert_clean_single_line_copy(UiLocale::ZhCn, &zh);
        assert_clean_single_line_copy(UiLocale::EnUs, &en);
    }

    // `u64::MAX` must not overflow or panic.
    let max_hours = (u64::MAX / USEC_PER_SEC) / 3_600;
    let max_days = max_hours / 24;
    let max_rem_hours = max_hours % 24;
    let expected_zh = format!("{max_days}天 {max_rem_hours}小时");
    let expected_en = format!("{max_days}d {max_rem_hours}h");
    assert_eq!(
        format_timer_duration_localized(u64::MAX, UiLocale::ZhCn),
        expected_zh
    );
    assert_eq!(
        format_timer_duration_localized(u64::MAX, UiLocale::EnUs),
        expected_en
    );
}

#[test]
fn sanitize_timer_text_strips_all_17_bidi_controls_whitespace_and_truncates() {
    let all_17: String = ALL_17_BIDI_CHARS.iter().collect();

    assert_eq!(sanitize_timer_text("", MAX_TIMER_UNIT_CHARS), "");
    assert_eq!(
        sanitize_timer_text(
            &format!(" \r\n\t\u{000B}\u{000C}\u{0085}\u{00A0}\u{3000}{all_17}\0\x07\x1b\x7f "),
            MAX_TIMER_UNIT_CHARS
        ),
        ""
    );
    for ch in ALL_17_BIDI_CHARS {
        assert_eq!(
            sanitize_timer_text(&format!("a{ch}b"), MAX_TIMER_UNIT_CHARS),
            "ab",
            "bidi char leaked: {ch:?}"
        );
    }
    assert_eq!(
        sanitize_timer_text("a\nb\rc\td\u{000B}e\u{000C}f\u{0085}g\x07", MAX_TIMER_UNIT_CHARS),
        "a b c d e f g"
    );

    // Truncation boundaries (`0`, `1`, exact cap, cap + 1, multibyte CJK, trailing space trim).
    assert_eq!(sanitize_timer_text("abc", 0), "");
    assert_eq!(sanitize_timer_text("a", 1), "a");
    assert_eq!(sanitize_timer_text("ab", 1), "…");

    let exact_unit = "u".repeat(MAX_TIMER_UNIT_CHARS);
    assert_eq!(sanitize_timer_text(&exact_unit, MAX_TIMER_UNIT_CHARS), exact_unit);
    let over_unit = "u".repeat(MAX_TIMER_UNIT_CHARS + 10);
    let trunc_unit = sanitize_timer_text(&over_unit, MAX_TIMER_UNIT_CHARS);
    assert_eq!(trunc_unit.chars().count(), MAX_TIMER_UNIT_CHARS);
    assert!(trunc_unit.ends_with('…'));

    let over_err = "错".repeat(MAX_TIMER_ERROR_CHARS + 10);
    let trunc_err = sanitize_timer_text(&over_err, MAX_TIMER_ERROR_CHARS);
    assert_eq!(trunc_err.chars().count(), MAX_TIMER_ERROR_CHARS);
    assert!(trunc_err.ends_with('…'));
    assert_no_control_or_bidi(&trunc_err);

    let spaced = "alpha beta";
    assert_eq!(sanitize_timer_text(spaced, 6), "alpha…");
    assert_eq!(sanitize_timer_text(spaced, 7), "alpha…");
}

#[test]
fn format_timer_schedule_lines_handles_unix_timestamps_deterministically() {
    let timer = SystemdTimerInfo {
        next_unix_usec: Some(SAMPLE_UNIX_USEC),
        left_usec: Some(45 * USEC_PER_SEC),
        last_unix_usec: Some(SAMPLE_UNIX_USEC),
        passed_usec: Some(2 * 3_600 * USEC_PER_SEC),
        ..make_timer(TimerScope::System)
    };

    // Assert exact timezone-independent shape without calling `env::set_var`.
    let (next_zh, last_zh) = format_timer_schedule_lines(&timer, UiLocale::ZhCn);
    let next_zh_dt = next_zh
        .strip_prefix("下次运行：")
        .and_then(|s| s.strip_suffix("（45秒后）"))
        .expect("ZhCn next format");
    assert!(is_formatted_local_datetime(next_zh_dt), "dt={next_zh_dt:?}");
    let last_zh_dt = last_zh
        .strip_prefix("上次触发：")
        .and_then(|s| s.strip_suffix("（2小时前）"))
        .expect("ZhCn last format");
    assert!(is_formatted_local_datetime(last_zh_dt), "dt={last_zh_dt:?}");
    assert_clean_single_line_copy(UiLocale::ZhCn, &next_zh);
    assert_clean_single_line_copy(UiLocale::ZhCn, &last_zh);

    let (next_en, last_en) = format_timer_schedule_lines(&timer, UiLocale::EnUs);
    let next_en_dt = next_en
        .strip_prefix("Next: ")
        .and_then(|s| s.strip_suffix(" (in 45s)"))
        .expect("EnUs next format");
    assert!(is_formatted_local_datetime(next_en_dt), "dt={next_en_dt:?}");
    let last_en_dt = last_en
        .strip_prefix("Last: ")
        .and_then(|s| s.strip_suffix(" (2h ago)"))
        .expect("EnUs last format");
    assert!(is_formatted_local_datetime(last_en_dt), "dt={last_en_dt:?}");
    assert_clean_single_line_copy(UiLocale::EnUs, &next_en);
    assert_clean_single_line_copy(UiLocale::EnUs, &last_en);

    // Timestamp without `rel_usec` preserves sanitized `left_text` / `passed_text` even when
    // `unix_usec.is_some()`.
    let no_rel = SystemdTimerInfo {
        left_usec: None,
        passed_usec: None,
        left_text: Some("in 5m".into()),
        passed_text: Some("2h ago".into()),
        ..timer
    };
    let (nr_next_en, nr_last_en) = format_timer_schedule_lines(&no_rel, UiLocale::EnUs);
    let nr_next_dt = nr_next_en
        .strip_prefix("Next: ")
        .and_then(|s| s.strip_suffix(" (in 5m)"))
        .expect("EnUs next with raw_rel");
    let nr_last_dt = nr_last_en
        .strip_prefix("Last: ")
        .and_then(|s| s.strip_suffix(" (2h ago)"))
        .expect("EnUs last with raw_rel");
    assert!(is_formatted_local_datetime(nr_next_dt));
    assert!(is_formatted_local_datetime(nr_last_dt));

    let (nr_next_zh, nr_last_zh) = format_timer_schedule_lines(&no_rel, UiLocale::ZhCn);
    let nr_next_zh_dt = nr_next_zh
        .strip_prefix("下次运行：")
        .and_then(|s| s.strip_suffix("（in 5m）"))
        .expect("ZhCn next with raw_rel");
    let nr_last_zh_dt = nr_last_zh
        .strip_prefix("上次触发：")
        .and_then(|s| s.strip_suffix("（2h ago）"))
        .expect("ZhCn last with raw_rel");
    assert!(is_formatted_local_datetime(nr_next_zh_dt));
    assert!(is_formatted_local_datetime(nr_last_zh_dt));

    // Timestamp with neither `rel_usec` nor visible `raw_rel` omits parenthetical suffix.
    let no_rel_at_all = SystemdTimerInfo {
        left_usec: None,
        passed_usec: None,
        left_text: Some("  \u{202E}\x07\n  ".into()),
        passed_text: None,
        ..no_rel
    };
    let (nra_next_en, nra_last_en) = format_timer_schedule_lines(&no_rel_at_all, UiLocale::EnUs);
    assert!(is_formatted_local_datetime(
        nra_next_en.strip_prefix("Next: ").expect("EnUs next")
    ));
    assert!(is_formatted_local_datetime(
        nra_last_en.strip_prefix("Last: ").expect("EnUs last")
    ));

    // Huge `unix_usec` out of GLib DateTime range falls back to `next_text` without panicking
    // and preserves sanitized `left_text`.
    let overflow_ts = SystemdTimerInfo {
        next_unix_usec: Some(u64::MAX),
        left_usec: None,
        next_text: Some("Mon 2026-12-28 00:00:00".into()),
        left_text: Some("3 days left".into()),
        last_unix_usec: Some(0),
        passed_usec: None,
        ..make_timer(TimerScope::User)
    };
    let (ov_next_en, ov_last_en) = format_timer_schedule_lines(&overflow_ts, UiLocale::EnUs);
    assert_eq!(ov_next_en, "Next: Mon 2026-12-28 00:00:00 (3 days left)");
    assert_no_control_or_bidi(&ov_next_en);
    assert_no_control_or_bidi(&ov_last_en);
    assert!(ov_last_en.starts_with("Last: "));
}

#[test]
fn has_target_unit_rejects_empty_whitespace_and_invisible_only() {
    let all_17: String = ALL_17_BIDI_CHARS.iter().collect();
    for blank in [
        "",
        "   ",
        "\t\r\n\u{000B}\u{000C}\u{0085}\u{00A0}\u{3000}",
        "\0\x07\x1b\x7f",
        all_17.as_str(),
        " \u{202E}\u{200B}\x07\n ",
    ] {
        assert!(!has_target_unit(blank), "expected false for {blank:?}");
    }
    assert!(has_target_unit("fstrim.service"));
    assert!(has_target_unit("  fstrim.service  "));
}

#[test]
fn format_timer_schedule_lines_sanitizes_malformed_text_and_truncates_schedule_fields() {
    let all_17: String = ALL_17_BIDI_CHARS.iter().collect();

    // Malformed text fields have controls/bidi stripped and whitespace collapsed.
    let hostile = SystemdTimerInfo {
        next_text: Some(format!("  \u{202E}Mon\r\n2026-12-28{all_17}\x07  ")),
        left_text: Some(format!("\t3d\x1bleft{all_17}\u{0085}now")),
        last_text: Some(format!("\x00Sun\n2026-12-27{all_17}")),
        passed_text: Some(format!(" \r\n\t{all_17}\x07\x7f ")),
        ..make_timer(TimerScope::System)
    };
    let (next_en, last_en) = format_timer_schedule_lines(&hostile, UiLocale::EnUs);
    assert_eq!(next_en, "Next: Mon 2026-12-28 (3dleft now)");
    assert_eq!(last_en, "Last: Sun 2026-12-27");
    assert_no_control_or_bidi(&next_en);
    assert_no_control_or_bidi(&last_en);

    // Noise-only absolute text falls back to unscheduled / never.
    let noise_only = SystemdTimerInfo {
        next_text: Some(format!(" \r\n\t{all_17}\x00\x1b ")),
        left_text: Some("3 days left".into()),
        last_text: Some(all_17.clone()),
        passed_text: Some("1 hour ago".into()),
        ..make_timer(TimerScope::System)
    };
    let (n_next_zh, n_last_zh) = format_timer_schedule_lines(&noise_only, UiLocale::ZhCn);
    assert_eq!(n_next_zh, "下次运行：未排程");
    assert_eq!(n_last_zh, "上次触发：尚无记录");

    // Overlong raw schedule text is bounded to `MAX_TIMER_SCHEDULE_CHARS` (96 scalars).
    let overlong_abs = "schedule-".repeat(20);
    let overlong_rel = "残".repeat(MAX_TIMER_SCHEDULE_CHARS + 30);
    let overlong = SystemdTimerInfo {
        next_text: Some(overlong_abs),
        left_text: Some(overlong_rel),
        ..make_timer(TimerScope::System)
    };
    let (ol_next_zh, _) = format_timer_schedule_lines(&overlong, UiLocale::ZhCn);
    let inner = ol_next_zh
        .strip_prefix("下次运行：")
        .expect("ZhCn next prefix");
    let (abs_part, rel_part) = inner.split_once('（').expect("rel paren");
    let rel_part = rel_part.strip_suffix('）').expect("closing paren");
    assert_eq!(abs_part.chars().count(), MAX_TIMER_SCHEDULE_CHARS);
    assert_eq!(rel_part.chars().count(), MAX_TIMER_SCHEDULE_CHARS);
    assert!(abs_part.ends_with('…'));
    assert!(rel_part.ends_with('…'));
    assert_no_control_or_bidi(&ol_next_zh);
}

#[test]
fn format_timer_schedule_lines_handles_unscheduled_and_both_scopes() {
    for scope in [TimerScope::System, TimerScope::User] {
        let timer = make_timer(scope);
        let (next_zh, last_zh) = format_timer_schedule_lines(&timer, UiLocale::ZhCn);
        assert_eq!(next_zh, "下次运行：未排程");
        assert_eq!(last_zh, "上次触发：尚无记录");
        assert_clean_single_line_copy(UiLocale::ZhCn, &next_zh);
        assert_clean_single_line_copy(UiLocale::ZhCn, &last_zh);

        let (next_en, last_en) = format_timer_schedule_lines(&timer, UiLocale::EnUs);
        assert_eq!(next_en, "Next: Not scheduled");
        assert_eq!(last_en, "Last: Never");
        assert_clean_single_line_copy(UiLocale::EnUs, &next_en);
        assert_clean_single_line_copy(UiLocale::EnUs, &last_en);
    }

    // Text-only scheduled entry in both locales.
    let text_timer = SystemdTimerInfo {
        next_text: Some("Mon 2026-12-28 00:00:00".into()),
        left_text: Some("3 days left".into()),
        last_text: Some("Mon 2026-12-21 00:00:00".into()),
        passed_text: Some("4 days ago".into()),
        ..make_timer(TimerScope::System)
    };
    let (next_en, last_en) = format_timer_schedule_lines(&text_timer, UiLocale::EnUs);
    assert_eq!(next_en, "Next: Mon 2026-12-28 00:00:00 (3 days left)");
    assert_eq!(last_en, "Last: Mon 2026-12-21 00:00:00 (4 days ago)");
    let (next_zh, last_zh) = format_timer_schedule_lines(&text_timer, UiLocale::ZhCn);
    assert_eq!(next_zh, "下次运行：Mon 2026-12-28 00:00:00（3 days left）");
    assert_eq!(last_zh, "上次触发：Mon 2026-12-21 00:00:00（4 days ago）");
}
