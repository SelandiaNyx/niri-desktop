//! NetworkManager D-Bus constants, slug mappers, DNS wire encoders, and input validators.

use std::collections::HashMap;
use std::net::{Ipv4Addr, Ipv6Addr};
use std::time::Duration;

use zbus::{OwnedObjectPath, OwnedVariant, Variant};

use super::super::{is_bidi_or_format_char, sanitize_display_text};
use crate::system_ops::SystemOpsError;

pub(super) const NM_BUS: &str = "org.freedesktop.NetworkManager";
pub(super) const NM_PATH: &str = "/org/freedesktop/NetworkManager";
pub(super) const NM_IFACE: &str = "org.freedesktop.NetworkManager";
pub(super) const NM_SETTINGS_PATH: &str = "/org/freedesktop/NetworkManager/Settings";
pub(super) const NM_SETTINGS_IFACE: &str = "org.freedesktop.NetworkManager.Settings";
pub(super) const NM_CONN_IFACE: &str = "org.freedesktop.NetworkManager.Settings.Connection";
pub(super) const NM_ACTIVE_IFACE: &str = "org.freedesktop.NetworkManager.Connection.Active";
pub(super) const NM_DEVICE_IFACE: &str = "org.freedesktop.NetworkManager.Device";
pub(super) const NM_IP4_IFACE: &str = "org.freedesktop.NetworkManager.IP4Config";
pub(super) const NM_IP6_IFACE: &str = "org.freedesktop.NetworkManager.IP6Config";

pub(super) const NM_PROBE_TIMEOUT: Duration = Duration::from_secs(4);
pub(super) const NM_MUTATE_TIMEOUT: Duration = Duration::from_secs(15);

pub(super) const MAX_NM_DEVICES: usize = 64;
pub(super) const MAX_NM_ACTIVE_CONNECTIONS: usize = 64;
pub(super) const MAX_NM_SAVED_CONNECTIONS: usize = 256;
pub(super) const MAX_NM_ADDR_ENTRIES: usize = 64;
pub(super) const MAX_NM_DNS_SERVERS: usize = 32;
pub(super) const MAX_NM_FIELD_CHARS: usize = 64;
pub(super) const MAX_NM_CONN_NAME_CHARS: usize = 128;

pub(super) type NmSettingsMap = HashMap<String, HashMap<String, OwnedVariant>>;

pub(super) fn nm_device_type_slug(device_type: u32) -> &'static str {
    match device_type {
        1 => "ethernet",
        2 => "wifi",
        13 => "bridge",
        14 => "generic",
        16 => "tun",
        29 => "wireguard",
        30 => "loopback",
        _ => "other",
    }
}

pub(super) fn nm_device_state_slug(state: u32) -> &'static str {
    match state {
        100 => "connected",
        40..=90 => "connecting",
        30 => "disconnected",
        20 => "unavailable",
        10 => "unmanaged",
        110..=120 => "disconnected",
        _ => "unknown",
    }
}

pub(super) fn nm_active_state_slug(state: u32) -> &'static str {
    match state {
        2 => "activated",
        1 => "activating",
        3 => "deactivating",
        _ => "deactivated",
    }
}

/// Encode IPv4 DNS strings to NetworkManager's host-endian `u32` wire format (`au`).
pub(super) fn encode_ipv4_dns_u32(servers: &[&str]) -> Vec<u32> {
    servers
        .iter()
        .filter_map(|s| s.trim().parse::<Ipv4Addr>().ok())
        .map(|ip| u32::from_ne_bytes(ip.octets()))
        .collect()
}

/// Encode IPv6 DNS strings to NetworkManager's 16-byte raw octet format (`aay`).
pub(super) fn encode_ipv6_dns_bytes(servers: &[&str]) -> Vec<Vec<u8>> {
    servers
        .iter()
        .filter_map(|s| s.trim().parse::<Ipv6Addr>().ok())
        .map(|ip| ip.octets().to_vec())
        .collect()
}

pub(super) fn classify_nm_dbus_err(err: zbus::Error, op: &str) -> SystemOpsError {
    let detail = err.to_string();
    let lower = detail.to_ascii_lowercase();
    if lower.contains("accessdenied")
        || lower.contains("access denied")
        || lower.contains("not authorized")
        || lower.contains("permissiondenied")
        || lower.contains("permission denied")
        || lower.contains("authentication")
        || lower.contains("insufficient privileges")
    {
        SystemOpsError::PermissionDenied(detail)
    } else {
        SystemOpsError::CommandFailed(format!("{op}: {detail}"))
    }
}

pub(super) fn is_valid_obj_path(path: &OwnedObjectPath) -> bool {
    let s = path.as_str();
    !s.is_empty() && s != "/"
}

pub(super) fn validate_nm_uuid(uuid: &str) -> Result<&str, SystemOpsError> {
    let clean = uuid.trim();
    if clean.is_empty()
        || clean.len() > 64
        || clean.starts_with('-')
        || !clean
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-')
    {
        return Err(SystemOpsError::Validation(format!(
            "invalid NetworkManager connection UUID: {uuid:?}"
        )));
    }
    Ok(clean)
}

pub(super) fn validate_nm_connection_name_dbus(name: &str) -> Result<&str, SystemOpsError> {
    if name.is_empty()
        || name.len() > 256
        || name
            .chars()
            .any(|c| c.is_control() || is_bidi_or_format_char(c))
    {
        return Err(SystemOpsError::Validation(format!(
            "invalid NetworkManager connection name: {name:?}"
        )));
    }
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return Err(SystemOpsError::Validation(format!(
            "invalid NetworkManager connection name: {name:?}"
        )));
    }
    Ok(trimmed)
}

pub(super) fn is_uuid_or_path_active(
    active_entries: &[(String, OwnedObjectPath)],
    uuid: &str,
    conn_path: &OwnedObjectPath,
) -> bool {
    active_entries
        .iter()
        .any(|(u, p)| u.eq_ignore_ascii_case(uuid) || p == conn_path)
}

pub(super) fn extract_address_data(list: Vec<HashMap<String, OwnedVariant>>) -> Vec<String> {
    // Filter malformed/empty entries before capping so leading junk cannot consume the entry budget.
    list.into_iter()
        .filter_map(|entry| {
            let addr = entry
                .get("address")
                .and_then(|v| String::try_from(v.clone()).ok())
                .map(|s| sanitize_display_text(&s, MAX_NM_FIELD_CHARS))
                .filter(|s| !s.is_empty())?;
            let prefix = entry.get("prefix").and_then(|v| u32::try_from(v.clone()).ok());
            Some(match prefix {
                Some(p) => format!("{addr}/{p}"),
                None => addr,
            })
        })
        .take(MAX_NM_ADDR_ENTRIES)
        .collect()
}

pub(super) fn extract_nameserver_data(list: Vec<HashMap<String, OwnedVariant>>) -> Vec<String> {
    // Filter malformed/empty entries before capping so leading junk cannot consume the DNS budget.
    list.into_iter()
        .filter_map(|entry| {
            entry
                .get("address")
                .and_then(|v| String::try_from(v.clone()).ok())
                .map(|s| sanitize_display_text(&s, MAX_NM_FIELD_CHARS))
                .filter(|s| !s.is_empty())
        })
        .take(MAX_NM_DNS_SERVERS)
        .collect()
}

pub(super) fn apply_dns_to_settings_map(
    map: &mut NmSettingsMap,
    v4_dns: Vec<u32>,
    v6_dns: Vec<Vec<u8>>,
) {
    // Disable DHCP/RA auto DNS whenever either IPv4 or IPv6 static resolvers are supplied so
    // IPv6-only presets never silently fall back to ISP nameservers.
    let ignore_auto = !v4_dns.is_empty() || !v6_dns.is_empty();
    if let Ok(v4_val) = Variant::from(v4_dns).try_to_owned()
        && let Ok(ig_val) = Variant::from(ignore_auto).try_to_owned()
    {
        let sec = map.entry("ipv4".to_string()).or_default();
        sec.remove("dns-data");
        sec.insert("dns".to_string(), v4_val);
        sec.insert("ignore-auto-dns".to_string(), ig_val);
    }
    if let Ok(v6_val) = Variant::from(v6_dns).try_to_owned()
        && let Ok(ig_val) = Variant::from(ignore_auto).try_to_owned()
    {
        let sec = map.entry("ipv6".to_string()).or_default();
        sec.remove("dns-data");
        sec.insert("dns".to_string(), v6_val);
        sec.insert("ignore-auto-dns".to_string(), ig_val);
    }
}
