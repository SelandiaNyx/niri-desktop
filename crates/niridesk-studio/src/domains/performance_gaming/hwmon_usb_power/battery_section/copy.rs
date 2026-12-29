//! Charge-limit copy. Preserve the distinction between current capacity,
//! the driver's stop threshold and an old boot-time preference. Never
//! promise the same firmware behavior across vendors or reboots.

use super::{Battery, Issue, Legacy, UiLocale, tr};
use niridesk_sys::hardware_control::charge::{Block, Mode};

pub(super) fn problem(loc: UiLocale, issue: Issue) -> &'static str {
    match issue {
        Issue::Unavailable => tr(
            loc,
            "无法读取系统电池列表。",
            "The system battery list is unavailable.",
        ),
        Issue::Blocked(Block::Unsupported) => tr(
            loc,
            "驱动没有提供充电上限。",
            "The driver does not expose a charge limit.",
        ),
        Issue::Blocked(Block::LegacyOnly) => tr(
            loc,
            "驱动仅提供兼容接口，只能查看。",
            "Only the compatibility interface is available. View only.",
        ),
        Issue::Blocked(Block::Multiple) => tr(
            loc,
            "存在多块系统电池，无法保证控制器只修改其中一块。",
            "Multiple batteries detected. Their controllers might share a limit.",
        ),
        Issue::Blocked(Block::ReadOnly) => tr(
            loc,
            "驱动的充电上限只读。",
            "The driver exposes a read-only limit.",
        ),
        Issue::Blocked(Block::Unverified) => tr(
            loc,
            "无法核实电池身份、充电模式或限值，只能查看。",
            "Battery identity, mode or limit unverified. View only.",
        ),
        Issue::Blocked(Block::OtherMode) => tr(
            loc,
            "当前充电模式可能覆盖上限，不会切换模式。",
            "The current charge mode may override limits. It will not be changed.",
        ),
        Issue::Blocked(Block::Inconsistent) => tr(
            loc,
            "阈值缺失、冲突或无法安全恢复。",
            "Thresholds are missing, conflicting or unsafe to restore.",
        ),
        Issue::NoHelper => tr(
            loc,
            "授权助手不可用，只能查看。",
            "Authorization helper unavailable. View only.",
        ),
        Issue::NoSession => tr(
            loc,
            "无法核实撤销记录，只能查看。",
            "Undo storage could not be verified. View only.",
        ),
        Issue::InvalidSelection => tr(
            loc,
            "上限不适用或无法撤销，请重新检查。",
            "Limit or undo unavailable. Check the battery again.",
        ),
        Issue::Changed => tr(
            loc,
            "电池或设置已变化，请核对最新读数。",
            "Battery or settings changed. Review the latest readings.",
        ),
        Issue::Cancelled => tr(loc, "已取消授权。", "Authorization cancelled."),
        Issue::Denied => tr(
            loc,
            "未获授权或无法执行助手。",
            "Authorization failed or the helper could not run.",
        ),
        Issue::Unconfirmed => tr(
            loc,
            "无法核实更改。驱动可能将上限取整，或其他工具已更改设置。请先核对最新读数。",
            "Change unverified. The driver may round limits or another tool may have changed them. Review the latest readings before retrying.",
        ),
    }
}

pub(super) fn legacy(loc: UiLocale, history: &Legacy) -> Option<String> {
    match history {
        Legacy::None => None,
        Legacy::Unknown => Some(
            tr(
                loc,
                "无法核实开机限充规则。它可能覆盖当前上限，本次不会修改。",
                "Boot rule unverified. It may override this limit and will be left alone.",
            )
            .into(),
        ),
        Legacy::Rule { name, end } => Some(format!(
            "{} · {name} · {end}%\n{}",
            tr(loc, "已有开机限充规则", "Existing boot limit"),
            tr(
                loc,
                "规则只按电池名称匹配，重启后可能覆盖设置或影响同名替换电池。本次不会修改规则。",
                "This rule uses the battery name alone. On boot it may override this setting or affect a replacement with the same name. The rule will remain unchanged."
            )
        )),
    }
}

fn pct(loc: UiLocale, n: Option<u8>) -> String {
    n.map(|v| format!("{v}%"))
        .unwrap_or_else(|| tr(loc, "未知", "Unknown").into())
}

pub(super) fn title(loc: UiLocale, battery: &Battery) -> String {
    format!(
        "{} · {} {} · {} {}",
        battery.name,
        tr(loc, "电量", "Charge"),
        pct(loc, battery.capacity),
        tr(loc, "当前上限", "Current limit"),
        pct(loc, battery.end)
    )
}

pub(super) fn detail(loc: UiLocale, battery: &Battery, readonly: bool) -> String {
    let mut parts = Vec::new();
    if let Some(start) = battery.start {
        parts.push(format!(
            "{} {start}%",
            tr(loc, "充电起点", "Start threshold")
        ));
    }
    if battery.mode == Mode::Custom {
        parts.push(tr(loc, "自定义充电", "Custom charging").into());
    }
    if let Err(issue) = &battery.action {
        parts.push(problem(loc, *issue).into());
    } else if readonly {
        parts.push(tr(loc, "只读模式", "Read-only mode").into());
    } else {
        parts.push(
            tr(
                loc,
                "仅调整上限，不修改充电起点或模式。",
                "Only the stop limit changes. Start threshold and mode stay intact.",
            )
            .into(),
        );
    }
    parts.join(" · ")
}

pub(super) fn confirm(
    loc: UiLocale,
    name: &str,
    current: u8,
    desired: u8,
    legacy_rule: bool,
) -> String {
    let mut body = format!(
        "{name} · {current}% → {desired}%\n\n{}",
        tr(
            loc,
            "现在调整这一电池接口的充电上限。降低上限可能缩短续航。固件可能记住设置，也可能将数值取整。只在当前会话、电池和设置仍匹配时可撤销。",
            "Change this battery’s charge limit now. A lower limit may reduce runtime. Firmware may remember the limit or round its value. Undo requires the same session, battery and setting."
        )
    );
    body.push_str("\n\n");
    body.push_str(if legacy_rule {
        tr(loc,"不会修改已有开机规则，该规则可能在下次开机时覆盖上限。","The existing or unverified boot rule stays intact and may override the limit at startup.")
    } else {
        tr(loc,"不添加开机规则。其他电源管理工具可能覆盖上限。","No boot rule will be added. Other power tools may override the limit.")
    });
    body
}
