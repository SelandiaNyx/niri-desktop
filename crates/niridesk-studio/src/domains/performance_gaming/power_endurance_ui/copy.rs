//! Localized explanations for on-demand firmware observations. Kernel
//! identifiers are displayed only by marked user-content controls. The
//! action always carries the verbatim choice, never this translation.

use super::{Block, Issue, PolicyIssue, Rule, UiLocale, tr};

pub(super) fn problem(loc: UiLocale, issue: Issue) -> &'static str {
    match issue {
        Issue::Unavailable => tr(
            loc,
            "无法读取平台控制器。",
            "Could not read platform controllers.",
        ),
        Issue::Blocked(Block::Unverified) => tr(
            loc,
            "无法确认控制器身份、休眠记录或支持的档位，只能查看。",
            "Controller identity, sleep history or supported profiles could not be verified. View only.",
        ),
        Issue::Blocked(Block::ReadOnly) => tr(
            loc,
            "内核接口为只读。",
            "This kernel interface is read-only.",
        ),
        Issue::Blocked(Block::NoAlternative) => tr(
            loc,
            "此控制器没有其他可切换的档位。",
            "This controller offers no alternative profile.",
        ),
        Issue::Blocked(Block::NoRestore) => tr(
            loc,
            "驱动无法按名称恢复当前自定义或隐藏的档位，只能查看。",
            "The driver cannot restore this custom or hidden setting by name. View only.",
        ),
        Issue::Blocked(Block::Policy(PolicyIssue::Ppd)) => tr(
            loc,
            "系统电源服务正在管理档位，请使用性能模式。",
            "The system power service manages profiles. Use Performance profiles.",
        ),
        Issue::Blocked(Block::Policy(PolicyIssue::Manager(_))) => tr(
            loc,
            "其他调优服务可能正在更改档位。保留其控制权。",
            "Another tuning service may be managing this setting. Its control is preserved.",
        ),
        Issue::Blocked(Block::Policy(PolicyIssue::Unavailable)) => tr(
            loc,
            "无法确认电源管理服务状态，只能查看。",
            "Power manager status could not be verified. View only.",
        ),
        Issue::NoHelper => tr(
            loc,
            "未找到可信的授权助手，只能查看。",
            "No trusted authorization helper is available. View only.",
        ),
        Issue::NoSession => tr(
            loc,
            "无法核实本次登录的撤销记录，只能查看。",
            "This session's undo record could not be verified. View only.",
        ),
        Issue::InvalidSelection => tr(
            loc,
            "未接受此档位或撤销请求。请重新检查。",
            "Profile or undo request rejected. Check again.",
        ),
        Issue::Changed => tr(
            loc,
            "控制器、管理服务或撤销记录已变化。请重新检查。",
            "Controller, manager or undo record changed. Check again.",
        ),
        Issue::Cancelled => tr(loc, "已取消授权。", "Authorization cancelled."),
        Issue::Denied => tr(
            loc,
            "未获准调整档位。",
            "Permission to change this profile was denied.",
        ),
        Issue::Unconfirmed => tr(
            loc,
            "无法核实变更结果，档位可能已改变。请先核对当前读数。",
            "The change could not be verified. The profile may have changed. Check the current reading first.",
        ),
    }
}

pub(super) fn profile(loc: UiLocale, value: &str) -> &str {
    match value {
        "low-power" => tr(loc, "节能", "Power saver"),
        "cool" => tr(loc, "凉爽", "Cool"),
        "quiet" => tr(loc, "安静", "Quiet"),
        "balanced" => tr(loc, "均衡", "Balanced"),
        "balanced-performance" => tr(loc, "偏重性能", "Balanced performance"),
        "performance" => tr(loc, "高性能", "Performance"),
        "custom" => tr(loc, "自定义", "Custom"),
        _ => value,
    }
}

pub(super) fn historical(loc: UiLocale, rule: Rule) -> Option<&'static str> {
    match rule {
        Rule::Missing => None,
        Rule::Present => Some(tr(
            loc,
            "发现之前的开机调优文件，开机后可能重新应用旧策略。这里不会修改、删除或执行它。",
            "A previous boot tuning file may reapply old settings on startup. It will not be edited, removed or run here.",
        )),
        Rule::Unverified => Some(tr(
            loc,
            "无法核实之前的开机调优文件，已有策略可能仍会生效。",
            "Could not check the previous boot tuning file. Existing rules may still apply.",
        )),
    }
}

pub(super) fn confirm(loc: UiLocale, rule: Rule, undo: bool) -> String {
    let mut message = tr(loc,
        "只调整所选控制器的当前档位，可能影响散热、噪声和续航。固件可能记住设置。不会新增开机规则。",
        "This changes only the selected controller's current profile. Cooling, noise and battery life may change. Firmware may remember this setting. No boot rule will be added.").to_owned();
    message.push_str("\n\n");
    message.push_str(if undo {
        tr(loc,"撤销后将清除最近一次更改的记录。","Restoring the previous profile clears this undo record.")
    } else {
        tr(loc, "本次登录内，只要控制器、电源服务和档位仍与记录相符，就能撤销最近一次更改。",
            "You can undo the latest change during this login while the controller, power managers and profile still match.")
    });
    if let Some(warning) = historical(loc, rule) {
        message.push_str("\n\n");
        message.push_str(warning);
    }
    message
}
