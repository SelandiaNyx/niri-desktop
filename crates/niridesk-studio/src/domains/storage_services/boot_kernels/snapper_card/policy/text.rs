//! Bilingual wording for retention, timers and policy review. Only translated
//! field names and checked numeric values are shown, never native CLI output.
use super::*;
use niridesk_sys::system_ops::config_manager::snapper_time::Schedule;
use snapper_policy::{Cadence, Kind, Timers};

pub(super) fn label(loc: UiLocale, field: Field) -> &'static str {
    use Field::*;
    match field {
        Automatic => tr(loc, "自动创建快照", "Create snapshots automatically"),
        PruneTimeline => tr(loc, "自动清理时间线快照", "Clean up timeline snapshots"),
        Hourly => tr(loc, "按小时保留", "Hourly copies"),
        Daily => tr(loc, "按天保留", "Daily copies"),
        Weekly => tr(loc, "按周保留", "Weekly copies"),
        Monthly => tr(loc, "按月保留", "Monthly copies"),
        Quarterly => tr(loc, "按季度保留", "Quarterly copies"),
        Yearly => tr(loc, "按年保留", "Yearly copies"),
        TimelineAge => tr(loc, "时间线最短保护期", "Minimum timeline age"),
        PruneNumber => tr(loc, "按数量自动清理", "Clean up by count"),
        Regular => tr(loc, "普通快照保留数", "Regular snapshots to keep"),
        Important => tr(loc, "重要快照保留数", "Important snapshots to keep"),
        NumberAge => tr(loc, "数量清理最短保护期", "Minimum age for count cleanup"),
        PruneEmpty => tr(
            loc,
            "清理内容相同的前后快照对",
            "Remove identical before/after pairs",
        ),
        EmptyAge => tr(loc, "快照对最短保护期", "Minimum age for identical pairs"),
    }
}

pub(super) fn duration_units(loc: UiLocale) -> [&'static str; 4] {
    [
        tr(loc, "秒", "Seconds"),
        tr(loc, "分钟", "Minutes"),
        tr(loc, "小时", "Hours"),
        tr(loc, "天", "Days"),
    ]
}
pub(super) const FACTORS: [u32; 4] = [1, 60, 3600, 86400];

pub(super) fn split_age(n: u32) -> (u32, usize) {
    if n == 0 {
        return (0, 0);
    }
    let unit = FACTORS
        .iter()
        .rposition(|factor| n.is_multiple_of(*factor))
        .unwrap_or(0);
    (n / FACTORS[unit], unit)
}

fn value(loc: UiLocale, field: Field, v: &str) -> String {
    match field.kind() {
        Kind::Switch => match v {
            "yes" => tr(loc, "开", "On"),
            _ => tr(loc, "关", "Off"),
        }
        .into(),
        Kind::Seconds => {
            let (value, unit) = split_age(v.parse().unwrap_or(0));
            let suffix = match unit {
                1 => tr(loc, "分钟", "min"),
                2 => tr(loc, "小时", "h"),
                3 => tr(loc, "天", "d"),
                _ => tr(loc, "秒", "s"),
            };
            format!("{value} {suffix}")
        }
        Kind::Count => v.into(),
    }
}

pub(super) fn changes(loc: UiLocale, plan: &Plan) -> String {
    plan.changes()
        .map(|(field, old, new)| {
            format!(
                "{}   {} → {}",
                label(loc, field),
                value(loc, field, old),
                value(loc, field, new)
            )
        })
        .collect::<Vec<_>>()
        .join("\n")
}

pub(in super::super) fn weekdays(loc: UiLocale) -> [&'static str; 7] {
    [
        tr(loc, "星期一", "Monday"),
        tr(loc, "星期二", "Tuesday"),
        tr(loc, "星期三", "Wednesday"),
        tr(loc, "星期四", "Thursday"),
        tr(loc, "星期五", "Friday"),
        tr(loc, "星期六", "Saturday"),
        tr(loc, "星期日", "Sunday"),
    ]
}

pub(in super::super) fn clock(loc: UiLocale, value: Schedule) -> String {
    match value {
        Schedule::Default => tr(
            loc,
            "系统默认（每小时整点）",
            "System default (top of each hour)",
        )
        .into(),
        Schedule::Hourly { minute } => match loc {
            UiLocale::ZhCn => format!("每小时 {minute:02} 分"),
            UiLocale::EnUs => format!("Hourly at :{minute:02}"),
        },
        Schedule::Daily { hour, minute } => {
            format!("{} {hour:02}:{minute:02}", tr(loc, "每天", "Daily"))
        }
        Schedule::Weekly {
            weekday,
            hour,
            minute,
        } => {
            format!("{} {hour:02}:{minute:02}", weekdays(loc)[weekday as usize])
        }
    }
}

fn cadence(loc: UiLocale, frequency: Cadence) -> String {
    match frequency {
        Cadence::Unknown => tr(loc, "无法核实", "Unknown").into(),
        Cadence::Stopped => tr(loc, "未运行", "Not running").into(),
        Cadence::Hourly => tr(loc, "每小时整点", "At the top of each hour").into(),
        Cadence::Calendar(schedule) => clock(loc, schedule),
        Cadence::Custom => tr(loc, "自定义计划", "Custom schedule").into(),
        Cadence::IntervalMinutes(n) => format!("{n} {}", tr(loc, "分钟间隔", "min interval")),
    }
}

pub(in super::super) fn schedule(loc: UiLocale, timers: &Timers) -> String {
    let mut text = format!(
        "{} · {}    {} · {}",
        tr(loc, "当前创建计划", "Current creation timer"),
        cadence(loc, timers.timeline),
        tr(loc, "当前清理计划", "Current cleanup timer"),
        cadence(loc, timers.cleanup)
    );
    if let Some(date) = timers
        .next_timeline_unix
        .and_then(|t| gtk4::glib::DateTime::from_unix_local(t).ok())
        .and_then(|t| t.format("%Y-%m-%d %H:%M").ok())
    {
        text.push_str(&format!(
            "\n{} · {date}",
            tr(
                loc,
                "下次共享触发时间（预计）",
                "Next shared trigger (estimate)"
            )
        ));
    }
    text
}

pub(super) fn issue(loc: UiLocale, error: Issue) -> String {
    use Issue::*;
    match error {
        Invalid(field)=>return format!("{} · {}",label(loc,field),tr(loc,"请检查数值和范围。","Check this value or range.")),
        Missing=>tr(loc,"没有可用的系统快照工具。","No trusted snapshot tool is available."),
        Unavailable=>tr(loc,"无法读取快照设置。请重新读取快照。","Snapshot settings are unavailable. Reload snapshots."),
        Unsupported=>tr(loc,"当前卷没有可安全编辑的快照设置。","No supported settings can be safely edited on this volume."),
        Unchanged=>tr(loc,"没有更改。","No changes."),
        Changed=>tr(loc,"设置、子卷或撤销记录已变化，或确认已过期。请重新读取快照。","Settings, volume or undo record changed, or the review expired. Reload snapshots."),
        Backup=>tr(loc,"无法核实私有备份，未写入系统设置。请重新读取快照。","Could not verify the private backup. No system settings were written. Reload snapshots."),
        Cancelled=>tr(loc,"已取消授权。","Authorization cancelled."),
        Denied=>tr(loc,"无法取得管理员授权。","Administrator authorization was unavailable."),
        Unconfirmed=>tr(loc,"无法核实修改结果。设置可能已经改变，请重新读取快照后再操作。","The result could not be verified. Settings may have changed. Reload snapshots before continuing."),
        Receipt=>tr(loc,"系统设置已变更，但未能核实撤销记录。请重新读取快照。","System settings changed but the undo record could not be verified. Reload snapshots."),
    }.into()
}
