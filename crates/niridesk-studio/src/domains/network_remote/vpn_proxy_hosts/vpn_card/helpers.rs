//! Pure display sanitization, deduplication, and single-language copy helpers for
//! `network_remote::vpn_proxy_hosts::vpn_card` (`"net-vpn"`).
//!
//! - **Owns**: Unicode Bidi/control sanitization for untrusted WireGuard/NetworkManager display
//!   strings, deduplicated active-tunnel counting, and localized badge/toast/dialog formatters.
//! - **Does NOT own**: GTK widget construction (`wg_section.rs`, `nm_profiles_section.rs`), async
//!   probing (`mod.rs`), or NetworkManager D-Bus mutations (`niridesk-sys`).
//! - **Safety**: Never apply [`sanitize_vpn_display_text`] to raw UUIDs or identifiers passed back
//!   to NetworkManager D-Bus APIs. Pure, zero `unsafe`, zero panicking paths.

use std::collections::HashSet;

use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{NmSavedConnection, WireGuardInterfaceInfo};

/// Max visible scalar values for WireGuard interface names and NM device names.
pub(super) const VPN_IFACE_MAX_CHARS: usize = 48;
/// Max visible scalar values for NM VPN/tunnel profile display names.
pub(super) const VPN_NAME_MAX_CHARS: usize = 80;
/// Max visible scalar values for WireGuard public keys, endpoints, and NM UUID tooltips.
pub(super) const VPN_META_MAX_CHARS: usize = 96;
/// Max visible scalar values for peer `allowed_ips` summary text.
pub(super) const VPN_ALLOWED_IPS_MAX_CHARS: usize = 160;
/// Max visible scalar values for sanitized backend error messages in toasts.
pub(super) const VPN_ERROR_MAX_CHARS: usize = 240;

use crate::domains::sanitize::is_bidi_or_invisible_format;
pub(super) use crate::domains::sanitize::sanitize_single_line as sanitize_vpn_display_text;

/// Sanitize untrusted text for display, returning `"—"` if empty after stripping controls.
pub(super) fn sanitize_vpn_or_dash(raw: &str, max_chars: usize) -> String {
    let clean = sanitize_vpn_display_text(raw, max_chars);
    if clean.is_empty() {
        "—".to_string()
    } else {
        clean
    }
}

fn normalize_tunnel_key(raw: &str) -> String {
    let cleaned: String = raw
        .chars()
        .filter(|c| !is_bidi_or_invisible_format(*c) && !(c.is_control() && !c.is_whitespace()))
        .collect();
    cleaned.trim().to_ascii_lowercase()
}

/// Deduplicated union of active kernel WireGuard interfaces and active NM VPN/tunnel profiles.
/// Avoids under-counting when e.g. one kernel WireGuard interface and one OpenVPN profile run
/// simultaneously, while avoiding double-counting a single NM-managed WireGuard tunnel.
pub(in crate::domains::network_remote) fn count_active_vpn_tunnels(
    wg_ifaces: &[WireGuardInterfaceInfo],
    nm_conns: &[NmSavedConnection],
) -> usize {
    let mut keys: HashSet<String> = HashSet::new();
    for iface in wg_ifaces {
        if iface.operstate.eq_ignore_ascii_case("up") {
            let name = normalize_tunnel_key(&iface.interface);
            if !name.is_empty() {
                keys.insert(format!("if:{name}"));
            }
        }
    }
    for conn in nm_conns {
        if conn.is_vpn_or_tunnel && conn.is_active {
            let dev_key = conn
                .device
                .as_deref()
                .map(normalize_tunnel_key)
                .filter(|s| !s.is_empty());
            if let Some(dev) = dev_key {
                keys.insert(format!("if:{dev}"));
            } else {
                let uuid = normalize_tunnel_key(&conn.uuid);
                if !uuid.is_empty() {
                    keys.insert(format!("uuid:{uuid}"));
                }
            }
        }
    }
    keys.len()
}

pub(in crate::domains::network_remote) fn format_vpn_active_badge(
    active_count: usize,
    locale: UiLocale,
) -> String {
    match locale {
        UiLocale::ZhCn => format!("活跃隧道 {active_count}"),
        UiLocale::EnUs => format!("{active_count} Active"),
    }
}

pub(super) fn format_listen_port_badge(port: u16, locale: UiLocale) -> String {
    match locale {
        UiLocale::ZhCn => format!("端口 {port}"),
        UiLocale::EnUs => format!("Port {port}"),
    }
}

pub(super) fn format_autoconnect_toast(safe_name: &str, want: bool, locale: UiLocale) -> String {
    match (want, locale) {
        (true, UiLocale::ZhCn) => format!("已为隧道“{safe_name}”开启自动连接。"),
        (false, UiLocale::ZhCn) => format!("已关闭隧道“{safe_name}”的自动连接。"),
        (true, UiLocale::EnUs) => format!("Enabled autoconnect for tunnel \"{safe_name}\"."),
        (false, UiLocale::EnUs) => format!("Disabled autoconnect for tunnel \"{safe_name}\"."),
    }
}

fn sanitize_vpn_error(err: &str, locale: UiLocale) -> String {
    let safe = sanitize_vpn_display_text(err, VPN_ERROR_MAX_CHARS);
    if safe.is_empty() {
        tr(locale, "未知错误", "Unknown error").to_string()
    } else {
        safe
    }
}

pub(super) fn format_autoconnect_error_toast(err: &str, locale: UiLocale) -> String {
    let safe_err = sanitize_vpn_error(err, locale);
    match locale {
        UiLocale::ZhCn => format!("修改自动连接失败：{safe_err}"),
        UiLocale::EnUs => format!("Failed updating autoconnect: {safe_err}"),
    }
}

pub(super) fn format_tunnel_toggle_toast(
    safe_name: &str,
    want_up: bool,
    locale: UiLocale,
) -> String {
    match (want_up, locale) {
        (true, UiLocale::ZhCn) => format!("已启动隧道“{safe_name}”。"),
        (false, UiLocale::ZhCn) => format!("已断开隧道“{safe_name}”。"),
        (true, UiLocale::EnUs) => format!("Connected tunnel \"{safe_name}\"."),
        (false, UiLocale::EnUs) => format!("Disconnected tunnel \"{safe_name}\"."),
    }
}

pub(super) fn format_tunnel_toggle_error_toast(err: &str, locale: UiLocale) -> String {
    let safe_err = sanitize_vpn_error(err, locale);
    match locale {
        UiLocale::ZhCn => format!("隧道切换失败：{safe_err}"),
        UiLocale::EnUs => format!("Failed toggling VPN tunnel: {safe_err}"),
    }
}

pub(super) fn format_disconnect_heading(safe_name: &str, locale: UiLocale) -> String {
    match locale {
        UiLocale::ZhCn => format!("断开 VPN 隧道“{safe_name}”？"),
        UiLocale::EnUs => format!("Disconnect VPN Tunnel \"{safe_name}\"?"),
    }
}
