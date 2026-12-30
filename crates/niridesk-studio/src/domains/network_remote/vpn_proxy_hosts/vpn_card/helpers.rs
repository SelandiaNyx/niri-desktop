//! Sanitize display-only strings and count enabled interfaces or active
//! plugin sessions. Linux interface names are case-sensitive. UUIDs are
//! folded separately and never used alone to submit a network operation.

use std::collections::HashSet;

use niridesk_ipc::UiLocale;
use niridesk_sys::{NmSavedConnection, WireGuardInterfaceInfo};

/// Max visible scalar values for WireGuard interface names and NM device names.
pub(super) const VPN_IFACE_MAX_CHARS: usize = 48;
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
    cleaned.trim().to_string()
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
        if conn.is_vpn_or_tunnel
            && conn.is_active
            && matches!(conn.conn_type.as_str(), "wireguard" | "vpn")
        {
            let dev_key = conn
                .device
                .as_deref()
                .map(normalize_tunnel_key)
                .filter(|s| !s.is_empty());
            if let Some(dev) = dev_key
                && conn.conn_type == "wireguard"
            {
                keys.insert(format!("if:{dev}"));
            } else {
                let uuid = normalize_tunnel_key(&conn.uuid).to_ascii_lowercase();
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
        UiLocale::ZhCn => format!("已开启 {active_count}"),
        UiLocale::EnUs => format!("{active_count} Active"),
    }
}
