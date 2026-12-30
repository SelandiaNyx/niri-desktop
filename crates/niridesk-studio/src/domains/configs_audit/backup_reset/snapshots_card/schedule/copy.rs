//! Localized human-time summaries for the schedule editor. Only formatted
//! numbers and local dates are displayed, no filenames or raw configuration.

use super::State;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{SnapshotFrequency as Mode, SnapshotSchedule};

pub(super) fn frequency(l: UiLocale, mode: Mode) -> &'static str {
    match mode {
        Mode::Disabled => tr(l, "关闭", "Off"),
        Mode::Hourly => tr(l, "每小时", "Hourly"),
        Mode::Daily => tr(l, "每天", "Daily"),
        Mode::Weekly => tr(l, "每周", "Weekly"),
    }
}

pub(super) fn weekdays(l: UiLocale) -> [&'static str; 7] {
    [
        tr(l, "星期一", "Monday"),
        tr(l, "星期二", "Tuesday"),
        tr(l, "星期三", "Wednesday"),
        tr(l, "星期四", "Thursday"),
        tr(l, "星期五", "Friday"),
        tr(l, "星期六", "Saturday"),
        tr(l, "星期日", "Sunday"),
    ]
}

pub(super) fn retention(l: UiLocale) -> &'static str {
    tr(
        l,
        "下次检查时将永久删除超出数量或天数的计划快照，至少保留最新一份。手动快照、恢复前的备份和“已删除”中的记录不受影响。",
        "At the next check, scheduled copies over either limit are permanently deleted. The newest copy, manual snapshots, backups made before a restore and items in Deleted are kept.",
    )
}

pub(super) fn review(l: UiLocale, plan: SnapshotSchedule) -> String {
    if !plan.enabled() {
        return tr(
            l,
            "停止自动备份和清理，保留全部已有快照。",
            "Stop automatic backups and cleanup. All existing snapshots will be kept.",
        )
        .to_string();
    }
    let hour = plan.hour;
    let min = plan.minute;
    let count = plan.keep;
    let days = plan.max_days;
    let day = weekdays(l)[usize::from(plan.weekday - 1)];
    let when = match plan.frequency {
        Mode::Hourly if l.is_zh() => format!("每小时第 {min:02} 分钟"),
        Mode::Hourly => format!("Every hour at minute {min:02}"),
        Mode::Weekly => format!("{day} {hour:02}:{min:02}"),
        _ => format!("{} {hour:02}:{min:02}", frequency(l, plan.frequency)),
    };
    let keep = if l.is_zh() {
        format!("最多 {count} 份")
    } else {
        format!("Keep up to {count}")
    };
    let age = match (days, l.is_zh()) {
        (0, _) => tr(l, "不限天数", "No age limit").to_owned(),
        (_, true) => format!("最多 {days} 天"),
        _ => format!("Up to {days} days"),
    };
    let changed = if plan.changes_only {
        tr(l, "只备份有变化的配置", "Back up changes only")
    } else {
        tr(l, "每次都创建快照", "Create a snapshot every time")
    };
    let note = tr(
        l,
        "备份保存在本机，可能包含敏感配置。撤销设置无法找回已清理的内容。",
        "Local backups may contain sensitive settings. Undoing the schedule cannot recover deleted copies.",
    );
    format!(
        "{when} · {changed}\n{keep} · {age}\n\n{}\n\n{note}",
        retention(l)
    )
}

fn date(seconds: i64) -> String {
    glib::DateTime::from_unix_local(seconds)
        .ok()
        .and_then(|t| t.format("%Y-%m-%d %H:%M").ok())
        .map(|s| s.to_string())
        .unwrap_or_else(|| "—".into())
}

pub(super) fn status(l: UiLocale, state: &State) -> String {
    let next = match &state.next {
        Ok(Some(time)) => format!("{} {}", tr(l, "下次检查", "Next check"), date(*time)),
        _ => tr(l, "无法确定下次检查时间", "Next check unavailable").to_owned(),
    };
    let last = match &state.last {
        Ok(Some((at, saved))) => format!(
            "{} {}",
            if *saved {
                tr(l, "上次已备份", "Last saved")
            } else {
                tr(l, "上次检查无变化", "Last checked, unchanged")
            },
            date(*at)
        ),
        Ok(None) => tr(l, "尚无执行记录", "No checks recorded yet").to_owned(),
        Err(_) => tr(l, "无法读取上次记录", "Last check unavailable").to_owned(),
    };
    format!("{next} · {last}")
}
