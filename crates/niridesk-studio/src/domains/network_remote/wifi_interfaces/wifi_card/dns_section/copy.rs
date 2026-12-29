//! Literal, localized DNS descriptions. Display only sanitized target
//! identity and DNS addresses. Never forward daemon errors or suggest a
//! verified Internet connection solely from a device's resolver list.

use super::super::weak_widgets::sanitize_nm_display_name;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    DnsPreset,
    dbus_services::nm_settings::dns::{
        DnsChange, DnsDevice, DnsFamily, DnsIssue, DnsPolicy, DnsReview, DnsScope,
    },
};
use std::net::IpAddr;

pub(super) fn choose(loc: UiLocale) -> &'static str {
    tr(loc, "选择连接", "Choose a connection")
}

pub(super) fn device(target: &DnsDevice) -> String {
    format!(
        "{} · {}",
        sanitize_nm_display_name(target.interface()),
        sanitize_nm_display_name(target.name())
    )
}

pub(super) fn scope(field: DnsScope, loc: UiLocale) -> &'static str {
    match field {
        DnsScope::Live => tr(
            loc,
            "只修改本次连接，重新连接时使用已保存的设置。",
            "Changes apply only to this session. Reconnecting uses the saved settings.",
        ),
        DnsScope::Saved => tr(
            loc,
            "只保存到连接配置，本次连接不变。下次连接时生效。",
            "Only the saved profile changes. It takes effect on the next connection.",
        ),
    }
}

fn addresses(list: &[IpAddr], loc: UiLocale) -> String {
    if list.is_empty() {
        return tr(loc, "无地址", "No addresses").into();
    }
    list.iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join(", ")
}

fn family(family: &DnsFamily, loc: UiLocale) -> String {
    let automatic = family.uses_automatic();
    if automatic && family.servers().is_empty() {
        return tr(loc, "自动", "Automatic").into();
    }
    let values = addresses(family.servers(), loc);
    if automatic {
        format!("{} + {}", tr(loc, "自动", "Automatic"), values)
    } else {
        values
    }
}

fn policy(state: &DnsPolicy, loc: UiLocale) -> String {
    let mut lines = Vec::new();
    for (name, settings) in [("IPv4", state.ipv4()), ("IPv6", state.ipv6())] {
        if let Some(settings) = settings {
            lines.push(format!("{name}  {}", family(settings, loc)));
        }
    }
    lines.join("\n")
}

pub(super) fn summary(review: &DnsReview, field: DnsScope, loc: UiLocale) -> String {
    let values = policy(review.policy(field), loc);
    let active = review
        .effective()
        .map(|v| addresses(v, loc))
        .unwrap_or_else(|| tr(loc, "无法读取", "Unavailable").into());
    let note = review
        .issue(field)
        .map_or_else(|| scope(field, loc), |e| issue(e, loc));
    let label = tr(loc, "设备报告的 DNS", "DNS reported by the device");
    format!("{values}\n{label}  {active}\n{note}")
}

fn provider(preset: Option<DnsPreset>, loc: UiLocale) -> &'static str {
    match preset {
        Some(DnsPreset::Cloudflare) => tr(loc, "Cloudflare 公共 DNS", "Cloudflare DNS"),
        Some(DnsPreset::Google) => tr(loc, "Google 公共 DNS", "Google Public DNS"),
        Some(DnsPreset::Quad9) => tr(loc, "Quad9 公共 DNS", "Quad9 DNS"),
        Some(DnsPreset::AliDns) => tr(loc, "阿里云公共 DNS", "AliDNS"),
        Some(DnsPreset::AutomaticDhcp) => {
            tr(loc, "网络自动提供的 DNS", "DNS supplied by the network")
        }
        None => tr(loc, "上一次的 DNS 设置", "Previous DNS settings"),
    }
}

pub(super) fn title(scope: DnsScope, undo: bool, loc: UiLocale) -> &'static str {
    match (scope, undo) {
        (DnsScope::Live, false) => tr(loc, "更改本次连接的 DNS？", "Change DNS for this session?"),
        (DnsScope::Saved, false) => tr(loc, "保存 DNS 到连接配置？", "Save DNS to this profile?"),
        (DnsScope::Live, true) => tr(
            loc,
            "撤销本次连接的 DNS 更改？",
            "Undo the live DNS change?",
        ),
        (DnsScope::Saved, true) => tr(
            loc,
            "恢复已保存的 DNS 设置？",
            "Restore the saved DNS settings?",
        ),
    }
}

pub(super) fn review(change: &DnsChange, preset: Option<DnsPreset>, loc: UiLocale) -> String {
    let device_id = change.before().device();
    let before = policy(change.before().policy(change.scope()), loc);
    let after = policy(change.after(), loc);
    let risk = tr(
        loc,
        "域名查询可能交给所列服务商或网络指定的服务器，内网名称解析可能受影响。其他连接也会影响实际解析。不会重新连接或联网测试。",
        "DNS queries may reach the listed provider or network resolvers. Private names may stop resolving. Other connections also affect DNS. No reconnect or online test will run.",
    );
    let mut sections = vec![
        format!("{}\n{}", device(device_id), device_id.uuid()),
        scope(change.scope(), loc).to_owned(),
        format!("{}\n{before}", tr(loc, "更改前", "Before")),
        format!("{}\n{after}", provider(preset, loc)),
        risk.to_owned(),
    ];
    if preset.is_some() {
        sections.push(tr(loc,
            "可在本次使用 Studio 期间撤销最近一次更改。连接或配置已变化时无法撤销。",
            "Undo is available for the last change in this Studio session while the connection and settings remain unchanged.").into());
    }
    sections.join("\n\n")
}

pub(super) fn success(field: DnsScope, verified: bool, loc: UiLocale) -> &'static str {
    match (field, verified) {
        (DnsScope::Saved, _) => tr(
            loc,
            "已读回保存的 DNS 设置，本次连接未改变。",
            "Saved DNS verified. This connection is unchanged.",
        ),
        (DnsScope::Live, true) => tr(
            loc,
            "已读回本次连接的 DNS 设置和设备报告，未测试联网。",
            "Live DNS settings and the device report were verified. Connectivity was not tested.",
        ),
        (DnsScope::Live, false) => tr(
            loc,
            "设置已写入，但设备报告的 DNS 尚不一致，请核对或撤销。",
            "The setting was applied but the reported servers differ. Review or undo the change.",
        ),
    }
}

pub(super) fn issue(issue: DnsIssue, loc: UiLocale) -> &'static str {
    use DnsIssue::*;
    match issue {
        Unavailable => tr(
            loc,
            "网络管理服务不可用，无法检查连接。",
            "NetworkManager is unavailable. Connections cannot be checked.",
        ),
        Unsupported => tr(
            loc,
            "需要支持版本检查的 NetworkManager 1.44 或更新版本。",
            "Requires NetworkManager 1.44 or newer with version checks.",
        ),
        Ambiguous => tr(
            loc,
            "同一配置涉及多个设备，无法确认唯一目标。",
            "The profile does not identify one device.",
        ),
        Complex => tr(
            loc,
            "已保留自定义解析、隧道或受管认证设置，此连接不支持快速预设。",
            "Custom DNS, tunnels or managed authentication are preserved. Quick presets are unavailable.",
        ),
        Manual => tr(
            loc,
            "手动地址配置无法直接改为自动 DNS。",
            "Manual addressing cannot switch directly to automatic DNS.",
        ),
        Unknown => tr(
            loc,
            "无法完整核对设备的 DNS 配置，已阻止更改。",
            "The device DNS configuration could not be verified. Changes are blocked.",
        ),
        Session => tr(
            loc,
            "无法确认本地登录或连接状态，已阻止更改。",
            "Local session or connection state is uncertain. Changes are blocked.",
        ),
        Remote => tr(
            loc,
            "检测到远程登录或其他连接，已阻止更改。",
            "Remote access or other connections were detected. Changes are blocked.",
        ),
        Permission => tr(
            loc,
            "缺少更改此连接所需的授权。",
            "Authorization is required to change this connection.",
        ),
        Unsaved => tr(
            loc,
            "此配置是临时配置或包含未保存的更改，无法覆盖。",
            "Temporary profiles and unsaved changes cannot be overwritten.",
        ),
        Changed => tr(
            loc,
            "目标或配置已改变，请重新选择并核对。",
            "The target or settings changed. Select and review again.",
        ),
        Busy => tr(
            loc,
            "另一个 DNS 操作正在进行。",
            "Another DNS operation is in progress.",
        ),
        Unchanged => tr(loc, "此设置已在使用。", "This setting is already selected."),
        Cancelled => tr(loc, "已取消授权。", "Authorization was cancelled."),
        Failed => tr(
            loc,
            "网络管理服务未接受请求，已重新检查设置。",
            "NetworkManager rejected the request. Settings were rechecked.",
        ),
        Timeout => tr(
            loc,
            "请求超时，结果不确定。请刷新并核对设置。",
            "The request timed out. Refresh and verify the settings.",
        ),
        Unverified => tr(
            loc,
            "未能核实更改结果。已停止写入，请核对当前设置。",
            "The result could not be verified. No retry was sent. Review current settings.",
        ),
    }
}
