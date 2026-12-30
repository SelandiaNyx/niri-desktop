//! Single-language copy for live CPU scope, consent, failures and rollback.
//! Show only structured errors. Never expose helper stderr, guest text or raw
//! process information in a toast. An Android package is displayed separately.

use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    format_linux_cpulist,
    waydroid_cpu::{Change, Error, Reason, Snapshot, Target},
};

pub(super) fn title(loc: UiLocale, target: &Target) -> &'static str {
    match target {
        Target::Container => tr(loc, "安卓容器可用核心", "Android container CPUs"),
        Target::Package(_) => tr(loc, "安卓应用可用核心", "Android app CPUs"),
    }
}

pub(super) fn scope(loc: UiLocale, target: &Target) -> &'static str {
    match target {
        Target::Container => tr(
            loc,
            "影响所有安卓应用和服务，直到容器重启。应用单独指定的核心可能受限，撤销只恢复容器的核心范围。",
            "Affects all Android apps and services until the container restarts. This can restrict individual apps. Undo restores only the container’s CPU range.",
        ),
        Target::Package(_) => tr(
            loc,
            "仅更改此应用当前运行的线程。应用重启或线程变化后需要重新检查。",
            "Changes this app's current threads. Check again after the app restarts or its threads change.",
        ),
    }
}

pub(super) fn summary(loc: UiLocale, s: &Snapshot) -> String {
    let cpus = format_linux_cpulist(&s.selected());
    if s.inherited() {
        return format!("{}  {cpus}", tr(loc, "跟随上级设置", "Inherited"));
    }
    if s.thread_count() == 0 {
        return format!("{}  {cpus}", tr(loc, "指定核心", "Selected CPUs"));
    }
    let count = s.thread_count();
    let label = if s.mixed() {
        tr(
            loc,
            "各线程设置不同，合计使用",
            "Different masks, combined CPUs",
        )
    } else {
        tr(loc, "所有线程可用核心", "CPUs for all threads")
    };
    format!("{} {count} · {label}  {cpus}", tr(loc, "线程数", "Threads"))
}

pub(super) fn review(loc: UiLocale, change: &Change) -> String {
    let before = change.before();
    let mut text = String::new();
    if let Target::Package(name) = before.target() {
        text.push_str(name);
        text.push_str("\n\n");
    }
    text.push_str(scope(loc, before.target()));
    text.push_str(&format!(
        "\n\n{}  {}\n{}  {}",
        tr(loc, "当前", "Current"),
        summary(loc, before),
        tr(loc, "更改后", "After"),
        summary(loc, change.after())
    ));
    text
}

pub(super) fn issue(loc: UiLocale, err: Error) -> &'static str {
    match err {
        Error::NotInstalled => tr(loc, "未检测到安卓容器组件。", "Waydroid is not installed."),
        Error::Helper => tr(
            loc,
            "调度助手或系统授权组件不可用。当前只能查看。",
            "The scheduler helper or authorization service is unavailable. View only.",
        ),
        Error::Cancelled => tr(loc, "已取消授权。", "Authorization cancelled."),
        Error::Authorization => tr(
            loc,
            "系统没有批准这次更改。",
            "The system did not approve this change.",
        ),
        Error::TimedOut => tr(
            loc,
            "授权或应用设置超时。请核对当前核心。",
            "The request timed out. Check the current CPUs.",
        ),
        Error::History => tr(
            loc,
            "无法安全保存或读取撤销记录。请核对当前核心。",
            "The undo record could not be saved or read safely. Check the current CPUs.",
        ),
        Error::Failed => tr(
            loc,
            "无法确认更改结果。请核对当前核心。",
            "Could not verify the change. Check the current CPUs.",
        ),
        Error::Control(reason) => match reason {
            Reason::Invalid => tr(
                loc,
                "设置格式无效，请重新选择。",
                "Invalid settings. Choose the CPUs again.",
            ),
            Reason::Offline => tr(
                loc,
                "未找到受支持的运行中安卓容器。请启动会话后刷新。",
                "No supported Android container is running. Start a session and refresh.",
            ),
            Reason::Controller => tr(
                loc,
                "当前容器没有可独立调整的核心控制器。",
                "This container has no independently adjustable CPU set controller.",
            ),
            Reason::Unverified => tr(
                loc,
                "无法核实容器、会话所有者或应用身份，已停止操作。",
                "Could not verify the container, session owner or app identity. The operation stopped.",
            ),
            Reason::NotRunning => tr(
                loc,
                "应用尚未运行。启动应用后刷新即可选择核心。",
                "This app is not running. Launch it and refresh to choose CPUs.",
            ),
            Reason::Changed => tr(
                loc,
                "会话、线程或核心已变化，请核对后重试。",
                "The session, threads or CPUs changed. Review and try again.",
            ),
            Reason::Unsupported => tr(
                loc,
                "当前内核、核心布局或线程规模暂不支持安全调度。",
                "Safe scheduling is unavailable with this kernel, CPU layout or thread count.",
            ),
            Reason::Restricted => tr(
                loc,
                "请选择至少一个当前允许使用的核心。",
                "Select at least one currently allowed CPU.",
            ),
            Reason::Busy => tr(
                loc,
                "正在更改安卓调度设置，请稍后刷新。",
                "Another Android CPU update is in progress. Refresh shortly.",
            ),
            Reason::Reverted => tr(
                loc,
                "更改没有完成，已核实原设置。",
                "The change did not complete. The original settings were verified.",
            ),
            Reason::Incomplete => tr(
                loc,
                "无法确认更改或回退是否完整。请核对当前核心。",
                "The change or rollback could not be fully verified. Check the current CPUs.",
            ),
            Reason::Denied => tr(
                loc,
                "无法读取或调整当前容器的核心设置。",
                "Cannot read or change the container's current CPU settings.",
            ),
            Reason::Unchanged => tr(
                loc,
                "当前已使用这些设置。",
                "These settings are already active.",
            ),
            Reason::Inheritance => tr(
                loc,
                "无法确认能恢复上级设置，已保留容器当前的核心范围。单个应用仍可单独设置。",
                "Restoring inherited settings may fail. The container will keep its current CPUs. You can still adjust individual apps.",
            ),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_failure_has_a_localized_user_message() {
        let reasons = (0..=255).filter_map(Reason::from_code).map(Error::Control);
        for error in reasons.chain([
            Error::NotInstalled,
            Error::Helper,
            Error::Cancelled,
            Error::Authorization,
            Error::TimedOut,
            Error::History,
            Error::Failed,
        ]) {
            assert!(issue(UiLocale::EnUs, error).is_ascii());
            let zh = issue(UiLocale::ZhCn, error);
            assert!(zh.chars().any(|c| ('\u{4e00}'..='\u{9fff}').contains(&c)));
            assert!(!zh.bytes().any(|b| b.is_ascii_alphabetic()));
        }
    }
}
