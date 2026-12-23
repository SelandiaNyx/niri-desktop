//! Shared NetworkManager state helpers, pure locale formatters, and list cleanup for
//! `network_remote::wifi_interfaces`.

use std::cell::RefCell;
use std::rc::{Rc, Weak};

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{DnsPreset, NetworkManagerClient, NetworkStatus, WifiAccessPoint, WifiSecurity};

pub(super) type NetUiRenderer = Rc<dyn Fn(Option<&NetworkStatus>, &[WifiAccessPoint])>;
pub(super) type NetUiRendererSlot = Rc<RefCell<Option<NetUiRenderer>>>;
pub(super) type NetUiRendererWeakSlot = Weak<RefCell<Option<NetUiRenderer>>>;

/// Helper to read both status and visible AP list without masking D-Bus errors as offline/empty.
pub(super) async fn fetch_nm_state_checked(
    nm: &NetworkManagerClient,
    fetch_aps: bool,
) -> Result<(NetworkStatus, Vec<WifiAccessPoint>), String> {
    let st = nm
        .status()
        .await
        .map_err(|e| format!("NetworkManager status error: {e}"))?;
    let aps = if fetch_aps && st.wifi_enabled {
        nm.list_access_points()
            .await
            .map_err(|e| format!("Wi-Fi AP list error: {e}"))?
    } else {
        Vec::new()
    };
    Ok((st, aps))
}

/// Locale-pure field prefixes for active interface rows (prevents CJK `：` leaking into `en_US`).
pub(in crate::domains::network_remote) fn iface_label_prefixes(locale: UiLocale) -> (&'static str, &'static str, &'static str) {
    (
        tr(locale, "IPv4：", "IPv4:"),
        tr(locale, "DNS：", "DNS:"),
        tr(locale, "IPv6：", "IPv6:"),
    )
}

pub(in crate::domains::network_remote) fn format_profiles_count_badge(count: usize, locale: UiLocale) -> String {
    match locale {
        UiLocale::ZhCn => format!("已保存 {count} 项"),
        UiLocale::EnUs => format!("{count} Saved"),
    }
}

pub(in crate::domains::network_remote) fn connection_type_label(conn_type: &str, locale: UiLocale) -> &'static str {
    match conn_type.trim().to_ascii_lowercase().as_str() {
        "802-11-wireless" | "wifi" => "Wi-Fi",
        "802-3-ethernet" | "ethernet" => tr(locale, "有线网卡", "Ethernet"),
        "wireguard" => "WireGuard",
        "vpn" => "VPN",
        "tun" => tr(locale, "虚拟隧道", "Tunnel"),
        "bridge" => tr(locale, "网桥", "Bridge"),
        "vlan" => tr(locale, "虚拟局域网", "VLAN"),
        _ => tr(locale, "网络连接", "Network"),
    }
}

pub(super) fn connection_icon_name(conn_type: &str) -> &'static str {
    match conn_type.trim().to_ascii_lowercase().as_str() {
        "802-11-wireless" | "wifi" => "network-wireless-symbolic",
        "wireguard" | "vpn" | "tun" => "network-vpn-symbolic",
        _ => "network-wired-activated-symbolic",
    }
}

pub(in crate::domains::network_remote) fn dns_preset_button_label(preset: DnsPreset, locale: UiLocale) -> &'static str {
    match (preset, locale) {
        (DnsPreset::AutomaticDhcp, UiLocale::ZhCn) => "自动",
        (DnsPreset::AutomaticDhcp, UiLocale::EnUs) => "Auto",
        (DnsPreset::Cloudflare, _) => "1.1.1.1",
        (DnsPreset::Quad9, _) => "9.9.9.9",
        (DnsPreset::Google, _) => "8.8.8.8",
        (DnsPreset::AliDns, _) => "223.5.5.5",
    }
}

pub(in crate::domains::network_remote) fn dns_preset_tooltip(preset: DnsPreset, locale: UiLocale) -> &'static str {
    match (preset, locale) {
        (DnsPreset::AutomaticDhcp, UiLocale::ZhCn) => {
            "恢复使用路由器或 DHCP 自动分配的 DNS 服务器"
        }
        (DnsPreset::Cloudflare, UiLocale::ZhCn) => {
            "将当前网络连接切换为 1.1.1.1 / 1.0.0.1 公共 DNS 解析"
        }
        (DnsPreset::Quad9, UiLocale::ZhCn) => {
            "将当前网络连接切换为 9.9.9.9 / 149.112.112.112 安全防护 DNS"
        }
        (DnsPreset::Google, UiLocale::ZhCn) => {
            "将当前网络连接切换为 8.8.8.8 / 8.8.4.4 公共 DNS 解析"
        }
        (DnsPreset::AliDns, UiLocale::ZhCn) => {
            "将当前网络连接切换为 223.5.5.5 / 223.6.6.6 低延迟国内 DNS"
        }
        (DnsPreset::AutomaticDhcp, UiLocale::EnUs) => {
            "Restore automatic DHCP-provided DNS servers"
        }
        (DnsPreset::Cloudflare, UiLocale::EnUs) => {
            "Switch active connection to Cloudflare DNS (1.1.1.1 / 1.0.0.1)"
        }
        (DnsPreset::Quad9, UiLocale::EnUs) => {
            "Switch active connection to Quad9 security DNS (9.9.9.9 / 149.112.112.112)"
        }
        (DnsPreset::Google, UiLocale::EnUs) => {
            "Switch active connection to Google Public DNS (8.8.8.8 / 8.8.4.4)"
        }
        (DnsPreset::AliDns, UiLocale::EnUs) => {
            "Switch active connection to AliDNS (223.5.5.5 / 223.6.6.6)"
        }
    }
}

pub(in crate::domains::network_remote) fn interface_kind_label(kind: &str, locale: UiLocale) -> &'static str {
    match kind.trim().to_ascii_lowercase().as_str() {
        "ethernet" => tr(locale, "有线网卡", "Ethernet"),
        "wifi" => tr(locale, "无线网卡", "Wi-Fi"),
        "bridge" => tr(locale, "网桥", "Bridge"),
        "wireguard" | "vpn" | "tun" => tr(locale, "虚拟隧道", "Tunnel"),
        "dns" => tr(locale, "系统解析", "System DNS"),
        _ => tr(locale, "网络接口", "Interface"),
    }
}

pub(in crate::domains::network_remote) fn security_badge_str(sec: WifiSecurity, locale: UiLocale) -> &'static str {
    match (sec, locale) {
        (WifiSecurity::Open, UiLocale::ZhCn) => "开放网络",
        (WifiSecurity::Wep, UiLocale::ZhCn) => "基础加密",
        (WifiSecurity::Wpa2, UiLocale::ZhCn) => "个人加密",
        (WifiSecurity::Wpa3, UiLocale::ZhCn) => "增强加密",
        (WifiSecurity::Enterprise, UiLocale::ZhCn) => "企业认证",
        (WifiSecurity::Open, UiLocale::EnUs) => "Open",
        (WifiSecurity::Wep, UiLocale::EnUs) => "WEP",
        (WifiSecurity::Wpa2, UiLocale::EnUs) => "WPA2",
        (WifiSecurity::Wpa3, UiLocale::EnUs) => "WPA3-SAE",
        (WifiSecurity::Enterprise, UiLocale::EnUs) => "802.1X",
    }
}

pub(super) fn clear_list_after(list: &gtk4::Box, keep: usize) {
    let mut cur = list.first_child();
    let mut idx = 0_usize;
    while let Some(child) = cur {
        let next = child.next_sibling();
        if idx >= keep {
            list.remove(&child);
        }
        idx += 1;
        cur = next;
    }
}

