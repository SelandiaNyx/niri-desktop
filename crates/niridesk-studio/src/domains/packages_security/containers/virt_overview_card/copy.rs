//! Bilingual container service decisions. Never show process output,
//! session details, API payloads, guest names or paths from the host.

use super::{Field, Issue, Kind, Phase, Reason, Startup, UiLocale, tr};

pub(super) fn name(kind: Kind) -> &'static str {
    match kind {
        Kind::Docker => "Docker",
        Kind::Podman => "Podman",
        Kind::Waydroid => "Waydroid",
        Kind::Libvirt => "Libvirt / KVM",
    }
}

pub(super) fn description(kind: Kind, loc: UiLocale) -> &'static str {
    match kind {
        Kind::Docker => tr(
            loc,
            "系统容器与镜像服务",
            "System container and image service",
        ),
        Kind::Podman => tr(
            loc,
            "系统管理接口。普通用户的容器可独立运行。",
            "System API socket. User containers can run independently.",
        ),
        Kind::Waydroid => tr(loc, "安卓容器管理服务", "Android container manager"),
        Kind::Libvirt => tr(loc, "传统虚拟机管理服务", "Legacy virtual machine manager"),
    }
}

pub(super) fn status(kind: Kind, phase: Phase, loc: UiLocale) -> &'static str {
    match phase {
        Phase::Missing => tr(loc, "无此服务", "No unit"),
        Phase::Busy => tr(loc, "状态待核对", "Check state"),
        Phase::Running if kind == Kind::Podman => tr(loc, "接口已开", "Listening"),
        Phase::Running => tr(loc, "运行中", "Active"),
        Phase::Stopped => tr(loc, "已停止", "Stopped"),
    }
}

pub(super) fn startup(value: Startup, loc: UiLocale) -> &'static str {
    match value {
        Startup::On => tr(loc, "已设置开机启动", "Enabled at boot"),
        Startup::Off => tr(loc, "未设置开机启动", "Disabled at boot"),
        Startup::Fixed => tr(
            loc,
            "启动方式由其他设置管理",
            "Startup is managed elsewhere",
        ),
    }
}

pub(super) fn action(field: Field, on: bool, undo: bool, loc: UiLocale) -> &'static str {
    if undo {
        return tr(loc, "撤销", "Undo");
    }
    match (field, on) {
        (Field::Runtime, true) => tr(loc, "启动", "Start"),
        (Field::Runtime, false) => tr(loc, "停止", "Stop"),
        (Field::Startup, true) => tr(loc, "开机启动", "Enable startup"),
        (Field::Startup, false) => tr(loc, "取消开机启动", "Disable startup"),
    }
}

pub(super) fn issue(problem: Issue, loc: UiLocale) -> &'static str {
    match problem {
        Issue::Restricted(Reason::Missing) => {
            tr(loc, "未发现该系统服务。", "System unit not found.")
        }
        Issue::Restricted(Reason::Unavailable) => tr(
            loc,
            "无法完整读取服务状态。请刷新后核对。",
            "Service state is incomplete. Refresh to check again.",
        ),
        Issue::Restricted(Reason::External | Reason::Invalid) => tr(
            loc,
            "发现自定义服务、权限限制或不支持的配置，已保留原设置。",
            "Custom units, permissions or unsupported settings prevent a safe change.",
        ),
        Issue::Restricted(Reason::Changed) => tr(
            loc,
            "服务或工作负载已变化。请刷新后重新确认。",
            "The service or workload changed. Refresh and confirm again.",
        ),
        Issue::Restricted(Reason::Busy) => tr(
            loc,
            "服务正在切换或状态异常，已保留原状。",
            "The service is changing or in an unexpected state.",
        ),
        Issue::Restricted(Reason::Alternative) => tr(
            loc,
            "另一个管理器或用户接口已配置。已保留现有服务。",
            "Another manager or user interface is configured. Existing services were preserved.",
        ),
        Issue::Restricted(Reason::Dependent) => tr(
            loc,
            "该操作可能连带更改其他服务，已保留原状。",
            "This change could affect other services. Current settings were preserved.",
        ),
        Issue::Restricted(Reason::Socket) => tr(
            loc,
            "监听接口可能唤醒服务，或无法核实其权限。已保留原状。",
            "A listening socket may wake the service, or its permissions could not be verified.",
        ),
        Issue::Restricted(Reason::Workload) => tr(
            loc,
            "存在容器、会话或管理请求，已保留运行。",
            "Containers, sessions or API requests are present. The service was left running.",
        ),
        Issue::Restricted(Reason::UnknownWorkload) => tr(
            loc,
            "无法确认工作负载为空，保留服务运行。",
            "Workloads could not be ruled out. The service stays running.",
        ),
        Issue::Cancelled => tr(loc, "已取消授权。", "Authorization cancelled."),
        Issue::Denied => tr(
            loc,
            "未获得授权或系统助手不可用。",
            "Authorization was denied or the system helper is unavailable.",
        ),
        Issue::Linked => tr(
            loc,
            "开机设置涉及关联单元或自定义链接，已保留原状。",
            "Startup involves linked units or custom links. Existing settings were preserved.",
        ),
        Issue::Skipped => tr(
            loc,
            "启动条件未满足，系统已跳过操作。",
            "The system skipped the action because a condition was unmet.",
        ),
        Issue::Unverified => tr(
            loc,
            "无法核实结果。请先刷新确认当前状态，避免重复操作。",
            "The result could not be verified. Refresh and check before retrying.",
        ),
    }
}

fn activation(kind: Kind, loc: UiLocale) -> &'static str {
    match kind {
        Kind::Docker => tr(
            loc,
            "可能同时启动容器管理接口、运行时和设为自动重启的容器，并改变主机网络规则。",
            "This can start the Docker socket, container runtime and containers with restart policies. Host network rules may change.",
        ),
        Kind::Podman => tr(
            loc,
            "开放本机系统管理接口。有权连接此接口的程序可按需唤醒服务，并以管理员权限执行操作。",
            "Programs with access to this local API socket can activate the service on demand and run commands as root.",
        ),
        Kind::Waydroid => tr(
            loc,
            "安卓会话可以连接此管理器并启动应用容器。",
            "Android sessions can use this manager to start app containers.",
        ),
        Kind::Libvirt => tr(
            loc,
            "可能同时启动虚拟机管理接口、锁与日志服务，以及配置为自动启动的虚拟机和虚拟网络。",
            "This may start management sockets, lock and logging services, and virtual machines or networks configured for automatic startup.",
        ),
    }
}

/// Explain before starting why an inverse may be unsafe. A runtime
/// reversal must never imply stopping unobserved guests or sessions.
pub(super) fn stop_limit(kind: Kind, loc: UiLocale) -> &'static str {
    match kind {
        Kind::Waydroid => tr(
            loc,
            "无法排除独立运行的安卓容器。为保护会话，启动后无法在这里立即停止或撤销启动。",
            "An Android container may run outside the tracked session. To protect it, stopping and undoing a start are unavailable here.",
        ),
        Kind::Libvirt => tr(
            loc,
            "无法核实所有虚拟机的运行状态。为保护虚拟机，启动后无法在这里立即停止或撤销启动。",
            "Some virtual machines may be hidden. To protect them, stopping and undoing a start are unavailable here.",
        ),
        Kind::Docker => tr(
            loc,
            "启用监听接口、存在容器或无法确认引擎为空时，不提供停止或撤销启动。",
            "Stopping and undoing a start require an empty engine with no active system socket.",
        ),
        Kind::Podman => tr(
            loc,
            "接口服务已激活或仍有管理请求时，不提供关闭或撤销。",
            "Closing the socket or undoing a start requires an idle API service.",
        ),
    }
}

pub(super) fn impact(kind: Kind, field: Field, on: bool, loc: UiLocale) -> String {
    match (field, on) {
        (Field::Startup,true)=>{
            let initial=tr(loc,"仅设置下次开机启动。当前运行状态不变。",
                "Enable startup at the next boot. Current activity is unchanged.");
            format!("{initial}\n{}",activation(kind,loc))
        }
        (Field::Startup,false)=>tr(loc,
            "仅取消已核对的开机链接。当前服务继续保持原状，仍可能被其他服务或接口唤醒。",
            "Remove only the reviewed startup links. Current activity is unchanged. Other services or sockets may still activate this unit.").into(),
        (Field::Runtime,true)=>{
            let initial=tr(loc,"立即启动系统服务，保留开机策略。",
                "Start the system unit now and keep its startup policy.");
            format!("{initial}\n{}\n{}",activation(kind,loc),stop_limit(kind,loc))
        }
        (Field::Runtime,false)=>{
            let effect=match kind{
                Kind::Docker=>tr(loc,"仅在本机引擎确认为空时停止。","Stop only if the local engine is verified empty."),
                Kind::Podman=>tr(loc,"关闭系统管理接口。独立运行的容器保持原状。","Close the system API socket. Independent containers keep running."),
                Kind::Waydroid|Kind::Libvirt=>stop_limit(kind,loc),
            };
            format!("{effect}\n{}",tr(loc,"开机策略不变。","The startup policy is unchanged."))
        }
    }
}
