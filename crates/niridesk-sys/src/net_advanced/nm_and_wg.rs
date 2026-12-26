//! Saved NetworkManager Profiles & WireGuard/VPN Inspection (`net_advanced::nm_and_wg`).
//!
//! - **What this file owns**: Parsing/validating NetworkManager connection profiles (with D-Bus
//!   wrappers via `dbus_services`) and probing WireGuard interfaces/peers via `wg show all dump`
//!   merged with read-only `/sys/class/net/*/uevent` fallback discovery.
//! - **Safety boundaries**: Discards WireGuard private keys and preshared keys immediately;
//!   refuses deletion of active or loopback profiles.

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use serde::{Deserialize, Serialize};
use crate::cmd_env::{SessionEnvScope, sanitized_tokio_command};
use crate::system_ops::SystemOpsError;

use super::WG_PROBE_TIMEOUT;

/// Saved NetworkManager connection profile returned by `nmcli connection show`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct NmSavedConnection {
    pub name: String,
    pub uuid: String,
    pub conn_type: String,
    pub autoconnect: bool,
    pub device: Option<String>,
    pub state: Option<String>,
    pub is_active: bool,
    pub is_vpn_or_tunnel: bool,
}

/// Active WireGuard peer telemetry parsed from `wg show all dump` (zero secret keys stored).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WireGuardPeerInfo {
    pub public_key: String,
    pub endpoint: Option<String>,
    pub allowed_ips: Vec<String>,
    pub latest_handshake_epoch: Option<u64>,
    pub rx_bytes: u64,
    pub tx_bytes: u64,
    pub persistent_keepalive: Option<u16>,
}

/// WireGuard network interface discovered via `wg show` and/or `/sys/class/net` fallback.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WireGuardInterfaceInfo {
    pub interface: String,
    pub public_key: Option<String>,
    pub listen_port: Option<u16>,
    pub operstate: String,
    pub peers: Vec<WireGuardPeerInfo>,
    /// True when `wg show` could not be read (absent binary or unprivileged user) and details come
    /// from `/sys/class/net` fallback only.
    pub telemetry_limited: bool,
}

fn split_nmcli_terse_fields(line: &str) -> Vec<String> {
    let mut fields = Vec::with_capacity(6);
    let mut current = String::new();
    let mut chars = line.chars();
    while let Some(ch) = chars.next() {
        match ch {
            '\\' => match chars.next() {
                Some(':') => current.push(':'),
                Some('\\') => current.push('\\'),
                Some(other) => {
                    current.push('\\');
                    current.push(other);
                }
                None => current.push('\\'),
            },
            ':' => {
                fields.push(std::mem::take(&mut current));
            }
            _ => current.push(ch),
        }
    }
    fields.push(current);
    fields
}

fn normalize_optional_nm_field(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed == "--" {
        None
    } else {
        Some(trimmed.to_string())
    }
}

fn is_nm_state_active(state: Option<&str>) -> bool {
    let Some(st) = state else {
        return false;
    };
    let lower = st.trim().to_ascii_lowercase();
    lower.starts_with("activated")
        || lower.starts_with("activating")
        || lower.starts_with("deactivating")
}

/// Parse `nmcli -t -f NAME,UUID,TYPE,AUTOCONNECT,DEVICE,STATE connection show` output.
///
/// Properly handles `nmcli -t` escaped colons (`\:`) and backslashes (`\\`), skips synthetic
/// `loopback` entries, and classifies VPN/WireGuard/TUN tunnel profiles.
pub fn parse_nmcli_connections(raw: &str) -> Vec<NmSavedConnection> {
    let mut out = Vec::new();
    for raw_line in raw.lines() {
        let line = raw_line.trim_end_matches(['\r', '\n']);
        if line.trim().is_empty() {
            continue;
        }
        let fields = split_nmcli_terse_fields(line);
        if fields.len() < 6 {
            continue;
        }
        let name = fields[0].trim().to_string();
        let uuid = fields[1].trim().to_string();
        let conn_type = fields[2].trim().to_ascii_lowercase();
        if name.is_empty() || uuid.is_empty() || conn_type == "loopback" {
            continue;
        }
        let autoconnect = matches!(
            fields[3].trim().to_ascii_lowercase().as_str(),
            "yes" | "true" | "1"
        );
        let device = normalize_optional_nm_field(&fields[4]);
        let state = normalize_optional_nm_field(&fields[5]);
        let is_active = is_nm_state_active(state.as_deref());
        let is_vpn_or_tunnel = matches!(conn_type.as_str(), "vpn" | "wireguard" | "tun");

        out.push(NmSavedConnection {
            name,
            uuid,
            conn_type,
            autoconnect,
            device,
            state,
            is_active,
            is_vpn_or_tunnel,
        });
    }

    // Active connections and VPN/physical uplinks first, then alphabetical by profile name.
    out.sort_by(|a, b| {
        b.is_active
            .cmp(&a.is_active)
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
            .then_with(|| a.uuid.cmp(&b.uuid))
    });
    out
}

/// Strictly validate an RFC-4122 NetworkManager connection UUID (`8-4-4-4-12` hex digits).
pub fn validate_nm_uuid(uuid: &str) -> Result<String, SystemOpsError> {
    let trimmed = uuid.trim();
    if trimmed.len() != 36 || trimmed.starts_with('-') {
        return Err(SystemOpsError::Validation(format!(
            "invalid NetworkManager UUID format: {uuid:?}"
        )));
    }
    let bytes = trimmed.as_bytes();
    for (idx, &b) in bytes.iter().enumerate() {
        let expect_hyphen = matches!(idx, 8 | 13 | 18 | 23);
        if expect_hyphen {
            if b != b'-' {
                return Err(SystemOpsError::Validation(format!(
                    "invalid NetworkManager UUID separator: {uuid:?}"
                )));
            }
        } else if !b.is_ascii_hexdigit() {
            return Err(SystemOpsError::Validation(format!(
                "invalid hex character in NetworkManager UUID: {uuid:?}"
            )));
        }
    }
    Ok(trimmed.to_ascii_lowercase())
}

/// Strictly validate a NetworkManager profile name (non-empty, no leading `-` or control chars).
pub fn validate_nm_profile_name(name: &str) -> Result<String, SystemOpsError> {
    let trimmed = name.trim();
    if trimmed.is_empty()
        || trimmed.len() > 256
        || name.starts_with('-')
        || trimmed.starts_with('-')
        || name.contains('\0')
        || name.chars().any(char::is_control)
    {
        return Err(SystemOpsError::Validation(format!(
            "invalid NetworkManager profile name: {name:?}"
        )));
    }
    Ok(trimmed.to_string())
}

/// Build validated `nmcli` arguments to connect or disconnect a profile by UUID.
pub fn build_nmcli_connection_toggle_args(
    uuid: &str,
    connect: bool,
) -> Result<Vec<String>, SystemOpsError> {
    let clean_uuid = validate_nm_uuid(uuid)?;
    let verb = if connect { "up" } else { "down" };
    Ok(vec![
        "connection".to_string(),
        verb.to_string(),
        "uuid".to_string(),
        clean_uuid,
    ])
}

/// Build validated `nmcli` arguments to set `connection.autoconnect` (`yes` / `no`) by UUID.
pub fn build_nmcli_autoconnect_args(
    uuid: &str,
    autoconnect: bool,
) -> Result<Vec<String>, SystemOpsError> {
    let clean_uuid = validate_nm_uuid(uuid)?;
    Ok(vec![
        "connection".to_string(),
        "modify".to_string(),
        "uuid".to_string(),
        clean_uuid,
        "connection.autoconnect".to_string(),
        if autoconnect { "yes" } else { "no" }.to_string(),
    ])
}

/// Validate that a saved NetworkManager profile can be safely deleted and build `nmcli` args.
///
/// Refuses invalid UUIDs/names, synthetic `loopback` connections, and currently active/transitioning
/// profiles cleanly so callers never delete active-only ephemeral interfaces or drop live links.
pub fn build_nmcli_delete_args(
    profile: &NmSavedConnection,
) -> Result<Vec<String>, SystemOpsError> {
    let clean_uuid = validate_nm_uuid(&profile.uuid)?;
    validate_nm_profile_name(&profile.name)?;
    if profile.conn_type.eq_ignore_ascii_case("loopback") {
        return Err(SystemOpsError::Validation(
            "cannot delete loopback interface profile".into(),
        ));
    }
    if profile.is_active || is_nm_state_active(profile.state.as_deref()) {
        return Err(SystemOpsError::Validation(format!(
            "profile '{}' is currently active; disconnect it before deleting",
            profile.name
        )));
    }
    Ok(vec![
        "connection".to_string(),
        "delete".to_string(),
        "uuid".to_string(),
        clean_uuid,
    ])
}

/// Probe all saved NetworkManager connections directly over `zbus` (zero `nmcli` spawns),
/// returning an empty list cleanly if NetworkManager D-Bus is inactive.
pub async fn probe_nm_saved_connections() -> Vec<NmSavedConnection> {
    crate::dbus_services::probe_nm_saved_connections_dbus()
        .await
        .unwrap_or_default()
}

/// Activate (`connect = true`) or deactivate (`connect = false`) a NetworkManager connection by UUID.
pub async fn set_nm_connection_active(uuid: &str, connect: bool) -> Result<(), SystemOpsError> {
    let clean_uuid = validate_nm_uuid(uuid)?;
    crate::dbus_services::set_nm_connection_active_dbus(&clean_uuid, connect).await
}

/// Toggle `connection.autoconnect` (`yes` / `no`) on a saved NetworkManager profile by UUID.
pub async fn set_nm_connection_autoconnect(
    uuid: &str,
    autoconnect: bool,
) -> Result<(), SystemOpsError> {
    let clean_uuid = validate_nm_uuid(uuid)?;
    crate::dbus_services::set_nm_connection_autoconnect_dbus(&clean_uuid, autoconnect).await
}

/// Safely delete a saved NetworkManager profile by UUID after verifying live state is not active.
pub async fn delete_nm_saved_connection(uuid: &str) -> Result<(), SystemOpsError> {
    let clean_uuid = validate_nm_uuid(uuid)?;
    let current = probe_nm_saved_connections().await;
    let Some(profile) = current
        .into_iter()
        .find(|p| p.uuid.eq_ignore_ascii_case(&clean_uuid))
    else {
        return Err(SystemOpsError::Validation(format!(
            "NetworkManager profile '{clean_uuid}' was not found or is active-only"
        )));
    };
    let _ = build_nmcli_delete_args(&profile)?;
    crate::dbus_services::delete_nm_saved_connection_dbus(&clean_uuid).await
}

fn normalize_wg_none(raw: &str) -> Option<String> {
    let t = raw.trim();
    (!t.is_empty() && t != "(none)" && !t.chars().any(|c| c.is_control() || super::is_bidi_format_char(c)))
        .then(|| t.to_string())
}

/// Parse `wg show all dump` TSV output into [`WireGuardInterfaceInfo`] records.
///
/// Discards private keys (`field[1]` on interface lines) and preshared keys (`field[2]` on peer
/// lines) immediately without storing or forwarding them.
pub fn parse_wg_show_dump(raw: &str) -> Vec<WireGuardInterfaceInfo> {
    let mut map: BTreeMap<String, WireGuardInterfaceInfo> = BTreeMap::new();

    for raw_line in raw.lines() {
        let line = raw_line.trim_end_matches(['\r', '\n']);
        if line.trim().is_empty() {
            continue;
        }
        let cols: Vec<&str> = line.split('\t').collect();
        if cols.len() == 5 {
            // Interface line: <interface>\t<private-key>\t<public-key>\t<listen-port>\t<fwmark>
            let iface = cols[0].trim();
            if !super::is_valid_wg_iface(iface) {
                continue;
            }
            let public_key = normalize_wg_none(cols[2]);
            let listen_port = cols[3].trim().parse::<u16>().ok().filter(|&p| p > 0);
            let entry = map
                .entry(iface.to_string())
                .or_insert_with(|| WireGuardInterfaceInfo {
                    interface: iface.to_string(),
                    public_key: None,
                    listen_port: None,
                    operstate: "up".to_string(),
                    peers: Vec::new(),
                    telemetry_limited: false,
                });
            entry.public_key = public_key;
            entry.listen_port = listen_port;
            entry.telemetry_limited = false;
        } else if cols.len() >= 9 {
            // Peer line: <iface>\t<pubkey>\t<psk>\t<endpoint>\t<allowed-ips>\t<handshake>\t<rx>\t<tx>\t<keepalive>
            let iface = cols[0].trim();
            let pubkey = cols[1].trim();
            if !super::is_valid_wg_iface(iface) || pubkey.is_empty() || pubkey == "(none)"
                || pubkey.chars().any(|c| c.is_control() || super::is_bidi_format_char(c))
            {
                continue;
            }
            let endpoint = normalize_wg_none(cols[3]);
            let ips_raw = cols[4].trim();
            let allowed_ips = if ips_raw.is_empty() || ips_raw == "(none)" { Vec::new() } else {
                ips_raw.split(',').map(str::trim)
                    .filter(|s| !s.is_empty() && *s != "(none)" && !s.chars().any(|c| c.is_control() || super::is_bidi_format_char(c)))
                    .map(ToString::to_string).collect()
            };
            let latest_handshake_epoch = cols[5].trim().parse::<u64>().ok().filter(|&t| t > 0);
            let rx_bytes = cols[6].trim().parse::<u64>().unwrap_or(0);
            let tx_bytes = cols[7].trim().parse::<u64>().unwrap_or(0);
            let persistent_keepalive = match cols[8].trim() {
                "off" | "0" | "(none)" | "" => None,
                other => other.parse::<u16>().ok().filter(|&k| k > 0),
            };

            let entry = map
                .entry(iface.to_string())
                .or_insert_with(|| WireGuardInterfaceInfo {
                    interface: iface.to_string(),
                    public_key: None,
                    listen_port: None,
                    operstate: "up".to_string(),
                    peers: Vec::new(),
                    telemetry_limited: false,
                });
            entry.peers.push(WireGuardPeerInfo {
                public_key: pubkey.to_string(),
                endpoint,
                allowed_ips,
                latest_handshake_epoch,
                rx_bytes,
                tx_bytes,
                persistent_keepalive,
            });
        }
    }

    map.into_values().collect()
}

fn read_sysfs(path: &Path, max_bytes: usize) -> std::io::Result<String> {
    crate::fs_safe::read_string_bounded_strict(path, max_bytes, false)
}

fn read_sysfs_iface_operstate(iface_dir: &Path) -> String {
    let raw_oper = read_sysfs(&iface_dir.join("operstate"), 4 * 1024)
        .map(|s| s.trim().to_ascii_lowercase())
        .unwrap_or_else(|_| "unknown".to_string());
    if raw_oper == "up" || raw_oper == "down" {
        return raw_oper;
    }
    // WireGuard (`ARPHRD_NONE`) reports `operstate = "unknown"` even when `IFF_UP` (`0x1`) is set.
    if let Ok(flags_raw) = read_sysfs(&iface_dir.join("flags"), 4 * 1024)
        && let Some(hex) = flags_raw.trim().strip_prefix("0x")
        && let Ok(flags) = u32::from_str_radix(hex, 16)
    {
        return if (flags & 0x1) != 0 {
            "up".to_string()
        } else {
            "down".to_string()
        };
    }
    raw_oper
}

/// Probe WireGuard kernel interfaces read-only from `/sys/class/net/*/uevent` (`DEVTYPE=wireguard`).
///
/// Works universally across all `x86_64` Arch Linux hosts without root privileges or `wg` binary.
pub fn probe_wireguard_sysfs_in(sys_net_dir: &Path) -> Vec<WireGuardInterfaceInfo> {
    let Ok(entries) = fs::read_dir(sys_net_dir) else {
        return Vec::new();
    };
    let mut found = Vec::new();
    for entry in entries.flatten() {
        let Some(iface) = entry.file_name().to_str().map(ToOwned::to_owned) else {
            continue;
        };
        if iface.is_empty() || iface == "lo" {
            continue;
        }
        let iface_dir = entry.path();
        let Ok(uevent) = read_sysfs(&iface_dir.join("uevent"), 64 * 1024) else {
            continue;
        };
        let is_wg = uevent
            .lines()
            .any(|line| line.trim().eq_ignore_ascii_case("DEVTYPE=wireguard"));
        if !is_wg {
            continue;
        }
        let operstate = read_sysfs_iface_operstate(&iface_dir);
        found.push(WireGuardInterfaceInfo {
            interface: iface,
            public_key: None,
            listen_port: None,
            operstate,
            peers: Vec::new(),
            telemetry_limited: true,
        });
    }
    found.sort_by(|a, b| a.interface.cmp(&b.interface));
    found
}

/// Merge `wg show all dump` telemetry with `/sys/class/net` fallback discovery.
pub fn merge_wireguard_probes(
    wg_ifaces: Vec<WireGuardInterfaceInfo>,
    sysfs_ifaces: Vec<WireGuardInterfaceInfo>,
) -> Vec<WireGuardInterfaceInfo> {
    let mut merged: BTreeMap<String, WireGuardInterfaceInfo> = BTreeMap::new();
    for sf in sysfs_ifaces {
        merged.insert(sf.interface.clone(), sf);
    }
    for mut wg in wg_ifaces {
        if let Some(sf) = merged.get(&wg.interface) {
            wg.operstate = sf.operstate.clone();
        }
        merged.insert(wg.interface.clone(), wg);
    }
    merged.into_values().collect()
}

/// Probe live WireGuard interfaces & peers via `wg show all dump` with `/sys/class/net` fallback.
pub async fn probe_wireguard_interfaces() -> Vec<WireGuardInterfaceInfo> {
    let wg_fut = async {
        let Ok(mut cmd) = sanitized_tokio_command("wg", SessionEnvScope::Minimal) else {
            return Vec::new();
        };
        cmd.args(["show", "all", "dump"]);
        let Ok(out) = crate::polkit::run_command_output_bounded_async(
            cmd,
            WG_PROBE_TIMEOUT,
            512 * 1024,
            "wg show all dump",
        )
        .await
        else {
            return Vec::new();
        };
        if !out.status.success() {
            return Vec::new();
        }
        parse_wg_show_dump(&String::from_utf8_lossy(&out.stdout))
    };

    let sysfs_fut =
        tokio::task::spawn_blocking(|| probe_wireguard_sysfs_in(Path::new("/sys/class/net")));

    let (wg_res, sysfs_res) = tokio::join!(wg_fut, sysfs_fut);
    merge_wireguard_probes(wg_res, sysfs_res.unwrap_or_default())
}
