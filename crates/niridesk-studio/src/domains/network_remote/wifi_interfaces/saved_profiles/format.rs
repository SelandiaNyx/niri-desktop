//! Localized profile review and feedback. Only fixed error classes reach
//! the UI. Human-readable labels are sanitized for display only and must
//! never be used as NetworkManager object identities.

use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::net_advanced::profiles::{Action, Issue};

/// Maximum visible Unicode scalar values for saved profile display names.
pub(super) const PROFILE_NAME_MAX_CHARS: usize = 64;
/// Maximum visible Unicode scalar values for profile UUID tooltips.
pub(super) const PROFILE_UUID_MAX_CHARS: usize = 64;
/// Maximum visible Unicode scalar values for bound network device names.
pub(super) const PROFILE_DEVICE_MAX_CHARS: usize = 48;

pub(super) use crate::domains::sanitize::sanitize_single_line as sanitize_profile_display_text;

/// Sanitize a saved profile name for display.
///
/// Returns `(display_name, is_real_name)`. Only tag the GTK label with `.nd-user-content` when
/// `is_real_name` is `true`, keeping the localized fallback strictly under single-language audits.
pub(super) fn format_profile_name_display(raw_name: &str, loc: UiLocale) -> (String, bool) {
    let cleaned = sanitize_profile_display_text(raw_name, PROFILE_NAME_MAX_CHARS);
    if cleaned.is_empty() {
        (tr(loc, "未命名配置", "Unnamed Profile").to_string(), false)
    } else {
        (cleaned, true)
    }
}

/// Sanitize a bound network device name (e.g. `wlan0`, `enp3s0`) for display.
pub(super) fn format_profile_device_display(raw_device: &str) -> String {
    sanitize_profile_display_text(raw_device, PROFILE_DEVICE_MAX_CHARS)
}

/// Sanitize a saved profile UUID for tooltip display.
pub(super) fn format_profile_uuid_tooltip(raw_uuid: &str) -> String {
    sanitize_profile_display_text(raw_uuid, PROFILE_UUID_MAX_CHARS)
}

pub(in crate::domains::network_remote::wifi_interfaces) fn issue(
    loc: UiLocale,
    reason: Issue,
) -> &'static str {
    use Issue::*;
    match reason {
        Unavailable => tr(
            loc,
            "无法访问网络管理服务。",
            "NetworkManager is unavailable.",
        ),
        Unsupported => tr(
            loc,
            "当前服务无法核对配置版本，仅供查看。",
            "This service cannot verify profile versions. Read-only.",
        ),
        Incomplete => tr(
            loc,
            "未能核对全部配置或活动连接。已暂停更改，请刷新。",
            "Some profiles or active connections could not be verified. Refresh before making changes.",
        ),
        Changed => tr(
            loc,
            "配置、设备或连接已变化，请刷新后重新审阅。",
            "The profile, device or connection changed. Refresh and review again.",
        ),
        Busy => tr(
            loc,
            "另一项网络操作尚未完成。",
            "Another network change is in progress.",
        ),
        Transition => tr(
            loc,
            "网络正在切换，请稍后刷新。",
            "The network is changing. Refresh shortly.",
        ),
        Unsaved => tr(
            loc,
            "这是临时配置或存在未保存的修改，保持原状。",
            "This profile is temporary or has unsaved edits. It will be left intact.",
        ),
        Complex => tr(
            loc,
            "此配置有额外依赖或特殊选项，仅供查看。",
            "This profile has dependencies or special settings. Read-only.",
        ),
        VpnPolicy => tr(
            loc,
            "此类隧道由基础连接决定是否自动启动。",
            "The underlying connection controls automatic startup for this VPN.",
        ),
        DeviceSelection => tr(
            loc,
            "请核对网线、设备和连接策略。仅可使用唯一可用的接口。",
            "Check the link, device and connection policy. One available interface is required.",
        ),
        Occupied => tr(
            loc,
            "接口已有其他连接。切换前请先审阅并断开该连接。",
            "The interface is in use. Review and disconnect its current profile before switching.",
        ),
        AccessPoint => tr(
            loc,
            "无法核实唯一匹配的无线接入点及其安全方式。请刷新后重试。",
            "A single matching access point and its security settings could not be verified. Refresh and retry.",
        ),
        Volatile => tr(
            loc,
            "当前生效配置与保存版本不同，断开可能丢失临时设置。已保留当前连接。",
            "Live settings differ from the saved profile. Disconnecting could lose temporary edits. The link was left intact.",
        ),
        NoRadio => tr(loc, "未检测到无线网卡。", "No Wi-Fi adapter was found."),
        RadioBlocked => tr(
            loc,
            "无线硬件已锁定，保留当前状态。",
            "Wi-Fi is hardware blocked. The current state is unchanged.",
        ),
        WifiOff => tr(loc, "无线网络开关已关闭。", "Wi-Fi is turned off."),
        WifiRestricted => tr(
            loc,
            "此网络的认证或安全方式不支持直接连接。",
            "This network needs a different authentication or security method.",
        ),
        SavedChoice => tr(
            loc,
            "已有同名配置。请在已保存的网络配置中选择具体连接。",
            "A saved profile has this name. Choose the connection in Saved Network Profiles.",
        ),
        BadPassphrase => tr(
            loc,
            "密码格式不符合此网络的认证要求。",
            "The passphrase format does not match this network.",
        ),
        ScanUnavailable => tr(
            loc,
            "未能核实扫描完成。显示网络管理服务提供的缓存。",
            "Scan completion was not verified. Showing the NetworkManager cache.",
        ),
        NeedsRefresh => tr(
            loc,
            "此接入点已过期，请重新扫描。",
            "This access point is stale. Scan again.",
        ),
        Protected => tr(
            loc,
            "无法确认唯一的基础连接或存在依赖，已阻止切换。",
            "The uplink is ambiguous or has dependencies. Switching is blocked.",
        ),
        Remote => tr(
            loc,
            "检测到远程会话或连接，已阻止网络更改。",
            "Remote access was detected. Network changes are blocked.",
        ),
        Session => tr(
            loc,
            "无法确认本地会话和远程连接状态，已阻止更改。",
            "Local session or remote access could not be verified. Changes are blocked.",
        ),
        Permission => tr(
            loc,
            "当前权限不足，无法安全更改此配置。",
            "Current permissions do not allow a safe change.",
        ),
        Cancelled => tr(loc, "授权已取消。", "Authorization was cancelled."),
        Failed => tr(
            loc,
            "网络管理服务拒绝了请求，请刷新核对。",
            "NetworkManager rejected the request. Refresh to check the state.",
        ),
        Timeout => tr(
            loc,
            "读取超时，请刷新。",
            "Reading timed out. Refresh to retry.",
        ),
        Unverified => tr(
            loc,
            "请求可能已执行，未能核实结果。请先刷新，不要重复操作。",
            "The change may have applied. Refresh to verify before trying again.",
        ),
        Unchanged => tr(
            loc,
            "当前状态已符合请求，请刷新。",
            "The requested state is already set. Refresh to view it.",
        ),
    }
}

pub(super) fn title(loc: UiLocale, action: Action, undo: bool) -> &'static str {
    if undo {
        return tr(loc, "撤销上一次网络更改？", "Undo the last network change?");
    }
    match action {
        Action::Automatic(true) => tr(loc, "保存自动连接偏好？", "Save autoconnect preference?"),
        Action::Automatic(false) => tr(loc, "关闭自动连接？", "Turn off autoconnect?"),
        Action::Connect => tr(loc, "启用所选连接？", "Activate this connection?"),
        Action::Disconnect => tr(loc, "断开所选连接？", "Disconnect this connection?"),
    }
}

pub(super) fn impact(loc: UiLocale, action: Action, active: bool, shared: bool) -> String {
    let change = match action {
        Action::Automatic(true) if !active => tr(
            loc,
            "允许以后自动连接。此次只保存偏好，首次仍需手动连接。",
            "Allow future automatic connections. Only the preference is saved now. Connect manually the first time.",
        ),
        Action::Automatic(true) => tr(
            loc,
            "允许以后自动连接，不重新连接当前设备。",
            "Allow future automatic connections without reconnecting the current device.",
        ),
        Action::Automatic(false) => tr(
            loc,
            "停止自动连接，保留配置、凭据和当前连接。以后仍可手动连接。",
            "Stop automatic connections. Keep the profile, credentials and current connection. Manual connections remain available.",
        ),
        Action::Connect => tr(
            loc,
            "此隧道可能接管默认路由和域名解析，现有连接可能中断。连接成功不保证流量已加密。",
            "The tunnel may change the default route and DNS. Existing connections may be interrupted. Activation does not prove encryption.",
        ),
        Action::Disconnect => tr(
            loc,
            "断开后，部分流量可能直接发送到基础网络，现有连接可能中断。重新连接可能需要再次验证身份。",
            "Traffic may use the underlying network directly. Existing connections may drop. Reconnecting may require authentication.",
        ),
    };
    describe_effect(loc, action, shared, change)
}

pub(super) fn direct_impact(loc: UiLocale, action: Action, shared: bool, primary: bool) -> String {
    let change = if primary {
        tr(
            loc,
            "此连接承载主要网络流量。断开可能使设备离线并中断其他用户的会话。系统也可能自动选用其他配置。",
            "This connection carries primary traffic. Disconnecting may take the device offline and interrupt other users’ sessions. The system may choose another profile.",
        )
    } else if action == Action::Disconnect {
        tr(
            loc,
            "只断开所选会话，保留已保存的自动连接偏好。系统可能改用其他配置，重新连接可能需要验证身份。",
            "Disconnect only this session and keep the saved autoconnect preference. The system may choose another profile. Reconnecting may require authentication.",
        )
    } else {
        tr(
            loc,
            "在指定的空闲接口上启用已保存的配置，可能改变默认路由和域名解析。重新连接可能需要验证身份。",
            "Activate the saved profile on the selected idle interface. This may change the default route and DNS. Authentication may be required.",
        )
    };
    describe_effect(loc, action, shared, change)
}

fn describe_effect(loc: UiLocale, action: Action, shared: bool, change: &str) -> String {
    let scope = if shared {
        tr(
            loc,
            "此配置可由其他用户使用。",
            "Other users may use this profile.",
        )
    } else {
        tr(
            loc,
            "此配置仅限一位用户使用。",
            "This profile is restricted to one user.",
        )
    };
    let undo = if matches!(action, Action::Automatic(_)) {
        tr(
            loc,
            "仅在版本和连接状态未变时可撤销。",
            "Undo requires the same revision and connection state.",
        )
    } else {
        tr(
            loc,
            "撤销会重新核对配置和接口，无法恢复已中断的会话。",
            "Undo checks the profile and interfaces again. It cannot recover interrupted sessions.",
        )
    };
    [change, scope, undo].join("\n\n")
}

pub(super) fn verified(loc: UiLocale, action: Action) -> &'static str {
    match action {
        Action::Automatic(true) => tr(
            loc,
            "已核实自动连接偏好已保存。",
            "Autoconnect preference saved and verified.",
        ),
        Action::Automatic(false) => tr(
            loc,
            "已核实自动连接已关闭，配置已保留。",
            "Autoconnect is off. The saved profile was verified.",
        ),
        Action::Connect => tr(
            loc,
            "所选连接已激活，尚未验证互联网访问。",
            "The selected connection is active. Internet access has not been tested.",
        ),
        Action::Disconnect => tr(
            loc,
            "已核实所选连接已断开。",
            "The selected connection is disconnected.",
        ),
    }
}
