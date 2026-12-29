//! Network interface probing, bounded `/etc/resolv.conf` parsing, and `nmcli device show` parser.
//!
//! # Responsibilities
//! - Parses `nmcli -t device show` including escaped colons, indexed keys, and `IP6.DNS`.
//! - Reads `/etc/resolv.conf` strictly bounded (`64 KiB`, `reject_symlink = false` for systemd-resolved).
//! - Selects primary uplink interfaces for display and DNS switching.
//!
//! # Non-Responsibilities
//! - Does NOT modify NetworkManager connections or invoke Polkit (`dns_and_remote.rs`).

use std::collections::BTreeSet;
use std::fs;
use std::net::{IpAddr, Ipv6Addr};
use std::path::Path;

use super::NetworkInterfaceSummary;
use super::dns_and_remote::validate_nm_connection_name;

const MAX_RESOLV_CONF_BYTES: usize = 64 * 1024;
const MAX_SYSFS_ATTR_BYTES: usize = 4 * 1024;

fn unescape_nmcli_value(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut chars = raw.chars();
    while let Some(ch) = chars.next() {
        if ch == '\\' {
            match chars.next() {
                Some(':') => out.push(':'),
                Some('\\') => out.push('\\'),
                Some(other) => {
                    out.push('\\');
                    out.push(other);
                }
                None => out.push('\\'),
            }
        } else {
            out.push(ch);
        }
    }
    out
}

fn normalize_nmcli_field(raw: &str) -> Option<String> {
    let unescaped = unescape_nmcli_value(raw);
    let trimmed = unescaped.trim();
    if trimmed.is_empty() || trimmed == "--" {
        None
    } else {
        Some(trimmed.to_string())
    }
}

fn push_unique(list: &mut Vec<String>, item: String) {
    if !list.iter().any(|existing| existing == &item) {
        list.push(item);
    }
}

fn is_valid_nameserver_token(token: &str) -> bool {
    if token.parse::<IpAddr>().is_ok() {
        return true;
    }
    if let Some((addr, zone)) = token.split_once('%') {
        return !zone.is_empty()
            && addr.parse::<Ipv6Addr>().is_ok()
            && zone
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'));
    }
    false
}

/// Parse `nameserver <ip>` entries from `/etc/resolv.conf`, ignoring comments and duplicates.
pub fn parse_resolv_conf_nameservers(raw: &str) -> Vec<String> {
    let mut out = Vec::new();
    for line in raw.lines() {
        let uncommented = line.split(['#', ';']).next().unwrap_or("").trim();
        if uncommented.is_empty() {
            continue;
        }
        let mut parts = uncommented.split_whitespace();
        if parts.next() == Some("nameserver")
            && let Some(addr) = parts.next()
            && is_valid_nameserver_token(addr)
        {
            push_unique(&mut out, addr.to_string());
        }
    }
    out
}

fn flush_nmcli_block(
    current: &mut Option<NetworkInterfaceSummary>,
    out: &mut Vec<NetworkInterfaceSummary>,
) {
    let Some(entry) = current.take() else {
        return;
    };
    if entry.device.is_empty()
        || entry.device == "lo"
        || entry.kind.eq_ignore_ascii_case("loopback")
    {
        return;
    }
    out.push(entry);
}

/// Parse `nmcli -t -f ... device show` output into structured [`NetworkInterfaceSummary`] records.
///
/// Handles indexed keys (`IP4.ADDRESS[1]`, `IP4.DNS[1]`, `IP6.DNS[1]`, `IP6.ADDRESS[1]`), unescapes
/// `nmcli -t` escaped colons (`\:`) in MAC and IPv6 addresses, and skips loopback (`lo`) entries.
pub fn parse_nmcli_device_show(raw: &str) -> Vec<NetworkInterfaceSummary> {
    let mut out = Vec::new();
    let mut current: Option<NetworkInterfaceSummary> = None;

    for raw_line in raw.lines() {
        let line = raw_line.trim();
        if line.is_empty() {
            flush_nmcli_block(&mut current, &mut out);
            continue;
        }
        let Some((raw_key, raw_val)) = line.split_once(':') else {
            continue;
        };
        let base_key = raw_key.trim().split('[').next().unwrap_or("").trim();
        if base_key == "GENERAL.DEVICE"
            && current.as_ref().is_some_and(|c| !c.device.is_empty())
        {
            flush_nmcli_block(&mut current, &mut out);
        }

        let entry = current.get_or_insert_with(NetworkInterfaceSummary::default);
        match base_key {
            "GENERAL.DEVICE" => {
                if let Some(val) = normalize_nmcli_field(raw_val) {
                    entry.device = val;
                }
            }
            "GENERAL.TYPE" => {
                if let Some(val) = normalize_nmcli_field(raw_val) {
                    entry.kind = val;
                }
            }
            "GENERAL.STATE" => {
                if let Some(val) = normalize_nmcli_field(raw_val) {
                    entry.state = val;
                }
            }
            "GENERAL.CONNECTION" => {
                if let Some(val) = normalize_nmcli_field(raw_val) {
                    entry.connection = val;
                }
            }
            "GENERAL.HWADDR" => {
                entry.mac = normalize_nmcli_field(raw_val);
            }
            "IP4.ADDRESS" => {
                if let Some(val) = normalize_nmcli_field(raw_val) {
                    push_unique(&mut entry.ipv4_addrs, val);
                }
            }
            "IP4.GATEWAY" => {
                entry.gateway = normalize_nmcli_field(raw_val);
            }
            "IP4.DNS" | "IP6.DNS" => {
                if let Some(val) = normalize_nmcli_field(raw_val)
                    && is_valid_nameserver_token(&val)
                {
                    push_unique(&mut entry.dns_servers, val);
                }
            }
            "IP6.ADDRESS" => {
                if let Some(val) = normalize_nmcli_field(raw_val) {
                    push_unique(&mut entry.ipv6_addrs, val);
                }
            }
            _ => {}
        }
    }

    flush_nmcli_block(&mut current, &mut out);
    out
}

pub(super) fn probe_network_interfaces_fallback(
    sys_net_dir: &Path,
    resolv_conf_path: &Path,
) -> Vec<NetworkInterfaceSummary> {
    let dns_servers =
        crate::fs_safe::read_string_bounded_strict(resolv_conf_path, MAX_RESOLV_CONF_BYTES, false)
            .map(|raw| parse_resolv_conf_nameservers(&raw))
            .unwrap_or_default();

    let mut names = BTreeSet::new();
    if let Ok(entries) = fs::read_dir(sys_net_dir) {
        for entry in entries.flatten() {
            let Some(name) = entry.file_name().to_str().map(ToOwned::to_owned) else {
                continue;
            };
            if name != "lo" && !name.is_empty() {
                names.insert(name);
            }
        }
    }

    let mut summaries = Vec::new();
    for dev in names {
        let dev_dir = sys_net_dir.join(&dev);
        let operstate = crate::fs_safe::read_string_bounded_strict(
            &dev_dir.join("operstate"),
            MAX_SYSFS_ATTR_BYTES,
            false,
        )
        .map(|s| s.trim().to_string())
        .unwrap_or_else(|_| "unknown".to_string());
        let mac = crate::fs_safe::read_string_bounded_strict(
            &dev_dir.join("address"),
            MAX_SYSFS_ATTR_BYTES,
            false,
        )
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty() && s != "00:00:00:00:00:00");
        let kind = if dev_dir.join("wireless").is_dir() {
            "wifi".to_string()
        } else if dev_dir.join("bridge").is_dir() {
            "bridge".to_string()
        } else if dev_dir.join("device").exists() {
            "ethernet".to_string()
        } else {
            "virtual".to_string()
        };

        summaries.push(NetworkInterfaceSummary {
            device: dev,
            kind,
            state: operstate,
            connection: String::new(),
            ipv4_addrs: Vec::new(),
            ipv6_addrs: Vec::new(),
            gateway: None,
            dns_servers: Vec::new(),
            mac,
        });
    }

    if !dns_servers.is_empty() {
        let mut attached = false;
        for iface in &mut summaries {
            if iface.state.eq_ignore_ascii_case("up") {
                iface.dns_servers = dns_servers.clone();
                attached = true;
            }
        }
        if !attached {
            if let Some(first_phys) = summaries
                .iter_mut()
                .find(|i| matches!(i.kind.as_str(), "ethernet" | "wifi"))
            {
                first_phys.dns_servers = dns_servers;
            } else {
                summaries.push(NetworkInterfaceSummary {
                    device: "resolv.conf".to_string(),
                    kind: "dns".to_string(),
                    state: "configured".to_string(),
                    connection: String::new(),
                    ipv4_addrs: Vec::new(),
                    ipv6_addrs: Vec::new(),
                    gateway: None,
                    dns_servers,
                    mac: None,
                });
            }
        }
    }

    summaries
}

/// Probe active network interfaces, IPs, gateways, and DNS resolvers directly via `zbus`
/// `org.freedesktop.NetworkManager` (zero `nmcli` spawns), skipping `lo` and falling back cleanly
/// to `/sys/class/net` + bounded `/etc/resolv.conf` if NetworkManager D-Bus is unavailable.
pub async fn probe_network_interfaces() -> Vec<NetworkInterfaceSummary> {
    if let Ok(mut parsed) = crate::dbus_services::probe_nm_devices_dbus().await
        && !parsed.is_empty()
    {
        if parsed.iter().all(|i| i.dns_servers.is_empty())
            && let Ok(resolv_raw) = tokio::task::spawn_blocking(|| {
                crate::fs_safe::read_string_bounded_strict(
                    Path::new("/etc/resolv.conf"),
                    MAX_RESOLV_CONF_BYTES,
                    false,
                )
            })
            .await
            .unwrap_or_else(|_| Err(std::io::Error::other("join error")))
        {
            let fallback_dns = parse_resolv_conf_nameservers(&resolv_raw);
            if !fallback_dns.is_empty()
                && let Some(primary) = parsed
                    .iter_mut()
                    .find(|i| is_connected_interface(i) && !is_external_virtual_bridge(i))
            {
                primary.dns_servers = fallback_dns;
            }
        }
        return parsed;
    }

    tokio::task::spawn_blocking(|| {
        probe_network_interfaces_fallback(
            Path::new("/sys/class/net"),
            Path::new("/etc/resolv.conf"),
        )
    })
    .await
    .unwrap_or_default()
}

fn is_connected_interface(iface: &NetworkInterfaceSummary) -> bool {
    let st = iface.state.to_ascii_lowercase();
    if st.contains("disconnected") || st.contains("unavailable") || st.contains("unmanaged") {
        return false;
    }
    st.contains("connected")
        || st == "up"
        || st == "configured"
        || !iface.ipv4_addrs.is_empty()
        || iface.gateway.is_some()
}

fn is_external_virtual_bridge(iface: &NetworkInterfaceSummary) -> bool {
    if iface.state.contains("(externally)") {
        return true;
    }
    iface.kind == "bridge"
        && iface.gateway.is_none()
        && (iface.device.starts_with("docker")
            || iface.device.starts_with("br-")
            || iface.device.starts_with("virbr")
            || iface.device.starts_with("waydroid")
            || iface.device.starts_with("podman")
            || iface.device.starts_with("veth"))
}

fn interface_display_priority(iface: &NetworkInterfaceSummary) -> (u8, u8, u8) {
    let has_gw = u8::from(iface.gateway.is_some());
    let kind_prio = match iface.kind.as_str() {
        "ethernet" | "wifi" => 3,
        "wireguard" | "vpn" | "tun" => 2,
        "dns" => 1,
        _ => 0,
    };
    let has_conn = u8::from(!iface.connection.trim().is_empty());
    (has_gw, kind_prio, has_conn)
}

/// Select active interfaces for clean UI display, prioritizing real uplinks over external virtual bridges.
pub fn select_display_interfaces(
    interfaces: &[NetworkInterfaceSummary],
) -> Vec<&NetworkInterfaceSummary> {
    let mut primary: Vec<&NetworkInterfaceSummary> = interfaces
        .iter()
        .filter(|i| is_connected_interface(i) && !is_external_virtual_bridge(i))
        .collect();

    if primary.is_empty() {
        primary = interfaces
            .iter()
            .filter(|i| is_connected_interface(i) || !i.dns_servers.is_empty())
            .collect();
    }

    primary.sort_by(|a, b| {
        interface_display_priority(b)
            .cmp(&interface_display_priority(a))
            .then_with(|| a.device.cmp(&b.device))
    });
    primary
}

/// Display ranking only. A gateway or interface kind cannot authorize a
/// DNS update. Only a selected, manager-bound DNS target can be changed.
pub fn primary_active_nm_connection(
    interfaces: &[NetworkInterfaceSummary],
) -> Option<&NetworkInterfaceSummary> {
    interfaces
        .iter()
        .filter(|i| {
            is_connected_interface(i)
                && !is_external_virtual_bridge(i)
                && validate_nm_connection_name(&i.connection).is_ok()
        })
        .max_by_key(|i| {
            let has_gw = u8::from(i.gateway.is_some());
            let is_phys = u8::from(matches!(i.kind.as_str(), "ethernet" | "wifi"));
            let not_tunnel = u8::from(!matches!(i.kind.as_str(), "wireguard" | "vpn" | "tun"));
            (has_gw, is_phys, not_tunnel)
        })
}
