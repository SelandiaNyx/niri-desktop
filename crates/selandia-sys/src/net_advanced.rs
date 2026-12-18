//! Advanced NetworkManager saved profiles, WireGuard/VPN inspection, isolated user-session
//! proxy drop-in governance (`~/.config/environment.d/60-selandia-proxy.conf`), and lossless
//! `/etc/hosts` custom entry management via `# BEGIN SELANDIA HOSTS` .. `# END SELANDIA HOSTS`.
//!
//! - **Owns**:
//!   1. `NmSavedConnection` enumeration (`nmcli -t -f NAME,UUID,TYPE,AUTOCONNECT,DEVICE,STATE connection show`
//!      with bounded timeouts and graceful fallback when `nmcli` or NetworkManager is offline),
//!      connect/disconnect, `autoconnect` toggling, and guarded profile deletion (validating UUIDs
//!      and refusing active/ephemeral connections cleanly).
//!   2. `WireGuardInterfaceInfo` / `WireGuardPeerInfo` probing (`wg show all dump` merged with
//!      read-only `/sys/class/net/*/uevent` `DEVTYPE=wireguard` discovery when `wg` is absent or
//!      unprivileged; never exposes private or preshared keys).
//!   3. `SystemProxyConfig` reader/writer strictly isolated to
//!      `$XDG_CONFIG_HOME/environment.d/60-selandia-proxy.conf` (atomic `0600` write, URL/host/port
//!      and `NO_PROXY` validation, uppercase + lowercase env mirrors, and clean removal when
//!      disabled with zero impact on sibling `environment.d` drop-ins).
//!   4. `CustomHostEntry` parser/patcher strictly scoped to `# BEGIN SELANDIA HOSTS` ..
//!      `# END SELANDIA HOSTS` inside `/etc/hosts` (preserving all distro/localhost/user entries
//!      untouched, IPv4/IPv6 + RFC-1123 validation, pre-write backup, and staged `pkexec install`).
//! - **Does NOT own**: Basic Wi-Fi scan/connect or Bluetooth D-Bus (`dbus_services.rs`),
//!   5-tier DNS preset / SSH / Tailscale / Portal controls (`net_control.rs`), or GTK UI widgets.
//! - **Fault-isolation & universal Arch rules**: Never hardcodes interface names, usernames, or
//!   paths; never runs `pkexec` or writes `/etc` during read-only probes or unit tests.

use std::collections::{BTreeMap, HashSet};
use std::env;
use std::fs;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tokio::process::Command;

use crate::db::state_root_dir;
use crate::system_ops::{
    SystemOpsError, atomic_write_file, command_in_path, create_config_backup_bytes,
    ensure_command_available, run_pkexec_args, validate_staged_polkit_file,
    write_staged_polkit_file,
};

/// Relative drop-in path under `$XDG_CONFIG_HOME` for isolated user-session proxy settings.
pub const PROXY_DROPIN_REL_PATH: &str = "environment.d/60-selandia-proxy.conf";

/// Canonical system hosts file path.
pub const ETC_HOSTS_PATH: &str = "/etc/hosts";

/// Opening delimiter for Studio-managed custom `/etc/hosts` mappings.
pub const HOSTS_BEGIN_MARKER: &str = "# BEGIN SELANDIA HOSTS";

/// Closing delimiter for Studio-managed custom `/etc/hosts` mappings.
pub const HOSTS_END_MARKER: &str = "# END SELANDIA HOSTS";

const NMCLI_CONN_FIELDS: &str = "NAME,UUID,TYPE,AUTOCONNECT,DEVICE,STATE";
const NMCLI_PROBE_TIMEOUT: Duration = Duration::from_secs(4);
const NMCLI_MUTATE_TIMEOUT: Duration = Duration::from_secs(20);
const WG_PROBE_TIMEOUT: Duration = Duration::from_secs(3);
const PROXY_ALLOWED_SCHEMES: &[&str] = &["http", "https", "socks4", "socks4a", "socks5", "socks5h"];

// ============================================================================
// 1. Saved NetworkManager Profiles & VPN/WireGuard Manager
// ============================================================================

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

fn format_cmd_err(out: &std::process::Output, op: &str) -> String {
    let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
    if !stderr.is_empty() {
        return stderr;
    }
    let stdout = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if !stdout.is_empty() {
        return stdout;
    }
    format!("{op} exited with status {}", out.status.code().unwrap_or(-1))
}

fn classify_nmcli_error(out: &std::process::Output, op: &str) -> SystemOpsError {
    let detail = format_cmd_err(out, op);
    let lower = detail.to_ascii_lowercase();
    if lower.contains("not authorized")
        || lower.contains("authentication")
        || lower.contains("insufficient privileges")
    {
        SystemOpsError::PermissionDenied(detail)
    } else {
        SystemOpsError::CommandFailed(detail)
    }
}

async fn run_nmcli_mutating(args: &[String], op_desc: &str) -> Result<(), SystemOpsError> {
    if !command_in_path("nmcli") {
        return Err(SystemOpsError::CommandFailed(
            "nmcli is not installed on this system".into(),
        ));
    }
    let mut cmd = Command::new("nmcli");
    cmd.args(args)
        .env("LC_ALL", "C")
        .stdin(Stdio::null())
        .kill_on_drop(true);

    let out = tokio::time::timeout(NMCLI_MUTATE_TIMEOUT, cmd.output())
        .await
        .map_err(|_| SystemOpsError::CommandFailed(format!("timed out running {op_desc}")))??;

    if !out.status.success() {
        return Err(classify_nmcli_error(&out, op_desc));
    }
    Ok(())
}

/// Probe all saved NetworkManager connections dynamically via `nmcli` (4s timeout), returning
/// an empty list cleanly if `nmcli` is missing or NetworkManager is inactive.
pub async fn probe_nm_saved_connections() -> Vec<NmSavedConnection> {
    if !command_in_path("nmcli") {
        return Vec::new();
    }
    let mut cmd = Command::new("nmcli");
    cmd.args(["-t", "-f", NMCLI_CONN_FIELDS, "connection", "show"])
        .env("LC_ALL", "C")
        .stdin(Stdio::null())
        .kill_on_drop(true);

    let Ok(Ok(out)) = tokio::time::timeout(NMCLI_PROBE_TIMEOUT, cmd.output()).await else {
        return Vec::new();
    };
    if !out.status.success() {
        return Vec::new();
    }
    let raw = String::from_utf8_lossy(&out.stdout);
    parse_nmcli_connections(&raw)
}

/// Activate (`connect = true`) or deactivate (`connect = false`) a NetworkManager connection by UUID.
pub async fn set_nm_connection_active(uuid: &str, connect: bool) -> Result<(), SystemOpsError> {
    let args = build_nmcli_connection_toggle_args(uuid, connect)?;
    run_nmcli_mutating(
        &args,
        if connect {
            "nmcli connection up"
        } else {
            "nmcli connection down"
        },
    )
    .await
}

/// Toggle `connection.autoconnect` (`yes` / `no`) on a saved NetworkManager profile by UUID.
pub async fn set_nm_connection_autoconnect(
    uuid: &str,
    autoconnect: bool,
) -> Result<(), SystemOpsError> {
    let args = build_nmcli_autoconnect_args(uuid, autoconnect)?;
    run_nmcli_mutating(&args, "nmcli connection modify autoconnect").await
}

/// Safely delete a saved NetworkManager profile by UUID after verifying live state is not active.
pub async fn delete_nm_saved_connection(uuid: &str) -> Result<(), SystemOpsError> {
    let clean_uuid = validate_nm_uuid(uuid)?;
    if !command_in_path("nmcli") {
        return Err(SystemOpsError::CommandFailed(
            "nmcli is not installed on this system".into(),
        ));
    }

    let current = probe_nm_saved_connections().await;
    let Some(profile) = current
        .into_iter()
        .find(|p| p.uuid.eq_ignore_ascii_case(&clean_uuid))
    else {
        return Err(SystemOpsError::Validation(format!(
            "NetworkManager profile '{clean_uuid}' was not found or is active-only"
        )));
    };

    let args = build_nmcli_delete_args(&profile)?;
    run_nmcli_mutating(&args, "nmcli connection delete").await
}

fn normalize_wg_none(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed == "(none)" {
        None
    } else {
        Some(trimmed.to_string())
    }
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
            if iface.is_empty() {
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
            if iface.is_empty() || pubkey.is_empty() || pubkey == "(none)" {
                continue;
            }
            let endpoint = normalize_wg_none(cols[3]);
            let allowed_ips = if let Some(ips_str) = normalize_wg_none(cols[4]) {
                ips_str
                    .split(',')
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToString::to_string)
                    .collect()
            } else {
                Vec::new()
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

fn read_sysfs_iface_operstate(iface_dir: &Path) -> String {
    let raw_oper = fs::read_to_string(iface_dir.join("operstate"))
        .map(|s| s.trim().to_ascii_lowercase())
        .unwrap_or_else(|_| "unknown".to_string());
    if raw_oper == "up" || raw_oper == "down" {
        return raw_oper;
    }
    // WireGuard (`ARPHRD_NONE`) reports `operstate = "unknown"` even when `IFF_UP` (`0x1`) is set.
    if let Ok(flags_raw) = fs::read_to_string(iface_dir.join("flags"))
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
        let Ok(uevent) = fs::read_to_string(iface_dir.join("uevent")) else {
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
        if !command_in_path("wg") {
            return Vec::new();
        }
        let mut cmd = Command::new("wg");
        cmd.args(["show", "all", "dump"])
            .env("LC_ALL", "C")
            .stdin(Stdio::null())
            .kill_on_drop(true);
        let Ok(Ok(out)) = tokio::time::timeout(WG_PROBE_TIMEOUT, cmd.output()).await else {
            return Vec::new();
        };
        if !out.status.success() {
            return Vec::new();
        }
        parse_wg_show_dump(&String::from_utf8_lossy(&out.stdout))
    };

    let sysfs_fut = tokio::task::spawn_blocking(|| {
        probe_wireguard_sysfs_in(Path::new("/sys/class/net"))
    });

    let (wg_res, sysfs_res) = tokio::join!(wg_fut, sysfs_fut);
    merge_wireguard_probes(wg_res, sysfs_res.unwrap_or_default())
}

// ============================================================================
// 2. Isolated System Proxy Manager (`~/.config/environment.d/60-selandia-proxy.conf`)
// ============================================================================

/// Isolated user-session system proxy configuration stored exclusively in
/// `$XDG_CONFIG_HOME/environment.d/60-selandia-proxy.conf`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SystemProxyConfig {
    pub enabled: bool,
    pub http_proxy: String,
    pub https_proxy: String,
    pub all_proxy: String,
    pub no_proxy: String,
}

fn xdg_config_home() -> PathBuf {
    if let Some(dir) = env::var_os("XDG_CONFIG_HOME").filter(|v| !v.is_empty()) {
        PathBuf::from(dir)
    } else if let Some(home) = env::var_os("HOME").filter(|v| !v.is_empty()) {
        PathBuf::from(home).join(".config")
    } else {
        PathBuf::from("/tmp/.config")
    }
}

/// Resolve the isolated drop-in path (`$XDG_CONFIG_HOME/environment.d/60-selandia-proxy.conf`).
pub fn default_proxy_dropin_path() -> PathBuf {
    xdg_config_home().join(PROXY_DROPIN_REL_PATH)
}

fn contains_forbidden_env_chars(raw: &str) -> bool {
    raw.chars().any(|c| {
        c.is_control()
            || matches!(
                c,
                '\0' | '\n' | '\r' | '"' | '\'' | '$' | '`' | '\\' | ';' | '#' | '&' | '|'
            )
    })
}

/// Validate a proxy URL (`http://`, `https://`, `socks4://`, `socks4a://`, `socks5://`, `socks5h://`)
/// requiring a valid IPv4/IPv6/RFC-1123 host and explicit port `1..=65535`.
pub fn validate_proxy_url(raw: &str) -> Result<String, SystemOpsError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(String::new());
    }
    if trimmed.len() > 512
        || trimmed.chars().any(char::is_whitespace)
        || contains_forbidden_env_chars(trimmed)
        || trimmed.contains('?')
    {
        return Err(SystemOpsError::Validation(format!(
            "proxy URL contains invalid characters or whitespace: {trimmed:?}"
        )));
    }

    let Some((scheme_raw, rest_raw)) = trimmed.split_once("://") else {
        return Err(SystemOpsError::Validation(format!(
            "proxy URL must include scheme://host:port: {trimmed:?}"
        )));
    };
    let scheme = scheme_raw.to_ascii_lowercase();
    if !PROXY_ALLOWED_SCHEMES.contains(&scheme.as_str()) {
        return Err(SystemOpsError::Validation(format!(
            "unsupported proxy scheme '{scheme}' (expected http, https, or socks5)"
        )));
    }

    let authority = rest_raw.strip_suffix('/').unwrap_or(rest_raw);
    if authority.is_empty() || authority.contains('/') {
        return Err(SystemOpsError::Validation(format!(
            "proxy URL must not contain a path segment: {trimmed:?}"
        )));
    }

    let (userinfo_opt, host_port) = match authority.rsplit_once('@') {
        Some((ui, hp)) => {
            if ui.is_empty() || hp.is_empty() {
                return Err(SystemOpsError::Validation(format!(
                    "malformed credentials in proxy URL: {trimmed:?}"
                )));
            }
            (Some(ui), hp)
        }
        None => (None, authority),
    };

    let (host, port_str) = if let Some(after_open) = host_port.strip_prefix('[') {
        let Some((v6_raw, tail)) = after_open.split_once(']') else {
            return Err(SystemOpsError::Validation(format!(
                "unclosed IPv6 bracket in proxy URL: {trimmed:?}"
            )));
        };
        if v6_raw.parse::<Ipv6Addr>().is_err() {
            return Err(SystemOpsError::Validation(format!(
                "invalid IPv6 host '{v6_raw}' in proxy URL"
            )));
        }
        let Some(port_s) = tail.strip_prefix(':') else {
            return Err(SystemOpsError::Validation(format!(
                "proxy URL requires an explicit :port: {trimmed:?}"
            )));
        };
        (format!("[{v6_raw}]"), port_s)
    } else {
        let Some((h, p)) = host_port.rsplit_once(':') else {
            return Err(SystemOpsError::Validation(format!(
                "proxy URL requires an explicit :port: {trimmed:?}"
            )));
        };
        if h.parse::<Ipv4Addr>().is_err() && validate_hosts_hostname(h).is_err() {
            return Err(SystemOpsError::Validation(format!(
                "invalid proxy host '{h}'"
            )));
        }
        (h.to_string(), p)
    };

    if port_str.is_empty() || !port_str.chars().all(|c| c.is_ascii_digit()) {
        return Err(SystemOpsError::Validation(format!(
            "invalid port '{port_str}' in proxy URL"
        )));
    }
    let port: u16 = port_str.parse().map_err(|_| {
        SystemOpsError::Validation(format!("proxy port '{port_str}' out of range 1..=65535"))
    })?;
    if port == 0 {
        return Err(SystemOpsError::Validation(
            "proxy port must be between 1 and 65535".into(),
        ));
    }

    let trailing = if rest_raw.ends_with('/') { "/" } else { "" };
    Ok(match userinfo_opt {
        Some(ui) => format!("{scheme}://{ui}@{host}:{port}{trailing}"),
        None => format!("{scheme}://{host}:{port}{trailing}"),
    })
}

fn is_valid_cidr_token(tok: &str) -> bool {
    let Some((ip_s, mask_s)) = tok.split_once('/') else {
        return false;
    };
    if mask_s.is_empty() || !mask_s.chars().all(|c| c.is_ascii_digit()) {
        return false;
    }
    let Ok(mask) = mask_s.parse::<u8>() else {
        return false;
    };
    match ip_s.parse::<IpAddr>() {
        Ok(IpAddr::V4(_)) => mask <= 32,
        Ok(IpAddr::V6(_)) => mask <= 128,
        Err(_) => false,
    }
}

fn validate_single_no_proxy_token(tok: &str) -> Result<(), SystemOpsError> {
    if tok == "*" || tok.parse::<IpAddr>().is_ok() || is_valid_cidr_token(tok) {
        return Ok(());
    }
    if tok.starts_with('[') && tok.ends_with(']') {
        let inner = &tok[1..tok.len() - 1];
        if inner.parse::<Ipv6Addr>().is_ok() {
            return Ok(());
        }
    }
    let host_part = if let Some(after_dot) = tok.strip_prefix('.') {
        after_dot
    } else {
        tok
    };
    let host_only = match host_part.rsplit_once(':') {
        Some((h, p)) if !p.is_empty() && p.chars().all(|c| c.is_ascii_digit()) => {
            let port: u16 = p.parse().map_err(|_| {
                SystemOpsError::Validation(format!("invalid port in NO_PROXY entry '{tok}'"))
            })?;
            if port == 0 {
                return Err(SystemOpsError::Validation(format!(
                    "port 0 is invalid in NO_PROXY entry '{tok}'"
                )));
            }
            h
        }
        _ => host_part,
    };
    if host_only.parse::<IpAddr>().is_ok() || validate_hosts_hostname(host_only).is_ok() {
        return Ok(());
    }
    Err(SystemOpsError::Validation(format!(
        "invalid NO_PROXY entry '{tok}'"
    )))
}

/// Validate and normalize a comma-separated `NO_PROXY` bypass list.
pub fn validate_no_proxy_list(raw: &str) -> Result<String, SystemOpsError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(String::new());
    }
    if trimmed.len() > 1024 || contains_forbidden_env_chars(trimmed) {
        return Err(SystemOpsError::Validation(
            "NO_PROXY contains forbidden control or shell characters".into(),
        ));
    }
    let mut normalized = Vec::new();
    let mut seen = HashSet::new();
    for part in trimmed.split(',') {
        let item = part.trim();
        if item.is_empty() {
            return Err(SystemOpsError::Validation(
                "NO_PROXY must not contain empty comma-separated items".into(),
            ));
        }
        if item.chars().any(char::is_whitespace) {
            return Err(SystemOpsError::Validation(format!(
                "NO_PROXY item '{item}' must not contain whitespace"
            )));
        }
        validate_single_no_proxy_token(item)?;
        if seen.insert(item.to_ascii_lowercase()) {
            normalized.push(item.to_string());
        }
    }
    Ok(normalized.join(","))
}

/// Validate a [`SystemProxyConfig`] payload and normalize its fields.
pub fn validate_system_proxy_config(
    cfg: &SystemProxyConfig,
) -> Result<SystemProxyConfig, SystemOpsError> {
    let http_proxy = validate_proxy_url(&cfg.http_proxy)?;
    let https_proxy = validate_proxy_url(&cfg.https_proxy)?;
    let all_proxy = validate_proxy_url(&cfg.all_proxy)?;
    let no_proxy = validate_no_proxy_list(&cfg.no_proxy)?;

    if cfg.enabled && http_proxy.is_empty() && https_proxy.is_empty() && all_proxy.is_empty() {
        return Err(SystemOpsError::Validation(
            "enable requires at least one HTTP, HTTPS, or SOCKS5/ALL proxy URL".into(),
        ));
    }

    Ok(SystemProxyConfig {
        enabled: cfg.enabled,
        http_proxy,
        https_proxy,
        all_proxy,
        no_proxy,
    })
}

fn unquote_env_value(raw: &str) -> String {
    let t = raw.trim();
    if t.len() >= 2
        && ((t.starts_with('"') && t.ends_with('"')) || (t.starts_with('\'') && t.ends_with('\'')))
    {
        return t[1..t.len() - 1].trim().to_string();
    }
    t.to_string()
}

/// Parse `~/.config/environment.d/60-selandia-proxy.conf` contents into [`SystemProxyConfig`].
pub fn parse_proxy_environment_d_conf(raw: &str) -> SystemProxyConfig {
    let mut http_upper = None;
    let mut http_lower = None;
    let mut https_upper = None;
    let mut https_lower = None;
    let mut all_upper = None;
    let mut all_lower = None;
    let mut no_upper = None;
    let mut no_lower = None;

    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let Some((key, val)) = trimmed.split_once('=') else {
            continue;
        };
        let key = key.trim();
        let val = unquote_env_value(val);
        match key {
            "HTTP_PROXY" => http_upper = Some(val),
            "http_proxy" => http_lower = Some(val),
            "HTTPS_PROXY" => https_upper = Some(val),
            "https_proxy" => https_lower = Some(val),
            "ALL_PROXY" => all_upper = Some(val),
            "all_proxy" => all_lower = Some(val),
            "NO_PROXY" => no_upper = Some(val),
            "no_proxy" => no_lower = Some(val),
            _ => {}
        }
    }

    let http_proxy = http_upper.or(http_lower).unwrap_or_default();
    let https_proxy = https_upper.or(https_lower).unwrap_or_default();
    let all_proxy = all_upper.or(all_lower).unwrap_or_default();
    let no_proxy = no_upper.or(no_lower).unwrap_or_default();
    let enabled = !http_proxy.is_empty() || !https_proxy.is_empty() || !all_proxy.is_empty();

    SystemProxyConfig {
        enabled,
        http_proxy,
        https_proxy,
        all_proxy,
        no_proxy,
    }
}

/// Render validated `systemd` `environment.d` drop-in text with uppercase & lowercase mirrors.
pub fn render_proxy_environment_d_conf(cfg: &SystemProxyConfig) -> Result<String, SystemOpsError> {
    let clean = validate_system_proxy_config(&SystemProxyConfig {
        enabled: true,
        ..cfg.clone()
    })?;

    let mut out = String::from(
        "# Managed by Selandia Studio · Isolated User-Session System Proxy Drop-in\n\
         # Safe to remove independently without affecting any sibling environment.d files.\n",
    );
    if !clean.http_proxy.is_empty() {
        out.push_str(&format!(
            "HTTP_PROXY={}\nhttp_proxy={}\n",
            clean.http_proxy, clean.http_proxy
        ));
    }
    if !clean.https_proxy.is_empty() {
        out.push_str(&format!(
            "HTTPS_PROXY={}\nhttps_proxy={}\n",
            clean.https_proxy, clean.https_proxy
        ));
    }
    if !clean.all_proxy.is_empty() {
        out.push_str(&format!(
            "ALL_PROXY={}\nall_proxy={}\n",
            clean.all_proxy, clean.all_proxy
        ));
    }
    if !clean.no_proxy.is_empty() {
        out.push_str(&format!(
            "NO_PROXY={}\nno_proxy={}\n",
            clean.no_proxy, clean.no_proxy
        ));
    }
    Ok(out)
}

/// Read the isolated proxy configuration from an explicit drop-in file path.
pub fn probe_system_proxy_config_at(path: &Path) -> SystemProxyConfig {
    let Ok(raw) = fs::read_to_string(path) else {
        return SystemProxyConfig {
            enabled: false,
            http_proxy: String::new(),
            https_proxy: String::new(),
            all_proxy: String::new(),
            no_proxy: "localhost,127.0.0.1,::1".to_string(),
        };
    };
    parse_proxy_environment_d_conf(&raw)
}

/// Read `~/.config/environment.d/60-selandia-proxy.conf`.
pub fn probe_system_proxy_config() -> SystemProxyConfig {
    probe_system_proxy_config_at(&default_proxy_dropin_path())
}

/// Enable (atomic write) or disable (isolated file removal) a proxy drop-in at `path`.
pub fn apply_system_proxy_config_at(
    path: &Path,
    cfg: &SystemProxyConfig,
) -> Result<(), SystemOpsError> {
    if let Ok(meta) = fs::symlink_metadata(path)
        && meta.file_type().is_symlink()
    {
        return Err(SystemOpsError::PermissionDenied(format!(
            "refusing to modify symlinked proxy drop-in: {}",
            path.display()
        )));
    }

    if !cfg.enabled {
        match fs::remove_file(path) {
            Ok(()) => return Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(e) => return Err(SystemOpsError::Io(e)),
        }
    }

    let rendered = render_proxy_environment_d_conf(cfg)?;
    atomic_write_file(path, rendered.as_bytes(), 0o600)?;
    Ok(())
}

/// Apply or remove `~/.config/environment.d/60-selandia-proxy.conf` atomically.
pub fn apply_system_proxy_config(cfg: &SystemProxyConfig) -> Result<(), SystemOpsError> {
    apply_system_proxy_config_at(&default_proxy_dropin_path(), cfg)
}

// ============================================================================
// 3. `/etc/hosts` Visual Custom Entries Manager
// ============================================================================

/// A single Studio-managed `/etc/hosts` custom entry inside `# BEGIN SELANDIA HOSTS`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CustomHostEntry {
    pub ip: String,
    pub hostnames: Vec<String>,
    pub comment: Option<String>,
}

/// Snapshot of `/etc/hosts` custom entries plus count of preserved system/manual entries.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostsEntriesSnapshot {
    pub custom_entries: Vec<CustomHostEntry>,
    pub system_entries_count: usize,
    pub hosts_file_exists: bool,
}

/// Validate an IPv4 or IPv6 address for `/etc/hosts` (no zone IDs, whitespace, or masks).
pub fn validate_hosts_ip(raw: &str) -> Result<String, SystemOpsError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(SystemOpsError::Validation("IP address must not be empty".into()));
    }
    let parsed: IpAddr = trimmed.parse().map_err(|_| {
        SystemOpsError::Validation(format!("invalid IPv4/IPv6 address: {trimmed:?}"))
    })?;
    Ok(parsed.to_string())
}

/// Validate a single-label or multi-label RFC-1123 hostname (`1..=253` chars, each label `1..=63`
/// chars `[a-zA-Z0-9-]`, no leading/trailing `-` or empty labels).
pub fn validate_hosts_hostname(raw: &str) -> Result<String, SystemOpsError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 253 {
        return Err(SystemOpsError::Validation(format!(
            "hostname '{trimmed}' must be between 1 and 253 characters"
        )));
    }
    if trimmed.starts_with('.') || trimmed.ends_with('.') {
        return Err(SystemOpsError::Validation(format!(
            "hostname '{trimmed}' must not start or end with '.'"
        )));
    }
    for label in trimmed.split('.') {
        if label.is_empty() || label.len() > 63 {
            return Err(SystemOpsError::Validation(format!(
                "invalid label '{label}' in hostname '{trimmed}'"
            )));
        }
        if label.starts_with('-') || label.ends_with('-') {
            return Err(SystemOpsError::Validation(format!(
                "hostname label '{label}' must not start or end with '-'"
            )));
        }
        if !label.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') {
            return Err(SystemOpsError::Validation(format!(
                "hostname '{trimmed}' may only contain ASCII letters, digits, '-', and '.'"
            )));
        }
    }
    Ok(trimmed.to_string())
}

/// Parse whitespace-separated hostnames from a UI entry box into validated deduplicated hostnames.
pub fn parse_hostnames_input(raw: &str) -> Result<Vec<String>, SystemOpsError> {
    if raw.chars().any(|c| matches!(c, '\0' | '\n' | '\r' | '#')) {
        return Err(SystemOpsError::Validation(
            "hostnames field contains forbidden newline or '#' characters".into(),
        ));
    }
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for tok in raw.split_whitespace() {
        let valid = validate_hosts_hostname(tok)?;
        if seen.insert(valid.to_ascii_lowercase()) {
            out.push(valid);
        }
    }
    if out.is_empty() {
        return Err(SystemOpsError::Validation(
            "at least one RFC-1123 hostname is required".into(),
        ));
    }
    Ok(out)
}

/// Validate and normalize a [`CustomHostEntry`].
pub fn validate_custom_host_entry(
    entry: &CustomHostEntry,
) -> Result<CustomHostEntry, SystemOpsError> {
    let ip = validate_hosts_ip(&entry.ip)?;
    if entry.hostnames.is_empty() || entry.hostnames.len() > 16 {
        return Err(SystemOpsError::Validation(
            "custom host entry must specify between 1 and 16 hostnames".into(),
        ));
    }
    let mut clean_hosts = Vec::with_capacity(entry.hostnames.len());
    let mut seen = HashSet::new();
    for h in &entry.hostnames {
        let valid = validate_hosts_hostname(h)?;
        if seen.insert(valid.to_ascii_lowercase()) {
            clean_hosts.push(valid);
        }
    }

    let comment = match entry.comment.as_deref() {
        Some(raw_c) => {
            if raw_c.chars().any(|c| c.is_control()) {
                return Err(SystemOpsError::Validation(
                    "host entry comment must not contain control or newline characters".into(),
                ));
            }
            let trimmed = raw_c.trim().trim_start_matches('#').trim();
            if trimmed.is_empty() {
                None
            } else if trimmed.len() > 120 {
                return Err(SystemOpsError::Validation(
                    "host entry comment must be at most 120 characters".into(),
                ));
            } else {
                Some(trimmed.to_string())
            }
        }
        None => None,
    };

    Ok(CustomHostEntry {
        ip,
        hostnames: clean_hosts,
        comment,
    })
}

fn find_hosts_marker_span(raw: &str) -> Result<Option<(usize, usize)>, SystemOpsError> {
    let mut begin_byte: Option<usize> = None;
    let mut end_byte: Option<usize> = None;
    let mut offset = 0_usize;

    for segment in raw.split_inclusive('\n') {
        let line_trimmed = segment.trim_end_matches(['\r', '\n']).trim();
        if line_trimmed == HOSTS_BEGIN_MARKER {
            if begin_byte.is_some() {
                return Err(SystemOpsError::Validation(
                    "duplicate BEGIN SELANDIA HOSTS markers found in hosts file".into(),
                ));
            }
            begin_byte = Some(offset);
        } else if line_trimmed == HOSTS_END_MARKER {
            if begin_byte.is_none() || end_byte.is_some() {
                return Err(SystemOpsError::Validation(
                    "unmatched END SELANDIA HOSTS marker found in hosts file".into(),
                ));
            }
            end_byte = Some(offset + segment.len());
        }
        offset += segment.len();
    }

    match (begin_byte, end_byte) {
        (None, None) => Ok(None),
        (Some(b), Some(e)) => Ok(Some((b, e))),
        (Some(_), None) => Err(SystemOpsError::Validation(
            "unclosed BEGIN SELANDIA HOSTS marker found in hosts file".into(),
        )),
        (None, Some(_)) => Err(SystemOpsError::Validation(
            "unmatched END SELANDIA HOSTS marker found in hosts file".into(),
        )),
    }
}

/// Parse Studio-managed entries strictly from `# BEGIN SELANDIA HOSTS` .. `# END SELANDIA HOSTS`.
pub fn parse_selandia_hosts_block(raw: &str) -> Result<Vec<CustomHostEntry>, SystemOpsError> {
    let Some((begin_idx, end_idx)) = find_hosts_marker_span(raw)? else {
        return Ok(Vec::new());
    };
    let section = &raw[begin_idx..end_idx];
    let mut entries = Vec::new();

    for raw_line in section.lines() {
        let trimmed = raw_line.trim();
        if trimmed.is_empty()
            || trimmed == HOSTS_BEGIN_MARKER
            || trimmed == HOSTS_END_MARKER
            || trimmed.starts_with('#')
        {
            continue;
        }
        let (body, comment) = match raw_line.split_once('#') {
            Some((b, c)) => {
                let c_trim = c.trim();
                (
                    b.trim(),
                    if c_trim.is_empty() {
                        None
                    } else {
                        Some(c_trim.to_string())
                    },
                )
            }
            None => (trimmed, None),
        };
        if body.is_empty() {
            continue;
        }
        let mut parts = body.split_whitespace();
        let Some(ip_raw) = parts.next() else {
            continue;
        };
        let Ok(ip) = validate_hosts_ip(ip_raw) else {
            continue;
        };
        let hostnames: Vec<String> = parts
            .filter_map(|h| validate_hosts_hostname(h).ok())
            .collect();
        if hostnames.is_empty() {
            continue;
        }
        entries.push(CustomHostEntry {
            ip,
            hostnames,
            comment,
        });
    }

    Ok(entries)
}

/// Count non-comment active host lines outside `# BEGIN SELANDIA HOSTS` .. `# END SELANDIA HOSTS`.
pub fn count_external_hosts_entries(raw: &str) -> usize {
    let span = find_hosts_marker_span(raw).ok().flatten();
    let mut count = 0_usize;
    let mut offset = 0_usize;
    for segment in raw.split_inclusive('\n') {
        let line_start = offset;
        offset += segment.len();
        if let Some((b, e)) = span
            && line_start >= b
            && line_start < e
        {
            continue;
        }
        let active = segment.split('#').next().unwrap_or("").trim();
        if !active.is_empty() {
            count += 1;
        }
    }
    count
}

fn render_selandia_hosts_block(entries: &[CustomHostEntry]) -> String {
    let mut out = String::new();
    out.push_str(HOSTS_BEGIN_MARKER);
    out.push('\n');
    out.push_str("# Managed by Selandia Studio · Custom Hosts Entries\n");
    for entry in entries {
        out.push_str(&entry.ip);
        for host in &entry.hostnames {
            out.push(' ');
            out.push_str(host);
        }
        if let Some(ref c) = entry.comment {
            out.push_str(" # ");
            out.push_str(c);
        }
        out.push('\n');
    }
    out.push_str(HOSTS_END_MARKER);
    out.push('\n');
    out
}

/// Losslessly update or remove ONLY `# BEGIN SELANDIA HOSTS` .. `# END SELANDIA HOSTS` inside
/// `/etc/hosts` contents, preserving every external distro/localhost/user byte intact.
pub fn patch_etc_hosts_block(
    existing: &str,
    entries: &[CustomHostEntry],
) -> Result<String, SystemOpsError> {
    let mut validated = Vec::with_capacity(entries.len());
    for entry in entries {
        validated.push(validate_custom_host_entry(entry)?);
    }

    let span = find_hosts_marker_span(existing)?;
    if validated.is_empty() {
        let Some((begin_idx, end_idx)) = span else {
            return Ok(existing.to_string());
        };
        let mut prefix = existing[..begin_idx].to_string();
        let mut suffix = existing[end_idx..].to_string();
        if prefix.ends_with("\n\n") && (suffix.is_empty() || suffix.starts_with('\n')) {
            prefix.pop();
        } else if (prefix.is_empty() || prefix.ends_with('\n')) && suffix.starts_with('\n') {
            suffix.remove(0);
        }
        let mut merged = String::with_capacity(prefix.len() + suffix.len());
        merged.push_str(&prefix);
        merged.push_str(&suffix);
        return Ok(merged);
    }

    let rendered = render_selandia_hosts_block(&validated);
    if let Some((begin_idx, end_idx)) = span {
        let prefix = &existing[..begin_idx];
        let suffix = &existing[end_idx..];
        let mut out = String::with_capacity(prefix.len() + rendered.len() + suffix.len() + 2);
        out.push_str(prefix);
        out.push_str(&rendered);
        if !suffix.is_empty() && !rendered.ends_with('\n') {
            out.push('\n');
        }
        out.push_str(suffix);
        return Ok(out);
    }

    let mut out = String::with_capacity(existing.len() + rendered.len() + 4);
    out.push_str(existing);
    if !out.trim().is_empty() {
        if !out.ends_with('\n') {
            out.push('\n');
        }
        if !out.ends_with("\n\n") {
            out.push('\n');
        }
    } else if !out.is_empty() && !out.ends_with('\n') {
        out.push('\n');
    }
    out.push_str(&rendered);
    Ok(out)
}

/// Probe custom `/etc/hosts` entries from an explicit path (testable without `/etc` access).
pub fn probe_etc_hosts_entries_at(path: &Path) -> Result<HostsEntriesSnapshot, SystemOpsError> {
    let raw = match fs::read_to_string(path) {
        Ok(s) => s,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Ok(HostsEntriesSnapshot {
                custom_entries: Vec::new(),
                system_entries_count: 0,
                hosts_file_exists: false,
            });
        }
        Err(e) => return Err(SystemOpsError::Io(e)),
    };
    let custom_entries = parse_selandia_hosts_block(&raw)?;
    let system_entries_count = count_external_hosts_entries(&raw);
    Ok(HostsEntriesSnapshot {
        custom_entries,
        system_entries_count,
        hosts_file_exists: true,
    })
}

/// Probe custom entries and preserved external entry counts from `/etc/hosts`.
pub fn probe_etc_hosts_entries() -> Result<HostsEntriesSnapshot, SystemOpsError> {
    probe_etc_hosts_entries_at(Path::new(ETC_HOSTS_PATH))
}

/// Build validated `pkexec` argv (`install -Dm0644 <staged_path> /etc/hosts`, no shell).
pub fn build_hosts_polkit_args(staged_path: &Path) -> Result<Vec<String>, SystemOpsError> {
    validate_staged_polkit_file(staged_path)?;
    Ok(vec![
        "install".to_string(),
        "-Dm0644".to_string(),
        staged_path.to_string_lossy().into_owned(),
        ETC_HOSTS_PATH.to_string(),
    ])
}

/// Validate `entries`, back up `/etc/hosts` to `$XDG_STATE_HOME/selandia-niri/config-backups/etc.hosts/`,
/// and atomically update ONLY the `# BEGIN SELANDIA HOSTS` .. `# END SELANDIA HOSTS` block via Polkit.
pub async fn apply_etc_hosts_entries_via_polkit(
    entries: &[CustomHostEntry],
) -> Result<(), SystemOpsError> {
    let mut validated = Vec::with_capacity(entries.len());
    for e in entries {
        validated.push(validate_custom_host_entry(e)?);
    }
    if !ensure_command_available("install") {
        return Err(SystemOpsError::CommandFailed(
            "install command is unavailable".into(),
        ));
    }
    if !ensure_command_available("pkexec") {
        return Err(SystemOpsError::CommandFailed(
            "pkexec is unavailable for privileged /etc/hosts updates".into(),
        ));
    }

    let hosts_path = Path::new(ETC_HOSTS_PATH);
    let existing = match fs::read_to_string(hosts_path) {
        Ok(s) => s,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(e) => return Err(SystemOpsError::Io(e)),
    };

    let patched = patch_etc_hosts_block(&existing, &validated)?;
    if !existing.is_empty() {
        let backups_root = state_root_dir().join("config-backups");
        let _ = create_config_backup_bytes(&backups_root, "etc.hosts", existing.as_bytes())?;
    }

    let staged = write_staged_polkit_file(patched.as_bytes())?;
    let args = build_hosts_polkit_args(&staged.file_path)?;
    run_pkexec_args(&args).await
}

// ============================================================================
// 4. Unit Tests (Temp Dirs, Fixtures & Strict Validation)
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn unique_tmp_dir(tag: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let p = env::temp_dir().join(format!("selandia-netadv-{tag}-{}-{nanos}", std::process::id()));
        let _ = fs::remove_dir_all(&p);
        fs::create_dir_all(&p).unwrap();
        p
    }

    #[test]
    fn parses_nmcli_saved_connections_with_escaped_colons_and_skips_loopback() {
        let sample = "\
lo:11111111-1111-1111-1111-111111111111:loopback:no:lo:activated
Home\\:5G\\\\Guest:22222222-2222-4222-8222-222222222222:802-11-wireless:yes:wlan0:activated
Corp WireGuard:33333333-3333-4333-8333-333333333333:wireguard:no:--:--
Office OpenVPN:44444444-4444-4444-8444-444444444444:vpn:yes:--:activating
";
        let conns = parse_nmcli_connections(sample);
        assert_eq!(conns.len(), 3);

        // Active items sorted first alphabetically (`Home:5G\Guest` before `Office OpenVPN`)
        assert_eq!(conns[0].name, "Home:5G\\Guest");
        assert!(conns[0].autoconnect);
        assert!(conns[0].is_active);
        assert!(!conns[0].is_vpn_or_tunnel);
        assert_eq!(conns[0].device.as_deref(), Some("wlan0"));

        assert_eq!(conns[1].name, "Office OpenVPN");
        assert!(conns[1].is_active);
        assert!(conns[1].is_vpn_or_tunnel);
        assert_eq!(conns[1].device, None);

        assert_eq!(conns[2].name, "Corp WireGuard");
        assert!(!conns[2].autoconnect);
        assert!(!conns[2].is_active);
        assert!(conns[2].is_vpn_or_tunnel);
    }

    #[test]
    fn validates_nmcli_uuid_name_and_refuses_active_delete_cleanly() {
        let good_uuid = "22222222-2222-4222-8222-222222222222";
        assert_eq!(validate_nm_uuid(good_uuid).unwrap(), good_uuid);
        assert!(validate_nm_uuid("").is_err());
        assert!(validate_nm_uuid("-not-a-uuid").is_err());
        assert!(validate_nm_uuid("22222222-2222-4222-8222-22222222222").is_err());
        assert!(validate_nm_uuid("zzzzzzzz-2222-4222-8222-222222222222").is_err());

        assert!(validate_nm_profile_name("Home Wi-Fi").is_ok());
        assert!(validate_nm_profile_name("").is_err());
        assert!(validate_nm_profile_name("-bad-flag").is_err());
        assert!(validate_nm_profile_name("bad\nname").is_err());

        let up_args = build_nmcli_connection_toggle_args(good_uuid, true).unwrap();
        assert_eq!(up_args, vec!["connection", "up", "uuid", good_uuid]);
        let ac_args = build_nmcli_autoconnect_args(good_uuid, false).unwrap();
        assert_eq!(
            ac_args,
            vec![
                "connection",
                "modify",
                "uuid",
                good_uuid,
                "connection.autoconnect",
                "no"
            ]
        );

        let active_profile = NmSavedConnection {
            name: "Active Tunnel".into(),
            uuid: good_uuid.into(),
            conn_type: "wireguard".into(),
            autoconnect: false,
            device: Some("wg0".into()),
            state: Some("activated".into()),
            is_active: true,
            is_vpn_or_tunnel: true,
        };
        assert!(build_nmcli_delete_args(&active_profile).is_err());

        let inactive_profile = NmSavedConnection {
            is_active: false,
            state: None,
            device: None,
            ..active_profile
        };
        let del_args = build_nmcli_delete_args(&inactive_profile).unwrap();
        assert_eq!(del_args, vec!["connection", "delete", "uuid", good_uuid]);
    }

    #[test]
    fn parses_wireguard_dump_without_secrets_and_merges_sysfs_fallback() {
        let dump = "\
wg0\tSECRET_PRIVATE_KEY_NEVER_STORED\tPUBLIC_IFACE_KEY_1\t51820\toff
wg0\tPEER_PUB_A\tSECRET_PSK\t203.0.113.10:51820\t10.8.0.0/24,fd00::/64\t1700000000\t1048576\t524288\t25
wg0\tPEER_PUB_B\t(none)\t(none)\t(none)\t0\t0\t0\toff
";
        let wg_list = parse_wg_show_dump(dump);
        assert_eq!(wg_list.len(), 1);
        assert_eq!(wg_list[0].interface, "wg0");
        assert_eq!(wg_list[0].public_key.as_deref(), Some("PUBLIC_IFACE_KEY_1"));
        assert_eq!(wg_list[0].listen_port, Some(51820));
        assert!(!wg_list[0].telemetry_limited);
        assert_eq!(wg_list[0].peers.len(), 2);
        assert_eq!(wg_list[0].peers[0].endpoint.as_deref(), Some("203.0.113.10:51820"));
        assert_eq!(wg_list[0].peers[0].allowed_ips, vec!["10.8.0.0/24", "fd00::/64"]);
        assert_eq!(wg_list[0].peers[0].rx_bytes, 1_048_576);
        assert_eq!(wg_list[0].peers[0].persistent_keepalive, Some(25));
        assert_eq!(wg_list[0].peers[1].latest_handshake_epoch, None);
        assert_eq!(wg_list[0].peers[1].persistent_keepalive, None);

        // Sysfs fallback in temp dir (DEVTYPE=wireguard + IFF_UP flags)
        let tmp = unique_tmp_dir("wg-sysfs");
        let wg0_dir = tmp.join("wg0");
        let wg1_dir = tmp.join("wg1");
        let eth0_dir = tmp.join("eth0");
        fs::create_dir_all(&wg0_dir).unwrap();
        fs::create_dir_all(&wg1_dir).unwrap();
        fs::create_dir_all(&eth0_dir).unwrap();

        fs::write(wg0_dir.join("uevent"), "INTERFACE=wg0\nDEVTYPE=wireguard\n").unwrap();
        fs::write(wg0_dir.join("operstate"), "unknown\n").unwrap();
        fs::write(wg0_dir.join("flags"), "0xd1\n").unwrap();

        fs::write(wg1_dir.join("uevent"), "INTERFACE=wg1\nDEVTYPE=wireguard\n").unwrap();
        fs::write(wg1_dir.join("operstate"), "unknown\n").unwrap();
        fs::write(wg1_dir.join("flags"), "0x90\n").unwrap();

        fs::write(eth0_dir.join("uevent"), "INTERFACE=eth0\n").unwrap();

        let sysfs_list = probe_wireguard_sysfs_in(&tmp);
        assert_eq!(sysfs_list.len(), 2);
        assert_eq!(sysfs_list[0].interface, "wg0");
        assert_eq!(sysfs_list[0].operstate, "up");
        assert!(sysfs_list[0].telemetry_limited);
        assert_eq!(sysfs_list[1].interface, "wg1");
        assert_eq!(sysfs_list[1].operstate, "down");

        let merged = merge_wireguard_probes(wg_list, sysfs_list);
        assert_eq!(merged.len(), 2);
        assert!(!merged[0].telemetry_limited);
        assert_eq!(merged[0].peers.len(), 2);
        assert!(merged[1].telemetry_limited);
        assert_eq!(merged[1].operstate, "down");

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn validates_writes_reads_and_isolates_proxy_environment_d_dropin() {
        assert_eq!(
            validate_proxy_url("http://127.0.0.1:7890").unwrap(),
            "http://127.0.0.1:7890"
        );
        assert_eq!(
            validate_proxy_url("SOCKS5H://[::1]:1080").unwrap(),
            "socks5h://[::1]:1080"
        );
        assert_eq!(
            validate_proxy_url("https://user:pass@proxy.corp.local:8443/").unwrap(),
            "https://user:pass@proxy.corp.local:8443/"
        );

        for bad_url in [
            "ftp://127.0.0.1:21",
            "http://127.0.0.1",
            "http://127.0.0.1:0",
            "http://127.0.0.1:70000",
            "http://bad host:8080",
            "http://127.0.0.1:7890/path",
            "http://127.0.0.1:7890\nEVIL=1",
            "http://127.0.0.1:7890;rm",
        ] {
            assert!(
                validate_proxy_url(bad_url).is_err(),
                "expected proxy URL validation failure for {bad_url:?}"
            );
        }

        assert_eq!(
            validate_no_proxy_list("localhost, 127.0.0.1, ::1, .corp.local, 10.0.0.0/8").unwrap(),
            "localhost,127.0.0.1,::1,.corp.local,10.0.0.0/8"
        );
        assert!(validate_no_proxy_list("localhost,,127.0.0.1").is_err());
        assert!(validate_no_proxy_list("bad host").is_err());
        assert!(validate_no_proxy_list("localhost\nEVIL=1").is_err());

        let tmp = unique_tmp_dir("proxy");
        let env_dir = tmp.join("environment.d");
        fs::create_dir_all(&env_dir).unwrap();
        let sibling = env_dir.join("10-user-custom.conf");
        fs::write(&sibling, "EDITOR=nvim\n").unwrap();

        let target = env_dir.join("60-selandia-proxy.conf");
        let cfg = SystemProxyConfig {
            enabled: true,
            http_proxy: "http://127.0.0.1:7890".into(),
            https_proxy: "http://127.0.0.1:7890".into(),
            all_proxy: "socks5://127.0.0.1:7891".into(),
            no_proxy: "localhost, 127.0.0.1, ::1".into(),
        };
        apply_system_proxy_config_at(&target, &cfg).unwrap();
        assert!(target.is_file());
        let raw = fs::read_to_string(&target).unwrap();
        assert!(raw.contains("HTTP_PROXY=http://127.0.0.1:7890\n"));
        assert!(raw.contains("http_proxy=http://127.0.0.1:7890\n"));
        assert!(raw.contains("HTTPS_PROXY=http://127.0.0.1:7890\n"));
        assert!(raw.contains("ALL_PROXY=socks5://127.0.0.1:7891\n"));
        assert!(raw.contains("no_proxy=localhost,127.0.0.1,::1\n"));

        let parsed = probe_system_proxy_config_at(&target);
        assert!(parsed.enabled);
        assert_eq!(parsed.http_proxy, "http://127.0.0.1:7890");
        assert_eq!(parsed.all_proxy, "socks5://127.0.0.1:7891");
        assert_eq!(parsed.no_proxy, "localhost,127.0.0.1,::1");

        // Disabling removes ONLY 60-selandia-proxy.conf and leaves sibling untouched
        let disabled = SystemProxyConfig {
            enabled: false,
            ..cfg
        };
        apply_system_proxy_config_at(&target, &disabled).unwrap();
        assert!(!target.exists());
        assert_eq!(fs::read_to_string(&sibling).unwrap(), "EDITOR=nvim\n");

        // Cannot enable with all proxy URLs empty
        assert!(
            apply_system_proxy_config_at(
                &target,
                &SystemProxyConfig {
                    enabled: true,
                    http_proxy: String::new(),
                    https_proxy: String::new(),
                    all_proxy: String::new(),
                    no_proxy: "localhost".into(),
                }
            )
            .is_err()
        );

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn lossless_hosts_marker_patch_and_polkit_args_work_cleanly() {
        assert_eq!(validate_hosts_ip("127.0.0.1").unwrap(), "127.0.0.1");
        assert_eq!(validate_hosts_ip("2001:db8:0:0::1").unwrap(), "2001:db8::1");
        assert!(validate_hosts_ip("999.0.0.1").is_err());
        assert!(validate_hosts_ip("127.0.0.1/24").is_err());

        assert_eq!(validate_hosts_hostname("api.dev.local").unwrap(), "api.dev.local");
        assert!(validate_hosts_hostname("-bad.local").is_err());
        assert!(validate_hosts_hostname("bad..local").is_err());
        assert!(validate_hosts_hostname("bad host").is_err());

        let base_hosts = "\
# Static table lookup for hostnames.
# See hosts(5) for details.
127.0.0.1\tlocalhost
::1\t\tlocalhost
192.168.1.50\tnas.home # manual entry
";
        let entries = vec![
            CustomHostEntry {
                ip: "127.0.0.1".into(),
                hostnames: vec!["api.local".into(), "web.local".into()],
                comment: Some("local dev".into()),
            },
            CustomHostEntry {
                ip: "::1".into(),
                hostnames: vec!["ipv6-dev.local".into()],
                comment: None,
            },
        ];

        let patched = patch_etc_hosts_block(base_hosts, &entries).unwrap();
        assert!(patched.starts_with(base_hosts));
        assert!(patched.contains("# BEGIN SELANDIA HOSTS\n"));
        assert!(patched.contains("127.0.0.1 api.local web.local # local dev\n"));
        assert!(patched.contains("::1 ipv6-dev.local\n"));
        assert!(patched.contains("# END SELANDIA HOSTS\n"));

        let parsed_entries = parse_selandia_hosts_block(&patched).unwrap();
        assert_eq!(parsed_entries, entries);
        assert_eq!(count_external_hosts_entries(&patched), 3);

        // Update block in place while preserving trailing manual entry added later
        let with_tail = format!("{patched}\n10.0.0.99 extra-manual\n");
        let updated = patch_etc_hosts_block(
            &with_tail,
            &[CustomHostEntry {
                ip: "10.10.0.5".into(),
                hostnames: vec!["db.internal".into()],
                comment: None,
            }],
        )
        .unwrap();
        assert!(updated.contains("192.168.1.50\tnas.home # manual entry\n"));
        assert!(updated.contains("10.0.0.99 extra-manual\n"));
        assert!(!updated.contains("api.local"));
        assert!(updated.contains("10.10.0.5 db.internal\n"));
        assert_eq!(count_external_hosts_entries(&updated), 4);

        // Removing all custom entries leaves all original lines intact
        let cleared = patch_etc_hosts_block(&patched, &[]).unwrap();
        assert_eq!(cleared, base_hosts);

        // Unclosed / unmatched markers are safely rejected instead of corrupting /etc/hosts
        let broken = format!("{base_hosts}\n{HOSTS_BEGIN_MARKER}\n127.0.0.1 broken.local\n");
        assert!(patch_etc_hosts_block(&broken, &entries).is_err());

        // Probe file in temp dir + Polkit arg check
        let tmp = unique_tmp_dir("hosts");
        let hosts_tmp = tmp.join("hosts");
        fs::write(&hosts_tmp, &patched).unwrap();
        let snap = probe_etc_hosts_entries_at(&hosts_tmp).unwrap();
        assert!(snap.hosts_file_exists);
        assert_eq!(snap.custom_entries, entries);
        assert_eq!(snap.system_entries_count, 3);

        let missing_snap = probe_etc_hosts_entries_at(&tmp.join("missing-hosts")).unwrap();
        assert!(!missing_snap.hosts_file_exists);
        assert!(missing_snap.custom_entries.is_empty());

        let staged = write_staged_polkit_file(patched.as_bytes()).unwrap();
        let polkit_args = build_hosts_polkit_args(&staged.file_path).unwrap();
        assert_eq!(polkit_args[0], "install");
        assert_eq!(polkit_args[1], "-Dm0644");
        assert_eq!(polkit_args[3], ETC_HOSTS_PATH);

        let _ = fs::remove_dir_all(&tmp);
    }
}
