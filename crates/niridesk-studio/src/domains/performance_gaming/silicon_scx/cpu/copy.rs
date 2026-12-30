//! Localized processor scope, values and actionable refusals. No helper
//! stderr, guessed preferences, device count assumptions or path prompts.
//! Unknown driver tokens are confined to designated hardware labels.

use super::super::formatters::{
    localized_epp_label, localized_governor_label_for, sanitize_sysfs_display_token,
};
use super::{Inventory, Issue, Key, Policy, UiLocale, tr};
use niridesk_sys::deep_kernel::cpu_power::{Block, PolicyIssue};

pub(super) fn problem(loc: UiLocale, issue: Issue) -> &'static str {
    match issue {
        Issue::Unsupported => tr(
            loc,
            "内核没有报告可查看的调频策略。",
            "The kernel reported no frequency policies.",
        ),
        Issue::Unavailable => tr(
            loc,
            "无法完整读取处理器状态。请稍后重新检查。",
            "Could not read processor status. Check again shortly.",
        ),
        Issue::NoHelper => tr(
            loc,
            "系统管理组件不可用，只能查看。",
            "The system helper is unavailable. Settings are read-only.",
        ),
        Issue::NoSession => tr(
            loc,
            "无法核对本次登录的撤销记录，只能查看。",
            "The undo record for this login could not be checked. Settings are read-only.",
        ),
        Issue::InvalidSelection => tr(
            loc,
            "驱动不接受这项更改。请重新检查可用选项。",
            "The driver cannot accept this change. Check the available options again.",
        ),
        Issue::Changed => tr(
            loc,
            "设置或管理服务已变化。请重新核对当前值。",
            "Settings or power management changed. Review the current values again.",
        ),
        Issue::Cancelled => tr(loc, "已取消授权。", "Authorization canceled."),
        Issue::Denied => tr(
            loc,
            "未获系统授权。请核对当前值。",
            "Authorization was denied. Check the current values.",
        ),
        Issue::Unconfirmed => tr(
            loc,
            "无法确认完整结果。设置可能已变化，请重新检查。",
            "The result could not be verified. Settings may have changed. Check again.",
        ),
        Issue::Blocked(block) => match block {
            Block::Unverified => tr(
                loc,
                "无法核实所有成员或驱动状态，只能查看。",
                "Membership or driver state could not be verified. Read only.",
            ),
            Block::ReadOnly => tr(
                loc,
                "驱动只允许读取此项。",
                "The driver exposes this setting as read-only.",
            ),
            Block::NoAlternative => tr(
                loc,
                "驱动没有其他可安全使用的选项。",
                "The driver offers no other safe choice.",
            ),
            Block::NoRestore => tr(
                loc,
                "当前值可能无法恢复，已停用更改。",
                "Changes are disabled because the current value might not be recoverable.",
            ),
            Block::CoupledPreference => tr(
                loc,
                "切换调速器可能改写硬件能效偏好，无法保证恢复。",
                "Changing the governor could overwrite a hardware energy preference that cannot be restored reliably.",
            ),
            Block::PerformanceLock => tr(
                loc,
                "性能模式下不更改能效偏好。此处不会切换调速器。",
                "Energy changes are disabled in performance mode. The governor will stay unchanged.",
            ),
            Block::DynamicPreference => tr(
                loc,
                "驱动正在自动调节能效偏好。",
                "The driver is adjusting the energy preference automatically.",
            ),
            Block::ConflictingBoost => tr(
                loc,
                "不同范围的加速设置可能互相覆盖，已停用此开关。",
                "This switch could overwrite other boost settings and is disabled.",
            ),
            Block::BoostGate => tr(
                loc,
                "整机开关限制了本组加速。",
                "Machine-wide settings prevent boost in this group.",
            ),
            Block::MinimumLimit => tr(
                loc,
                "加速设置可能改写最低性能限制，无法保证恢复。",
                "Changing boost could alter the minimum performance limit irreversibly.",
            ),
            Block::Policy(PolicyIssue::Ppd) => tr(
                loc,
                "电源档位服务正在管理此项。请使用电源档位。",
                "The power profile service controls this setting. Use power profiles.",
            ),
            Block::Policy(PolicyIssue::Manager(_)) => tr(
                loc,
                "其他电源管理服务可能正在调整此项。",
                "Another power management service may be adjusting this setting.",
            ),
            Block::Policy(PolicyIssue::Unavailable) => tr(
                loc,
                "无法确认电源管理服务状态，只能查看。",
                "Power management status could not be verified. Read only.",
            ),
        },
    }
}

pub(super) fn title(loc: UiLocale, key: Key) -> &'static str {
    match key {
        Key::Governor(_) => tr(loc, "调速器", "Governor"),
        Key::Preference(_) => tr(loc, "能效偏好", "Energy preference"),
        Key::Boost(_) => tr(loc, "本组加速", "Group boost"),
        Key::GlobalBoost => tr(loc, "整机加速", "Machine-wide boost"),
        Key::NoTurbo => tr(loc, "整机睿频", "Machine-wide turbo"),
    }
}

pub(super) fn value(loc: UiLocale, key: Key, raw: Option<&str>, epp: bool) -> String {
    let Some(raw) = raw else {
        return tr(loc, "未知", "Unknown").into();
    };
    let name = match key {
        Key::Governor(_) => localized_governor_label_for(raw, epp, loc),
        Key::Preference(_) if raw == "dynamic" => Some(tr(loc, "自动调节", "Automatic")),
        Key::Preference(_) => localized_epp_label(raw, loc),
        _ => key.enabled(raw).map(|enabled| {
            if enabled {
                tr(loc, "允许", "Allowed")
            } else {
                tr(loc, "禁止", "Blocked")
            }
        }),
    };
    name.map(str::to_owned)
        .unwrap_or_else(|| sanitize_sysfs_display_token(raw))
}

pub(super) fn group(loc: UiLocale, row: &Policy) -> String {
    let id = row.id;
    let n = row.online.len();
    match loc {
        UiLocale::ZhCn => format!("策略 {id} · {n} 个在线处理器"),
        UiLocale::EnUs if n == 1 => format!("Policy {id} · 1 processor online"),
        UiLocale::EnUs => format!("Policy {id} · {n} processors online"),
    }
}

/// Policy numbers can refer to an offline CPU and identical drivers may
/// serve multiple disjoint groups. Compact complete sets, never truncate.
pub(super) fn members(mut ids: Vec<u32>) -> String {
    ids.sort_unstable();
    ids.dedup();
    let mut rest = ids.into_iter().peekable();
    let mut groups = Vec::new();
    while let Some(start) = rest.next() {
        let mut last = start;
        while let Some(next) = rest.next_if(|&n| last.checked_add(1) == Some(n)) {
            last = next;
        }
        groups.push(if start == last {
            start.to_string()
        } else {
            format!("{start}–{last}")
        });
    }
    if groups.is_empty() {
        "—".into()
    } else {
        groups.join(", ")
    }
}

pub(super) fn scope(loc: UiLocale, row: Option<&Policy>, all: &Inventory) -> String {
    let (heading, online, related) = match row {
        Some(row) => (
            format!("{} · {}", group(loc, row), row.driver),
            row.online.clone(),
            row.related.clone(),
        ),
        None => (
            tr(loc, "影响整台设备", "Affects the whole machine").into(),
            all.online.clone(),
            all.present.clone(),
        ),
    };
    let active = tr(
        loc,
        "当前影响的逻辑处理器",
        "Logical processors affected now",
    );
    let shared = tr(loc, "全部成员（含离线）", "All members including offline");
    format!(
        "{heading}\n{active}  {}\n{shared}  {}",
        members(online),
        members(related)
    )
}

pub(super) fn coverage(loc: UiLocale) -> &'static str {
    tr(
        loc,
        "读取各组成员、调频驱动、支持的选项、当前值和电源管理服务状态。每次仅写入确认范围内的一项设置。加速开关控制是否允许加速，实际频率仍取决于负载、散热和固件。",
        "Checks group membership, drivers, supported options, current values and power management services. Each confirmation writes one setting in the scope shown. Boost permits higher speeds. Actual speed still depends on load, cooling and firmware.",
    )
}

pub(super) fn lifetime(loc: UiLocale) -> &'static str {
    tr(
        loc,
        "立即生效，不写入启动配置。仅当设备状态和本次登录的记录仍匹配时才可撤销。",
        "Applies immediately without changing startup settings. Undo requires the same device state and a matching record from this login.",
    )
}
