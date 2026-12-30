//! Display the source, true time budget, parent limits and run lifetime.
//! All technical names and IDs are shown as plain text. No CLI output,
//! engine diagnostics or guessed throughput estimates.

use super::*;

pub(super) fn lifetime(loc: UiLocale) -> &'static str {
    tr(
        loc,
        "仅限本次运行。重启或重新创建容器后不会重放。容器管理器可能覆盖更改。",
        "Only for this run. Studio won’t reapply changes after a restart or recreation. The engine may override them.",
    )
}

pub(super) fn problem(loc: UiLocale, reason: Issue) -> &'static str {
    match reason {
        Issue::Unsupported => tr(
            loc,
            "无法核实独立的运行组或内核支持，仅可查看容器。",
            "The runtime group or kernel support could not be verified. This container is view only.",
        ),
        Issue::Denied => tr(
            loc,
            "权限不足或无法确认组内只有此容器，未更改。",
            "Permission or exclusive membership could not be verified. Nothing changed.",
        ),
        Issue::Changed => tr(
            loc,
            "容器、进程、权限或上限已变化。请重新查询并审阅。",
            "The container, tasks, permissions or limits changed. Load containers again to review.",
        ),
        Issue::NoHelper => tr(
            loc,
            "缺少可信授权组件，仅可查看。",
            "A trusted authorization helper is unavailable. View only.",
        ),
        Issue::NoSession => tr(
            loc,
            "无法核实本次会话的撤销记录，未保留更改。",
            "The session’s undo record could not be verified. No change was kept.",
        ),
        Issue::Invalid => tr(
            loc,
            "请选择更小的配额，或当前范围内的部分核心。",
            "Choose a lower quota or a subset of the current cores.",
        ),
        Issue::Cancelled => tr(loc, "已取消，未更改。", "Cancelled without changes."),
        Issue::Unconfirmed => tr(
            loc,
            "无法确认最终限制或撤销记录。请重新检查，不会自动重试。",
            "The final limit or undo record could not be verified. Check again. No automatic retry.",
        ),
    }
}

fn duration(loc: UiLocale, n: u64) -> String {
    if n.is_multiple_of(1000) {
        format!("{} {}", n / 1000, tr(loc, "毫秒", "ms"))
    } else {
        format!("{n} {}", tr(loc, "微秒", "µs"))
    }
}

fn quota(loc: UiLocale, q: Quota) -> String {
    let period = duration(loc, q.period);
    if let Some(us) = q.micros {
        let time = duration(loc, us);
        format!("{time} / {period}")
    } else {
        format!(
            "{} · {} {period}",
            tr(loc, "本层不限", "Unlimited here"),
            tr(loc, "周期", "period")
        )
    }
}

pub(super) fn value(loc: UiLocale, limit: &Limit, period: u64) -> String {
    match limit {
        Limit::Cores(s) if s.is_empty() => tr(loc, "继承上级", "Inherit from parent").into(),
        Limit::Cores(s) => s.to_owned(),
        Limit::Time(micros) => quota(
            loc,
            Quota {
                micros: *micros,
                period,
            },
        ),
    }
}

pub(super) fn description(loc: UiLocale, state: &Reading) -> String {
    let cores = state.effective();
    let time = state
        .quota()
        .map(|q| quota(loc, q))
        .unwrap_or_else(|| tr(loc, "本层不可用", "Unavailable here").to_owned());
    format!(
        "{}  {cores}\n{}  {time}",
        tr(loc, "实际可用核心", "Effective core IDs"),
        tr(loc, "处理器时间 / 周期", "CPU time / period")
    )
}

pub(super) fn details(loc: UiLocale, review: &Review, id: &str) -> String {
    let state = review.state();
    let (p, t) = state.counts();
    let share = state
        .ancestor_cap()
        .map(|q| quota(loc, q))
        .unwrap_or_else(|| tr(loc, "未检测到固定上限", "No fixed cap detected").to_owned());
    let current = match state.configured() {
        Some("") => tr(loc, "继承上级", "Inherit from parent"),
        Some(s) => s,
        None => tr(loc, "本层不可用", "Unavailable here"),
    };
    let labels = [
        (tr(loc, "完整标识", "Full ID"), id),
        (tr(loc, "本次运行组", "Runtime group"), state.path()),
        (tr(loc, "上级可用核心", "Parent core IDs"), state.parent()),
        (tr(loc, "当前核心设置", "Requested core IDs"), current),
        (tr(loc, "上级共享配额", "Shared ancestor cap"), &share),
    ];
    let mut text = format!(
        "{p} {} · {t} {}",
        tr(loc, "个进程", "processes"),
        tr(loc, "个线程", "threads")
    );
    for (name, value) in labels {
        text.push_str(&format!("\n{name}  {value}"));
    }
    text.push('\n');
    text.push_str(tr(loc,"配额限制每个周期内的累计处理器时间。实际可用时间还取决于上级与其他负载。",
        "The quota caps total CPU time per period. Parent limits and other workloads also affect available time."));
    text
}

pub(super) fn before_after(loc: UiLocale, before: &Limit, after: &Limit, period: u64) -> String {
    let title = match before {
        Limit::Cores(_) => tr(loc, "核心范围", "Core IDs"),
        Limit::Time(_) => tr(loc, "累计时间 / 周期", "CPU time / period"),
    };
    format!(
        "{title}\n{} → {}",
        value(loc, before, period),
        value(loc, after, period)
    )
}
