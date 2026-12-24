//! Pure single-language badge, duration, and schedule formatters for `timers_panel`.
//!
//! - **Owns**: [`format_timer_count_badge`], [`format_timer_duration_localized`],
//!   `format_local_datetime`, and [`format_timer_schedule_lines`].
//! - **Does NOT own**: GTK row construction (`rows.rs`) or timer actions.

use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::SystemdTimerInfo;

pub(super) fn format_timer_count_badge(count: usize, locale: UiLocale) -> String {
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

pub(super) fn format_timer_schedule_lines(
    timer: &SystemdTimerInfo,
    locale: UiLocale,
) -> (String, String) {
    let next_str = match (timer.next_unix_usec, timer.left_usec, &timer.next_text, &timer.left_text) {
        (Some(next_u), left_opt, _, _) => {
            let dt = format_local_datetime(next_u)
                .or_else(|| timer.next_text.clone())
                .unwrap_or_default();
            match (left_opt, locale) {
                (Some(lu), UiLocale::ZhCn) => {
                    let dur = format_timer_duration_localized(lu, locale);
                    format!("下次运行：{dt}（{dur}后）")
                }
                (Some(lu), UiLocale::EnUs) => {
                    let dur = format_timer_duration_localized(lu, locale);
                    format!("Next: {dt} (in {dur})")
                }
                (None, UiLocale::ZhCn) => format!("下次运行：{dt}"),
                (None, UiLocale::EnUs) => format!("Next: {dt}"),
            }
        }
        (None, _, Some(nt), Some(lt)) => match locale {
            UiLocale::ZhCn => format!("下次运行：{nt}（{lt}）"),
            UiLocale::EnUs => format!("Next: {nt} ({lt})"),
        },
        (None, _, Some(nt), None) => match locale {
            UiLocale::ZhCn => format!("下次运行：{nt}"),
            UiLocale::EnUs => format!("Next: {nt}"),
        },
        (None, _, None, _) => tr(locale, "下次运行：未排程", "Next: Not scheduled").to_string(),
    };

    let last_str = match (timer.last_unix_usec, timer.passed_usec, &timer.last_text, &timer.passed_text) {
        (Some(last_u), passed_opt, _, _) => {
            let dt = format_local_datetime(last_u)
                .or_else(|| timer.last_text.clone())
                .unwrap_or_default();
            match (passed_opt, locale) {
                (Some(pu), UiLocale::ZhCn) => {
                    let dur = format_timer_duration_localized(pu, locale);
                    format!("上次触发：{dt}（{dur}前）")
                }
                (Some(pu), UiLocale::EnUs) => {
                    let dur = format_timer_duration_localized(pu, locale);
                    format!("Last: {dt} ({dur} ago)")
                }
                (None, UiLocale::ZhCn) => format!("上次触发：{dt}"),
                (None, UiLocale::EnUs) => format!("Last: {dt}"),
            }
        }
        (None, _, Some(lt), Some(pt)) => match locale {
            UiLocale::ZhCn => format!("上次触发：{lt}（{pt}）"),
            UiLocale::EnUs => format!("Last: {lt} ({pt})"),
        },
        (None, _, Some(lt), None) => match locale {
            UiLocale::ZhCn => format!("上次触发：{lt}"),
            UiLocale::EnUs => format!("Last: {lt}"),
        },
        (None, _, None, _) => tr(locale, "上次触发：尚无记录", "Last: Never").to_string(),
    };

    (next_str, last_str)
}
