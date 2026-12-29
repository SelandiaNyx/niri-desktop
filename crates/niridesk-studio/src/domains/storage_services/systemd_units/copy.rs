//! Bilingual service and timer review copy. Raw identifiers appear only in plain
//! text fields. Never interpolate stderr, translated unit names or inferred status
//! into an authorization request. Runtime and install states are separate concepts.

use super::inspector_and_badges::enablement_badge_spec;
use crate::domains::BadgeKind;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    ServiceError, ServicePlan, ServiceStatus,
    SystemdUnitAction::{self, *},
};

pub(super) fn action_label(action: SystemdUnitAction, loc: UiLocale) -> &'static str {
    match action {
        Start => tr(loc, "启动", "Start"),
        Stop => tr(loc, "停止", "Stop"),
        Restart => tr(loc, "重启", "Restart"),
        Enable => tr(loc, "开启自启", "Enable"),
        Disable => tr(loc, "关闭自启", "Disable"),
    }
}

pub(super) fn active_badge(state: &str, sub: &str, loc: UiLocale) -> (BadgeKind, &'static str) {
    match (state, sub) {
        ("active", "exited") => (BadgeKind::Ok, tr(loc, "已完成", "Exited")),
        ("active", "waiting") => (BadgeKind::Ok, tr(loc, "等待触发", "Waiting")),
        ("active", _) => (BadgeKind::Ok, tr(loc, "运行中", "Active")),
        ("inactive", _) => (BadgeKind::Neutral, tr(loc, "未运行", "Inactive")),
        ("unloaded", _) => (BadgeKind::Neutral, tr(loc, "未加载", "Not loaded")),
        ("failed", _) => (BadgeKind::Err, tr(loc, "失败", "Failed")),
        ("activating", _) => (BadgeKind::Warn, tr(loc, "启动中", "Starting")),
        ("deactivating", _) => (BadgeKind::Warn, tr(loc, "停止中", "Stopping")),
        ("reloading" | "refreshing", _) => (BadgeKind::Warn, tr(loc, "重载中", "Reloading")),
        _ => (BadgeKind::Neutral, tr(loc, "未确认", "Unconfirmed")),
    }
}

pub(super) fn status_text(state: &ServiceStatus, loc: UiLocale) -> String {
    let active = active_badge(&state.active, &state.sub_state, loc).1;
    if state.enablement.is_empty() {
        return active.into();
    }
    let enablement = enablement_badge_spec(Some(&state.enablement), true, loc).1;
    format!("{active} · {enablement}")
}

pub(super) fn error_text(error: &ServiceError, loc: UiLocale) -> String {
    use ServiceError::*;
    match error {
        Invalid => tr(loc,"此名称仅供查看。请选择完整的服务或定时器名称。","This name is read-only. Select a full service or timer name."),
        TimerTarget => tr(loc,"无法核实定时器关联的服务。请查看定时器定义。","Cannot verify which service this timer activates. Inspect the timer definition."),
        Template => tr(loc,"这是模板。在搜索框中输入具体实例的完整名称。","This is a template. Search for the full name of a specific instance."),
        Alias(name) => return format!("{} {name}",tr(loc,"这是别名。请搜索原始单元","This is an alias. Search for the original unit")),
        Protected => tr(loc,"此操作可能中断系统或桌面会话，已阻止。","Blocked because this action could interrupt the system or desktop session."),
        Manual => tr(loc,"此单元不允许手动启停。可查看定义了解触发条件。","Manual control is unavailable. Check the definition for activation rules."),
        Fixed => tr(loc,"此项没有可单独切换的自启规则。","This unit has no independent startup setting."),
        Masked => tr(loc,"此单元已被屏蔽。可查看定义或刷新状态。","This unit is masked. Inspect its definition or refresh the list."),
        Identity => tr(loc,"无法核实单元文件及其归属。请刷新列表并查看定义。","The unit file or ownership could not be verified. Refresh and inspect its definition."),
        Package => tr(loc,"无法核对应用、软件包归属或补充配置。请刷新应用列表后重新打开，或查看单元定义。","Could not verify the app, its package or overrides. Refresh the app list and reopen it, or inspect the unit definition."),
        Linked => tr(loc,"此操作会影响关联单元、临时或自定义链接，无法安全还原。仍可单独管理运行状态。","Related units or custom links cannot be restored safely. Runtime controls remain separate."),
        Changed => tr(loc,"状态或定义已变化。请刷新后重新核对。","State or definition changed. Refresh and review again."),
        Busy => tr(loc,"有任务正在处理。请稍后刷新。","Another job is in progress. Refresh shortly."),
        Reload => tr(loc,"服务管理器尚未加载最新定义。待加载后刷新。","The service manager has a pending definition change. Refresh after it reloads."),
        Missing => tr(loc,"缺少服务管理或授权组件。请在软件中心检查安装状态。","A service or authorization component is missing. Check installed software."),
        Cancelled => tr(loc,"已取消授权。","Authorization cancelled."),
        Denied => tr(loc,"授权失败或无法启动助手。请核对权限后重试。","Authorization or helper launch failed. Check permissions and try again."),
        Timeout => tr(loc,"等待超时，任务可能仍在运行。请刷新确认，避免重复操作。","Timed out. The job may still be running. Refresh before retrying."),
        Incomplete | Unavailable => tr(loc,"无法读取服务管理器。请刷新或切换范围。","The service manager could not be read. Refresh or switch scope."),
        Failed => tr(loc,"操作未完成。请刷新状态并查看日志。","The operation failed. Refresh and inspect the logs."),
        Skipped => tr(loc,"运行条件未满足，系统跳过了本次任务。","The system skipped this task because a condition was not met."),
        Unverified => tr(loc,"未能确认预期结果。请刷新并查看日志，避免重复操作。","The requested result was not confirmed. Refresh and check the logs before retrying."),
        Snapshot => tr(loc,"无法安全保存或读取撤销记录。请检查个人存储空间与权限。","Undo history is unavailable. Check personal storage and permissions."),
    }.to_owned()
}

pub(super) fn confirm_copy(
    unit: &str,
    user: bool,
    action: SystemdUnitAction,
    loc: UiLocale,
) -> (String, String, &'static str) {
    let label = action_label(action, loc);
    let scope = if user {
        tr(
            loc,
            "范围为当前用户会话。",
            "This affects the current user session.",
        )
    } else {
        tr(
            loc,
            "影响整台设备，需通过 Polkit 授权。",
            "This affects the entire system and requires Polkit authorization.",
        )
    };
    let impact = match action {
        Start => tr(
            loc,
            "立即启动，保留原有自启设置。",
            "Start now and keep the existing startup setting.",
        ),
        Stop => tr(
            loc,
            "当前任务会中断。重新启动无法恢复进程内的数据。",
            "Current work will stop. Starting again cannot recover process memory.",
        ),
        Restart => tr(
            loc,
            "当前任务会中断。重启后无法恢复原进程。",
            "Current work will stop. Restarting cannot restore the original process.",
        ),
        Enable => tr(
            loc,
            "设置自动启动，保持当前运行状态不变。",
            "Enable automatic startup without starting the unit now.",
        ),
        Disable => tr(
            loc,
            "关闭自动启动。正在运行的任务不会停止，其他程序仍可按需启动它。",
            "Disable automatic startup. Running jobs continue and other programs may still activate the unit.",
        ),
    };
    let suffix = tr(loc, "？", "?");
    (
        format!("{label} {unit}{suffix}"),
        format!("{scope}\n{impact}"),
        label,
    )
}

pub(super) fn review(plan: &ServicePlan, loc: UiLocale) -> (String, String, &'static str) {
    let (heading, mut body, accept) =
        confirm_copy(plan.unit(), plan.user_scope(), plan.action(), loc);
    let status = status_text(plan.before(), loc);
    body += &format!("\n\n{} {status}", tr(loc, "当前状态", "Current state"));
    if let Some(package) = plan.package() {
        body += &format!("\n{} {package}", tr(loc, "所属软件包", "Package"));
    }
    if plan.package_addition_count() > 0 {
        body += &format!(
            "\n{} {}\n{}",
            tr(loc, "系统补充配置数", "System drop-ins"),
            plan.package_addition_count(),
            tr(
                loc,
                "实际行为可能与软件包默认设置不同。可取消后点“定义”核对内容。",
                "The service may behave differently from the package defaults. Cancel and select Unit to review its configuration."
            )
        );
    }
    if plan.unit().ends_with(".timer") {
        if let Some(target) = plan.timer_target() {
            body += &format!("\n{} {target}", tr(loc, "触发目标", "Activation target"));
        } else {
            body += tr(
                loc,
                "\n未核实唯一的关联服务。",
                "\nNo unique service target was verified.",
            );
        }
        if matches!(plan.action(), Start | Restart | Enable) {
            body += tr(
                loc,
                "\n定时器启动时可能立即补跑任务。停止定时器无法撤回已执行的操作。",
                "\nA timer can run a missed task as soon as it starts. Stopping the timer cannot undo work already done.",
            );
        } else if plan.action() == Stop {
            body += tr(
                loc,
                "\n停止定时器不会停止已触发的任务。",
                "\nStopping the timer does not stop a job already triggered.",
            );
        }
    }
    if let Some(timer) = plan.trigger_timer() {
        body += &format!(
            "\n{} {timer}",
            tr(loc, "立即执行此定时任务", "Run this scheduled task now")
        );
    }
    if plan.install_link_count() > 0 {
        body += &format!(
            "\n{} {}",
            tr(loc, "可还原的自启链接数", "Reversible startup links"),
            plan.install_link_count()
        );
    } else if plan.is_oneshot() && matches!(plan.action(), Start | Restart) {
        body += tr(
            loc,
            "\n这是一次性任务，执行完成后会退出，无法撤销已完成的工作。",
            "\nThis job exits after completion. Its work cannot be undone.",
        );
    } else if plan.can_be_triggered() && plan.action() == Stop {
        body += tr(
            loc,
            "\n其他单元可能再次触发此服务。",
            "\nAnother unit may activate this service again.",
        );
    }
    (heading, body, accept)
}
