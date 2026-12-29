//! Pure single-language badge, duration, sanitization, and schedule formatters for `timers_panel`.
//!
//! - **Owns**: [`MAX_TIMER_UNIT_CHARS`], [`MAX_TIMER_ERROR_CHARS`], [`sanitize_timer_text`],
//!   [`format_timer_count_badge`], [`format_timer_duration_localized`], `format_local_datetime`,
//!   and [`format_timer_schedule_lines`].
//! - **Does NOT own**: GTK row construction (`rows.rs`) or timer actions.

use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::SystemdTimerInfo;

pub(super) const MAX_TIMER_UNIT_CHARS: usize = 128;
pub(super) const MAX_TIMER_ERROR_CHARS: usize = 160;
const MAX_TIMER_SCHEDULE_CHARS: usize = 96;

pub(super) use crate::domains::sanitize::sanitize_single_line as sanitize_timer_text;

pub(in crate::domains::storage_services) fn format_timer_count_badge(
    count: usize,
    locale: UiLocale,
) -> String {
    match locale {
        UiLocale::ZhCn => format!("{count} 个定时任务"),
        UiLocale::EnUs => format!("{count} Timers"),
    }
}

pub(super) fn format_timer_duration_localized(usec: u64, locale: UiLocale) -> String {
    let total_secs = usec / 1_000_000;
    if total_secs == 0 {
        return match locale {
            UiLocale::ZhCn => "不足 1秒".to_string(),
            UiLocale::EnUs => "<1s".to_string(),
        };
    }
    if total_secs < 60 {
        return match locale {
            UiLocale::ZhCn => format!("{total_secs}秒"),
            UiLocale::EnUs => format!("{total_secs}s"),
        };
    }
    let mins = total_secs / 60;
    let secs = total_secs % 60;
    if mins < 60 {
        return match (locale, secs > 0) {
            (UiLocale::ZhCn, true) => format!("{mins}分 {secs}秒"),
            (UiLocale::ZhCn, false) => format!("{mins}分钟"),
            (UiLocale::EnUs, true) => format!("{mins}m {secs}s"),
            (UiLocale::EnUs, false) => format!("{mins}m"),
        };
    }
    let hours = mins / 60;
    let rem_mins = mins % 60;
    if hours < 24 {
        return match (locale, rem_mins > 0) {
            (UiLocale::ZhCn, true) => format!("{hours}小时 {rem_mins}分"),
            (UiLocale::ZhCn, false) => format!("{hours}小时"),
            (UiLocale::EnUs, true) => format!("{hours}h {rem_mins}m"),
            (UiLocale::EnUs, false) => format!("{hours}h"),
        };
    }
    let days = hours / 24;
    let rem_hours = hours % 24;
    match (locale, rem_hours > 0) {
        (UiLocale::ZhCn, true) => format!("{days}天 {rem_hours}小时"),
        (UiLocale::ZhCn, false) => format!("{days}天"),
        (UiLocale::EnUs, true) => format!("{days}d {rem_hours}h"),
        (UiLocale::EnUs, false) => format!("{days}d"),
    }
}

fn format_local_datetime(unix_usec: u64) -> Option<String> {
    let secs = i64::try_from(unix_usec / 1_000_000).ok()?;
    glib::DateTime::from_unix_local(secs)
        .and_then(|dt| dt.format("%Y-%m-%d %H:%M:%S"))
        .ok()
        .map(|g| g.to_string())
}

fn format_schedule_entry(
    unix_usec: Option<u64>,
    rel_usec: Option<u64>,
    raw_abs: Option<&str>,
    raw_rel: Option<&str>,
    is_next: bool,
    locale: UiLocale,
) -> String {
    let dt_opt = unix_usec.and_then(format_local_datetime).or_else(|| {
        raw_abs
            .map(|s| sanitize_timer_text(s, MAX_TIMER_SCHEDULE_CHARS))
            .filter(|s| !s.is_empty())
    });
    let rel_clean = raw_rel
        .map(|s| sanitize_timer_text(s, MAX_TIMER_SCHEDULE_CHARS))
        .filter(|s| !s.is_empty());

    match (dt_opt, rel_usec, rel_clean) {
        (Some(dt), Some(ru), _) => {
            let dur = format_timer_duration_localized(ru, locale);
            match (is_next, locale) {
                (true, UiLocale::ZhCn) => format!("下次运行：{dt}（{dur}后）"),
                (true, UiLocale::EnUs) => format!("Next: {dt} (in {dur})"),
                (false, UiLocale::ZhCn) => format!("上次触发：{dt}（{dur}前）"),
                (false, UiLocale::EnUs) => format!("Last: {dt} ({dur} ago)"),
            }
        }
        (Some(dt), None, Some(rt)) => match (is_next, locale) {
            (true, UiLocale::ZhCn) => format!("下次运行：{dt}（{rt}）"),
            (true, UiLocale::EnUs) => format!("Next: {dt} ({rt})"),
            (false, UiLocale::ZhCn) => format!("上次触发：{dt}（{rt}）"),
            (false, UiLocale::EnUs) => format!("Last: {dt} ({rt})"),
        },
        (Some(dt), None, None) => match (is_next, locale) {
            (true, UiLocale::ZhCn) => format!("下次运行：{dt}"),
            (true, UiLocale::EnUs) => format!("Next: {dt}"),
            (false, UiLocale::ZhCn) => format!("上次触发：{dt}"),
            (false, UiLocale::EnUs) => format!("Last: {dt}"),
        },
        (None, _, _) if is_next => {
            tr(locale, "下次运行：未排程", "Next: Not scheduled").to_string()
        }
        (None, _, _) => tr(locale, "上次触发：尚无记录", "Last: Never").to_string(),
    }
}

pub(super) fn format_timer_schedule_lines(
    timer: &SystemdTimerInfo,
    locale: UiLocale,
) -> (String, String) {
    let next_str = format_schedule_entry(
        timer.next_unix_usec,
        timer.left_usec,
        timer.next_text.as_deref(),
        timer.left_text.as_deref(),
        true,
        locale,
    );
    let last_str = format_schedule_entry(
        timer.last_unix_usec,
        timer.passed_usec,
        timer.last_text.as_deref(),
        timer.passed_text.as_deref(),
        false,
        locale,
    );
    (next_str, last_str)
}
