//! Localized decisions for the remote card. No manager output, address,
//! key-agent path or remote session identifier is ever shown or logged.

use crate::domains::BadgeKind;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    ServiceError,
    net_control::{
        RemoteChange,
        RemoteField::{self, *},
        RemoteIssue,
        RemoteServiceKind::{self, *},
        RemoteValue,
    },
};

pub(super) fn title(service: RemoteServiceKind, field: RemoteField, loc: UiLocale) -> &'static str {
    match (service, field) {
        (Sshd, Running) => tr(loc, "SSH 服务", "SSH service"),
        (Sshd, Startup) => tr(loc, "SSH 开机自启", "SSH at startup"),
        (Tailscaled, Running) => tr(loc, "Tailscale 服务", "Tailscale service"),
        (Tailscaled, Startup) => tr(loc, "Tailscale 开机自启", "Tailscale at startup"),
    }
}

pub(super) fn badge(
    field: RemoteField,
    value: RemoteValue,
    loc: UiLocale,
) -> (BadgeKind, &'static str) {
    use RemoteValue::*;
    match (field, value) {
        (Running, On) => (BadgeKind::Ok, tr(loc, "运行中", "Running")),
        (Running, Off) => (BadgeKind::Neutral, tr(loc, "已停止", "Stopped")),
        (Startup, On) => (BadgeKind::Accent, tr(loc, "已启用", "Enabled")),
        (Startup, Off) => (BadgeKind::Neutral, tr(loc, "已禁用", "Disabled")),
        (_, Missing) => (BadgeKind::Neutral, tr(loc, "未找到", "Missing")),
        (_, Unknown) => (BadgeKind::Warn, tr(loc, "未确认", "Unknown")),
    }
}

pub(super) fn description(
    service: RemoteServiceKind,
    field: RemoteField,
    agent: bool,
    loc: UiLocale,
) -> &'static str {
    match (service, field) {
        (_, Startup) => tr(
            loc,
            "只更改开机策略，当前服务不受影响。",
            "Only changes future startup. Current activity is unchanged.",
        ),
        (Sshd, Running) if agent => tr(
            loc,
            "会话已指定密钥代理，未验证代理是否可用。",
            "A key agent is configured. Its availability was not tested.",
        ),
        (Sshd, Running) => tr(
            loc,
            "当前会话未指定密钥代理。",
            "No key agent is configured for this session.",
        ),
        (Tailscaled, Running) => tr(
            loc,
            "这里只检查后台服务，未验证组网连接或登录状态。",
            "Only the service is checked. Connectivity and sign-in are unverified.",
        ),
    }
}

pub(super) fn portal(loc: UiLocale) -> &'static str {
    tr(
        loc,
        "门户状态无法确认是否正在共享屏幕，也无法判断远程输入权限。重启可能中断其他应用。",
        "Portal status cannot confirm screen sharing or remote input access. Restarting it could interrupt other apps.",
    )
}

pub(in crate::domains::network_remote) fn remote_service_tooltip(
    svc: RemoteServiceKind,
    enable: bool,
    loc: UiLocale,
) -> &'static str {
    match (svc, enable) {
        (Sshd, true) => tr(
            loc,
            "立即启动 SSH，不更改开机策略。",
            "Start SSH now without changing startup.",
        ),
        (Sshd, false) => tr(
            loc,
            "立即停止 SSH，不更改开机策略。",
            "Stop SSH now without changing startup.",
        ),
        (Tailscaled, true) => tr(
            loc,
            "立即启动 Tailscale，不更改开机策略。",
            "Start Tailscale now without changing startup.",
        ),
        (Tailscaled, false) => tr(
            loc,
            "立即停止 Tailscale，不更改开机策略。",
            "Stop Tailscale now without changing startup.",
        ),
    }
}

pub(super) fn startup_tip(svc: RemoteServiceKind, enable: bool, loc: UiLocale) -> &'static str {
    match (svc, enable) {
        (Sshd, true) => tr(loc, "开机时自动启动 SSH。", "Start SSH at boot."),
        (Sshd, false) => tr(loc, "取消 SSH 开机自启。", "Disable SSH at startup."),
        (Tailscaled, true) => tr(
            loc,
            "开机时自动启动 Tailscale。",
            "Start Tailscale at boot.",
        ),
        (Tailscaled, false) => tr(
            loc,
            "取消 Tailscale 开机自启。",
            "Disable Tailscale at startup.",
        ),
    }
}

type Dialog = (&'static str, &'static str, &'static str);

pub(in crate::domains::network_remote) fn remote_service_confirm_copy(
    svc: RemoteServiceKind,
    enable: bool,
    loc: UiLocale,
) -> Dialog {
    let start = tr(loc, "启动", "Start");
    let stop = tr(loc, "停止", "Stop");
    match (svc, enable) {
        (Sshd, true) => (
            tr(loc, "现在启动 SSH 服务？", "Start SSH now?"),
            tr(
                loc,
                "现有配置可能允许其他设备远程登录。不会更改防火墙、密钥或开机策略。",
                "Other devices may be able to sign in under the current configuration. Firewall rules, keys and startup stay unchanged.",
            ),
            start,
        ),
        (Sshd, false) => (
            tr(loc, "现在停止 SSH 服务？", "Stop SSH now?"),
            tr(
                loc,
                "将停止接受新的 SSH 连接，现有连接或转发也可能中断。撤销只能重新启动服务，开机策略不变。",
                "New SSH connections will stop. Existing sessions or forwarding may be interrupted. Undo only restarts the service. Startup stays unchanged.",
            ),
            stop,
        ),
        (Tailscaled, true) => (
            tr(loc, "现在启动 Tailscale 服务？", "Start Tailscale now?"),
            tr(
                loc,
                "可能重新连接已有网络并恢复原有访问权限，包括独立于系统 SSH 的远程登录。开机策略不变。",
                "This may reconnect to an existing network and restore access, including Tailscale SSH independent of system SSH. Startup stays unchanged.",
            ),
            start,
        ),
        (Tailscaled, false) => (
            tr(loc, "现在停止 Tailscale 服务？", "Stop Tailscale now?"),
            tr(
                loc,
                "无法确认网络是否空闲。其他设备的连接、远程登录和路由可能中断，撤销无法恢复原连接。开机策略不变。",
                "Network activity is unknown. Connections, remote access and routes may be interrupted. Undo cannot restore existing connections. Startup stays unchanged.",
            ),
            stop,
        ),
    }
}

pub(super) fn confirmation(
    service: RemoteServiceKind,
    field: RemoteField,
    enable: bool,
    loc: UiLocale,
) -> Dialog {
    if field == Running {
        return remote_service_confirm_copy(service, enable, loc);
    }
    let on = tr(loc, "启用自启", "Enable");
    let off = tr(loc, "禁用自启", "Disable");
    match (service, enable) {
        (Sshd, true) => (
            tr(loc, "开机时启动 SSH？", "Start SSH at boot?"),
            tr(
                loc,
                "以后开机时可能允许远程登录。当前服务保持原状。",
                "Remote sign-in may become available at future boots. Current activity stays unchanged.",
            ),
            on,
        ),
        (Sshd, false) => (
            tr(loc, "禁用 SSH 开机自启？", "Disable SSH at startup?"),
            tr(
                loc,
                "重启后可能无法远程登录。当前 SSH 服务保持原状。",
                "Remote sign-in may be unavailable after a reboot. Current SSH activity stays unchanged.",
            ),
            off,
        ),
        (Tailscaled, true) => (
            tr(loc, "开机时启动 Tailscale？", "Start Tailscale at boot?"),
            tr(
                loc,
                "以后开机时可能自动接入已有网络。当前服务保持原状。",
                "Future boots may reconnect to an existing network. Current activity stays unchanged.",
            ),
            on,
        ),
        (Tailscaled, false) => (
            tr(
                loc,
                "禁用 Tailscale 开机自启？",
                "Disable Tailscale at startup?",
            ),
            tr(
                loc,
                "重启后可能失去组网和远程访问能力。当前服务保持原状。",
                "Mesh connectivity and remote access may be unavailable after reboot. Current activity stays unchanged.",
            ),
            off,
        ),
    }
}

pub(super) fn detail(change: &RemoteChange, body: &str, undo: bool, loc: UiLocale) -> String {
    let mut text = if undo {
        tr(loc, "将撤销上次更改。", "This will undo the last change.").to_owned() + "\n"
    } else {
        String::new()
    };
    text.push_str(body);
    text.push_str(&format!(
        "\n\n{} · {}",
        change.kind().unit_name(),
        change.kind().package()
    ));
    if change.field() == Startup {
        text.push_str(&format!(
            "\n{} {}",
            tr(loc, "涉及的开机链接数量", "Startup links affected"),
            change.links()
        ));
    }
    text
}

pub(super) fn success(
    service: RemoteServiceKind,
    field: RemoteField,
    enable: bool,
    loc: UiLocale,
) -> &'static str {
    match (service, field, enable) {
        (Sshd, Running, true) => tr(loc, "SSH 服务已启动。", "SSH started."),
        (Sshd, Running, false) => tr(loc, "SSH 服务已停止。", "SSH stopped."),
        (Tailscaled, Running, true) => tr(
            loc,
            "Tailscale 服务已启动，连接状态未验证。",
            "Tailscale started. Connectivity is unverified.",
        ),
        (Tailscaled, Running, false) => tr(loc, "Tailscale 服务已停止。", "Tailscale stopped."),
        (Sshd, Startup, true) => tr(loc, "已启用 SSH 开机自启。", "SSH startup enabled."),
        (Sshd, Startup, false) => tr(loc, "已禁用 SSH 开机自启。", "SSH startup disabled."),
        (Tailscaled, Startup, true) => tr(
            loc,
            "已启用 Tailscale 开机自启。",
            "Tailscale startup enabled.",
        ),
        (Tailscaled, Startup, false) => tr(
            loc,
            "已禁用 Tailscale 开机自启。",
            "Tailscale startup disabled.",
        ),
    }
}

pub(super) fn reason(issue: &RemoteIssue, loc: UiLocale) -> &'static str {
    use RemoteIssue::*;
    use ServiceError as E;
    match issue {
        Missing => tr(
            loc,
            "未找到服务，可在软件仓库中查找对应软件包。",
            "No unit was found. Look for its package in the repository.",
        ),
        Unknown => tr(
            loc,
            "无法确认服务状态，请刷新后重试。",
            "Service state is unverified. Refresh to check again.",
        ),
        Custom => tr(
            loc,
            "已保留自定义配置。可查看服务定义和覆盖文件。",
            "Custom settings are preserved. Review the unit and its overrides.",
        ),
        Activation => tr(
            loc,
            "另有触发器控制此服务，已保留原配置。",
            "A separate trigger controls this service. Its settings are preserved.",
        ),
        RemoteSession => tr(
            loc,
            "检测到远程登录，已阻止更改。",
            "A remote session was detected. Changes are blocked.",
        ),
        SessionsUnknown => tr(
            loc,
            "无法确认本地登录或连接状态，已阻止更改。",
            "Cannot confirm a local session or connection state. Changes are blocked.",
        ),
        Connections => tr(
            loc,
            "检测到其他连接、任务或监听套接字，已阻止停止服务。",
            "Other connections, tasks or listeners may be present. Stopping is blocked.",
        ),
        Service(E::Cancelled) => tr(loc, "已取消授权。", "Authorization was cancelled."),
        Service(E::Denied) => tr(loc, "授权未通过。", "Authorization was denied."),
        Service(E::Missing) => tr(
            loc,
            "缺少可信的系统管理工具。",
            "A trusted system management tool is unavailable.",
        ),
        Service(E::Timeout) => tr(
            loc,
            "操作超时，请先核对实际状态。",
            "The operation timed out. Verify the current state first.",
        ),
        Service(E::Unverified | E::Failed) => tr(
            loc,
            "无法确认操作结果。请核对实际状态后再决定。",
            "The result is unverified. Check actual state before deciding what to do.",
        ),
        Service(E::Busy | E::Changed | E::Reload) => tr(
            loc,
            "服务、登录或配置已变化，请刷新后重新确认。",
            "Service, session or settings changed. Refresh and review again.",
        ),
        Service(E::Package | E::Identity | E::Linked | E::Alias(_)) => tr(
            loc,
            "无法核对原始软件包和服务定义，已保留现状。",
            "Package or unit identity is unverified. Existing settings are preserved.",
        ),
        Service(E::Fixed | E::Masked | E::Manual | E::Protected) => tr(
            loc,
            "当前服务策略不支持这项更改，可查看定义。",
            "This action is protected by the current service policy. Review the unit.",
        ),
        Service(E::Snapshot) => tr(
            loc,
            "无法核对回退记录，请先检查服务状态。",
            "The undo record could not be verified. Check service state first.",
        ),
        Service(_) => tr(
            loc,
            "系统服务信息不可用，请稍后刷新。",
            "Service information is unavailable. Refresh later.",
        ),
    }
}
