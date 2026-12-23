//! Network interface, IP/gateway/DNS inspector, NetworkManager quick DNS preset switcher,
//! and allowlisted remote service (`sshd.service`, `tailscaled.service`, user `xdg-desktop-portal`)
//! governance for universal `x86_64` Arch Linux hosts.

use std::collections::BTreeSet;
use std::env;
use std::fs;
use std::net::IpAddr;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::Stdio;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tokio::process::Command;

use crate::system_ops::SystemOpsError;

/// Strictly allowlisted system remote-access units controllable via Polkit.
pub const ALLOWED_REMOTE_SERVICE_UNITS: &[&str] = &["sshd.service", "tailscaled.service"];

const NMCLI_DEVICE_FIELDS: &str = "GENERAL.DEVICE,GENERAL.TYPE,GENERAL.STATE,GENERAL.CONNECTION,GENERAL.HWADDR,IP4.ADDRESS,IP4.GATEWAY,IP4.DNS,IP6.ADDRESS";

/// Summary of a detected network interface, IPv4/IPv6 addresses, gateway, and active DNS resolvers.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct NetworkInterfaceSummary {
    pub device: String,
    pub kind: String,
    pub state: String,
    pub connection: String,
    pub ipv4_addrs: Vec<String>,
    pub ipv6_addrs: Vec<String>,
    pub gateway: Option<String>,
    pub dns_servers: Vec<String>,
    pub mac: Option<String>,
}

/// Curated DNS resolver presets for one-click NetworkManager connection switching.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DnsPreset {
    AutomaticDhcp,
    Cloudflare,
    Quad9,
    Google,
    AliDns,
}

impl DnsPreset {
    pub const ALL: [Self; 5] = [
        Self::AutomaticDhcp,
        Self::Cloudflare,
        Self::Quad9,
        Self::Google,
        Self::AliDns,
    ];

    /// Return the static IPv4 DNS servers for this preset (`[]` restores DHCP automatic DNS).
    pub const fn ipv4_servers(&self) -> &'static [&'static str] {
        match self {
            Self::AutomaticDhcp => &[],
            Self::Cloudflare => &["1.1.1.1", "1.0.0.1"],
            Self::Quad9 => &["9.9.9.9", "149.112.112.112"],
            Self::Google => &["8.8.8.8", "8.8.4.4"],
            Self::AliDns => &["223.5.5.5", "223.6.6.6"],
        }
    }

    /// Return the static IPv6 DNS servers paired with this preset (`[]` restores automatic DNS).
    /// Setting both `ipv4.dns`/`ipv6.dns` prevents ISP IPv6 DNS leaks on dual-stack hosts.
    pub const fn ipv6_servers(&self) -> &'static [&'static str] {
        match self {
            Self::AutomaticDhcp => &[],
            Self::Cloudflare => &["2606:4700:4700::1111", "2606:4700:4700::1001"],
            Self::Quad9 => &["2620:fe::fe", "2620:fe::9"],
            Self::Google => &["2001:4860:4860::8888", "2001:4860:4860::8844"],
            Self::AliDns => &["2400:3200::1", "2400:3200:baba::1"],
        }
    }
}

/// Strictly allowlisted system remote-access services controllable via Polkit.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RemoteServiceKind {
    Sshd,
    Tailscaled,
}

impl RemoteServiceKind {
    pub const ALL: [Self; 2] = [Self::Sshd, Self::Tailscaled];

    /// Return the canonical systemd unit name for this remote service.
    pub const fn unit_name(&self) -> &'static str {
        match self {
            Self::Sshd => "sshd.service",
            Self::Tailscaled => "tailscaled.service",
        }
    }
}

fn command_in_path(bin: &str) -> bool {
    let Some(path_var) = env::var_os("PATH") else {
        return false;
    };
    env::split_paths(&path_var).any(|dir| {
        let candidate = dir.join(bin);
        fs::metadata(&candidate)
            .is_ok_and(|m| m.is_file() && (m.permissions().mode() & 0o111) != 0)
    })
}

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
            && addr.parse::<IpAddr>().is_ok()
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
/// Handles indexed keys (`IP4.ADDRESS[1]`, `IP4.DNS[1]`, `IP6.ADDRESS[1]`), unescapes `nmcli -t`
/// escaped colons (`\:`) in MAC and IPv6 addresses, and skips loopback (`lo`) entries.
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
            "IP4.DNS" => {
                if let Some(val) = normalize_nmcli_field(raw_val) {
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

fn probe_network_interfaces_fallback(
    sys_net_dir: &Path,
    resolv_conf_path: &Path,
) -> Vec<NetworkInterfaceSummary> {
    let dns_servers = fs::read_to_string(resolv_conf_path)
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
        let operstate = fs::read_to_string(dev_dir.join("operstate"))
            .map(|s| s.trim().to_string())
            .unwrap_or_else(|_| "unknown".to_string());
        let mac = fs::read_to_string(dev_dir.join("address"))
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

/// Probe active network interfaces, IPs, gateways, and DNS resolvers using `nmcli` (4s timeout),
/// skipping `lo` and falling back cleanly to `/sys/class/net` + `/etc/resolv.conf` if `nmcli` is
/// absent or NetworkManager is inactive.
pub async fn probe_network_interfaces() -> Vec<NetworkInterfaceSummary> {
    if command_in_path("nmcli") {
        let mut cmd = Command::new("nmcli");
        cmd.args(["-t", "-f", NMCLI_DEVICE_FIELDS, "device", "show"])
            .env("LC_ALL", "C")
            .stdin(Stdio::null())
            .kill_on_drop(true);

        if let Ok(Ok(out)) = tokio::time::timeout(Duration::from_secs(4), cmd.output()).await
            && out.status.success()
        {
            let raw = String::from_utf8_lossy(&out.stdout);
            let mut parsed = parse_nmcli_device_show(&raw);
            if !parsed.is_empty() {
                if parsed.iter().all(|i| i.dns_servers.is_empty())
                    && let Ok(resolv_raw) = tokio::fs::read_to_string("/etc/resolv.conf").await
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
        }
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

fn validate_nm_connection_name(connection_name: &str) -> Result<&str, SystemOpsError> {
    let trimmed = connection_name.trim();
    if connection_name.is_empty()
        || trimmed.is_empty()
        || connection_name.starts_with('-')
        || trimmed.starts_with('-')
        || connection_name.contains('\0')
        || connection_name.chars().any(char::is_control)
    {
        return Err(SystemOpsError::Validation(format!(
            "invalid NetworkManager connection name: {connection_name:?}"
        )));
    }
    Ok(connection_name)
}

/// Return the primary active NetworkManager connection interface suitable for DNS switching.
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

/// Match an active DNS server list against a built-in [`DnsPreset`] (`None` when custom or router DHCP).
/// Handles dual-stack hosts where IPv6 nameservers accompany the preset's IPv4 nameservers.
pub fn detect_matching_dns_preset(dns_servers: &[String]) -> Option<DnsPreset> {
    let ipv4_servers: Vec<&str> = dns_servers
        .iter()
        .map(|s| s.trim())
        .filter(|s| !s.is_empty() && !s.contains(':'))
        .collect();
    let first = *ipv4_servers.first()?;
    for preset in [
        DnsPreset::Cloudflare,
        DnsPreset::Quad9,
        DnsPreset::Google,
        DnsPreset::AliDns,
    ] {
        let expected = preset.ipv4_servers();
        if first == expected[0] && ipv4_servers.iter().all(|ip| expected.contains(ip)) {
            return Some(preset);
        }
    }
    None
}

/// Build validated `nmcli` arguments for updating BOTH IPv4 and IPv6 DNS settings on
/// `connection_name` so dual-stack hosts do not leak DNS queries over ISP IPv6 nameservers
/// when a custom DNS preset is active.
pub fn build_nmcli_dns_modify_args(
    connection_name: &str,
    preset: DnsPreset,
) -> Result<Vec<String>, SystemOpsError> {
    let valid_conn = validate_nm_connection_name(connection_name)?;
    let servers = preset.ipv4_servers();
    let v6_servers = preset.ipv6_servers();
    let (dns_value, v6_dns_value, ignore_auto_dns) = if servers.is_empty() {
        (String::new(), String::new(), "no")
    } else {
        (servers.join(" "), v6_servers.join(" "), "yes")
    };
    Ok(vec![
        "connection".to_string(),
        "modify".to_string(),
        "id".to_string(),
        valid_conn.to_string(),
        "ipv4.dns".to_string(),
        dns_value,
        "ipv4.ignore-auto-dns".to_string(),
        ignore_auto_dns.to_string(),
        "ipv6.dns".to_string(),
        v6_dns_value,
        "ipv6.ignore-auto-dns".to_string(),
        ignore_auto_dns.to_string(),
    ])
}

fn format_command_failure_detail(out: &std::process::Output, fallback_op: &str) -> String {
    let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
    if !stderr.is_empty() {
        return stderr;
    }
    let stdout = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if !stdout.is_empty() {
        return stdout;
    }
    format!(
        "{fallback_op} exited with status {}",
        out.status.code().unwrap_or(-1)
    )
}

fn classify_nmcli_failure(out: &std::process::Output, fallback_op: &str) -> SystemOpsError {
    let detail = format_command_failure_detail(out, fallback_op);
    let lower = detail.to_ascii_lowercase();
    if lower.contains("not authorized") || lower.contains("authentication") {
        SystemOpsError::PermissionDenied(detail)
    } else {
        SystemOpsError::CommandFailed(detail)
    }
}

/// Apply a [`DnsPreset`] to an active NetworkManager connection (`nmcli connection modify` +
/// `nmcli connection up`) with a strict 15-second timeout.
pub async fn apply_nm_connection_dns(
    connection_name: &str,
    preset: DnsPreset,
) -> Result<(), SystemOpsError> {
    let modify_args = build_nmcli_dns_modify_args(connection_name, preset)?;
    if !command_in_path("nmcli") {
        return Err(SystemOpsError::CommandFailed(
            "nmcli is not installed to modify NetworkManager DNS settings".into(),
        ));
    }

    let conn_owned = connection_name.to_string();
    tokio::time::timeout(Duration::from_secs(15), async move {
        let mut mod_cmd = Command::new("nmcli");
        mod_cmd
            .args(&modify_args)
            .env("LC_ALL", "C")
            .stdin(Stdio::null())
            .kill_on_drop(true);
        let mod_out = mod_cmd.output().await?;
        if !mod_out.status.success() {
            return Err(classify_nmcli_failure(&mod_out, "nmcli connection modify"));
        }

        // Prefer `nmcli device reapply` when we can resolve the active device so live TCP flows stay up;
        // fall back to `nmcli connection up id <conn>` if reapply fails or no device matches.
        let mut reapplied = false;
        if let Ok(dev_out) = Command::new("nmcli")
            .args(["-t", "-f", "DEVICE,CONNECTION", "device", "status"])
            .env("LC_ALL", "C")
            .stdin(Stdio::null())
            .kill_on_drop(true)
            .output()
            .await
            && dev_out.status.success()
            && let Some(dev_name) = String::from_utf8_lossy(&dev_out.stdout)
                .lines()
                .find_map(|l| {
                    let (dev, conn) = l.split_once(':')?;
                    (conn == conn_owned && !dev.is_empty()).then(|| dev.to_string())
                })
            && let Ok(re_out) = Command::new("nmcli")
                .args(["device", "reapply", &dev_name])
                .env("LC_ALL", "C")
                .stdin(Stdio::null())
                .kill_on_drop(true)
                .output()
                .await
            && re_out.status.success()
        {
            reapplied = true;
        }
        if !reapplied {
            let mut up_cmd = Command::new("nmcli");
            up_cmd
                .args(["connection", "up", "id", &conn_owned])
                .env("LC_ALL", "C")
                .stdin(Stdio::null())
                .kill_on_drop(true);
            let up_out = up_cmd.output().await?;
            if !up_out.status.success() {
                return Err(classify_nmcli_failure(&up_out, "nmcli connection up"));
            }
        }
        Ok(())
    })
    .await
    .map_err(|_| {
        SystemOpsError::CommandFailed("timed out applying NetworkManager DNS preset".into())
    })?
}

/// Build direct `systemctl` argv for enabling/disabling an allowlisted [`RemoteServiceKind`] via Polkit.
pub fn build_remote_service_polkit_args(service: RemoteServiceKind, enable: bool) -> Vec<String> {
    let unit = service.unit_name();
    debug_assert!(ALLOWED_REMOTE_SERVICE_UNITS.contains(&unit));
    let verb = if enable { "enable" } else { "disable" };
    vec![
        "systemctl".to_string(),
        verb.to_string(),
        "--now".to_string(),
        unit.to_string(),
    ]
}

/// Check dynamically whether an allowlisted remote service (`sshd` / `tailscaled`) is installed.
pub fn is_remote_service_installed(service: RemoteServiceKind) -> bool {
    let unit = service.unit_name();
    if Path::new("/usr/lib/systemd/system").join(unit).is_file()
        || Path::new("/etc/systemd/system").join(unit).is_file()
    {
        return true;
    }
    match service {
        RemoteServiceKind::Sshd => {
            command_in_path("sshd")
                || Path::new("/usr/bin/sshd").is_file()
                || Path::new("/usr/sbin/sshd").is_file()
        }
        RemoteServiceKind::Tailscaled => {
            command_in_path("tailscale") || command_in_path("tailscaled")
        }
    }
}

/// Enable or disable an allowlisted remote system service (`sshd.service` or `tailscaled.service`)
/// using direct `pkexec systemctl <enable|disable> --now <unit>` with a 60-second timeout.
pub async fn control_remote_service_via_polkit(
    service: RemoteServiceKind,
    enable: bool,
) -> Result<(), SystemOpsError> {
    let unit = service.unit_name();
    if !ALLOWED_REMOTE_SERVICE_UNITS.contains(&unit) {
        return Err(SystemOpsError::Validation(format!(
            "remote service unit '{unit}' is not in allowlist"
        )));
    }
    if !command_in_path("systemctl") {
        return Err(SystemOpsError::CommandFailed(
            "systemctl is unavailable to control system services".into(),
        ));
    }
    if !command_in_path("pkexec") {
        return Err(SystemOpsError::CommandFailed(
            "pkexec is unavailable for privileged remote service control".into(),
        ));
    }

    let args = build_remote_service_polkit_args(service, enable);
    crate::polkit::run_pkexec_strict_async(&args, Duration::from_secs(60), unit)
        .await
        .map(|_| ())
        .map_err(|err| match err {
            crate::polkit::PkexecError::Dismissed => {
                SystemOpsError::PermissionDenied("Polkit authentication cancelled or dismissed".into())
            }
            crate::polkit::PkexecError::AuthOrExecFailed(detail) => {
                SystemOpsError::PermissionDenied(detail)
            }
            other => SystemOpsError::CommandFailed(other.to_string()),
        })
}

/// Restart the current user's `xdg-desktop-portal.service` (`systemctl --user restart ...`,
/// 10-second timeout) to recover Wayland screen sharing / remote desktop portals safely.
pub async fn restart_xdg_portal_user() -> Result<(), SystemOpsError> {
    if !command_in_path("systemctl") {
        return Err(SystemOpsError::CommandFailed(
            "systemctl is unavailable to restart xdg-desktop-portal.service".into(),
        ));
    }

    let mut cmd = Command::new("systemctl");
    cmd.args(["--user", "restart", "xdg-desktop-portal.service"])
        .env("LC_ALL", "C")
        .stdin(Stdio::null())
        .kill_on_drop(true);

    let out = tokio::time::timeout(Duration::from_secs(10), cmd.output())
        .await
        .map_err(|_| {
            SystemOpsError::CommandFailed(
                "timed out restarting user xdg-desktop-portal.service".into(),
            )
        })??;

    if !out.status.success() {
        return Err(SystemOpsError::CommandFailed(
            format_command_failure_detail(&out, "systemctl --user restart"),
        ));
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::{SystemTime, UNIX_EPOCH};

    use super::*;

    #[test]
    fn parses_multi_nic_nmcli_device_show_with_escaped_colons_and_skips_loopback() {
        let sample = "\
GENERAL.DEVICE:enp132s0
GENERAL.TYPE:ethernet
GENERAL.STATE:100 (connected)
GENERAL.CONNECTION:Wired connection 1
GENERAL.HWADDR:00\\:E2\\:69\\:97\\:4D\\:84
IP4.ADDRESS[1]:192.168.6.185/24
IP4.GATEWAY:192.168.6.1
IP4.DNS[1]:1.1.1.1
IP4.DNS[2]:1.0.0.1
IP6.ADDRESS[1]:fe80\\:\\:45\\:1ea2\\:d377\\:54/64

GENERAL.DEVICE:lo
GENERAL.TYPE:loopback
GENERAL.STATE:100 (connected (externally))
GENERAL.CONNECTION:lo
GENERAL.HWADDR:00\\:00\\:00\\:00\\:00\\:00
IP4.ADDRESS[1]:127.0.0.1/8
IP4.GATEWAY:--
IP6.ADDRESS[1]:\\:\\:1/128

GENERAL.DEVICE:wlp131s0f0
GENERAL.TYPE:wifi
GENERAL.STATE:100 (connected)
GENERAL.CONNECTION:Studio\\:Lab\\\\5G
GENERAL.HWADDR:CA:29:15:99:8A:F8
IP4.ADDRESS[1]:10.0.0.42/24
IP4.ADDRESS[2]:10.0.0.42/24
IP4.GATEWAY:10.0.0.1
IP4.DNS[1]:223.5.5.5
IP6.ADDRESS[1]:240e\\:3b1\\:1234\\:\\:88/64
";

        let parsed = parse_nmcli_device_show(sample);
        assert_eq!(parsed.len(), 2);

        let eth = &parsed[0];
        assert_eq!(eth.device, "enp132s0");
        assert_eq!(eth.kind, "ethernet");
        assert_eq!(eth.state, "100 (connected)");
        assert_eq!(eth.connection, "Wired connection 1");
        assert_eq!(eth.mac.as_deref(), Some("00:E2:69:97:4D:84"));
        assert_eq!(eth.ipv4_addrs, vec!["192.168.6.185/24"]);
        assert_eq!(eth.gateway.as_deref(), Some("192.168.6.1"));
        assert_eq!(eth.dns_servers, vec!["1.1.1.1", "1.0.0.1"]);
        assert_eq!(eth.ipv6_addrs, vec!["fe80::45:1ea2:d377:54/64"]);

        let wifi = &parsed[1];
        assert_eq!(wifi.device, "wlp131s0f0");
        assert_eq!(wifi.kind, "wifi");
        assert_eq!(wifi.connection, "Studio:Lab\\5G");
        assert_eq!(wifi.mac.as_deref(), Some("CA:29:15:99:8A:F8"));
        assert_eq!(wifi.ipv4_addrs, vec!["10.0.0.42/24"]);
        assert_eq!(wifi.gateway.as_deref(), Some("10.0.0.1"));
        assert_eq!(wifi.dns_servers, vec!["223.5.5.5"]);
        assert_eq!(wifi.ipv6_addrs, vec!["240e:3b1:1234::88/64"]);
    }

    #[test]
    fn parses_resolv_conf_nameservers_ignoring_comments_and_duplicates() {
        let raw = "
# Generated by NetworkManager
search lan example.local
nameserver 1.1.1.1 # primary
nameserver\t9.9.9.9
; legacy comment
nameserver 1.1.1.1
nameserver 2606:4700:4700::1111
nameserver fe80::1%eth0
nameserver not-an-ip
";
        assert_eq!(
            parse_resolv_conf_nameservers(raw),
            vec![
                "1.1.1.1".to_string(),
                "9.9.9.9".to_string(),
                "2606:4700:4700::1111".to_string(),
                "fe80::1%eth0".to_string(),
            ]
        );
    }

    #[test]
    fn dns_preset_servers_and_nmcli_args_validate_connection_names() {
        assert!(DnsPreset::AutomaticDhcp.ipv4_servers().is_empty());
        assert_eq!(DnsPreset::Cloudflare.ipv4_servers(), &["1.1.1.1", "1.0.0.1"]);
        assert_eq!(DnsPreset::Quad9.ipv4_servers(), &["9.9.9.9", "149.112.112.112"]);
        assert_eq!(DnsPreset::Google.ipv4_servers(), &["8.8.8.8", "8.8.4.4"]);
        assert_eq!(DnsPreset::AliDns.ipv4_servers(), &["223.5.5.5", "223.6.6.6"]);

        assert_eq!(
            build_nmcli_dns_modify_args("Wired connection 1", DnsPreset::Cloudflare).unwrap(),
            vec![
                "connection",
                "modify",
                "id",
                "Wired connection 1",
                "ipv4.dns",
                "1.1.1.1 1.0.0.1",
                "ipv4.ignore-auto-dns",
                "yes",
                "ipv6.dns",
                "2606:4700:4700::1111 2606:4700:4700::1001",
                "ipv6.ignore-auto-dns",
                "yes",
            ]
        );
        assert_eq!(
            build_nmcli_dns_modify_args("HomeWiFi", DnsPreset::AutomaticDhcp).unwrap(),
            vec![
                "connection",
                "modify",
                "id",
                "HomeWiFi",
                "ipv4.dns",
                "",
                "ipv4.ignore-auto-dns",
                "no",
                "ipv6.dns",
                "",
                "ipv6.ignore-auto-dns",
                "no",
            ]
        );

        for bad in ["", "   ", "-evil", "--help", " -leading-dash", "bad\0conn", "bad\nconn"] {
            assert!(
                matches!(
                    build_nmcli_dns_modify_args(bad, DnsPreset::Quad9),
                    Err(SystemOpsError::Validation(_))
                ),
                "expected Validation error for connection name {bad:?}"
            );
        }
    }

    #[test]
    fn remote_service_kind_unit_allowlist_and_polkit_args_are_strict() {
        assert_eq!(RemoteServiceKind::Sshd.unit_name(), "sshd.service");
        assert_eq!(RemoteServiceKind::Tailscaled.unit_name(), "tailscaled.service");
        for kind in RemoteServiceKind::ALL {
            assert!(ALLOWED_REMOTE_SERVICE_UNITS.contains(&kind.unit_name()));
        }

        assert_eq!(
            build_remote_service_polkit_args(RemoteServiceKind::Sshd, true),
            vec!["systemctl", "enable", "--now", "sshd.service"]
        );
        assert_eq!(
            build_remote_service_polkit_args(RemoteServiceKind::Tailscaled, false),
            vec!["systemctl", "disable", "--now", "tailscaled.service"]
        );
    }

    #[test]
    fn primary_connection_display_selection_and_preset_detection_work() {
        let ifaces = parse_nmcli_device_show(
            "\
GENERAL.DEVICE:docker0
GENERAL.TYPE:bridge
GENERAL.STATE:100 (connected (externally))
GENERAL.CONNECTION:docker0
IP4.ADDRESS[1]:172.17.0.1/16

GENERAL.DEVICE:enp132s0
GENERAL.TYPE:ethernet
GENERAL.STATE:100 (connected)
GENERAL.CONNECTION:Wired connection 1
IP4.ADDRESS[1]:192.168.6.185/24
IP4.GATEWAY:192.168.6.1
IP4.DNS[1]:9.9.9.9
IP4.DNS[2]:149.112.112.112

GENERAL.DEVICE:wlp131s0f0
GENERAL.TYPE:wifi
GENERAL.STATE:20 (unavailable)
GENERAL.CONNECTION:
",
        );

        let displayed = select_display_interfaces(&ifaces);
        assert_eq!(displayed.len(), 1);
        assert_eq!(displayed[0].device, "enp132s0");

        let primary = primary_active_nm_connection(&ifaces).expect("primary NM connection");
        assert_eq!(primary.connection, "Wired connection 1");
        assert_eq!(
            detect_matching_dns_preset(&primary.dns_servers),
            Some(DnsPreset::Quad9)
        );
        assert_eq!(
            detect_matching_dns_preset(&["192.168.6.1".to_string()]),
            None
        );
    }

    #[test]
    fn fallback_probe_reads_sys_net_and_resolv_conf_cleanly() {
        static SEQ: AtomicU64 = AtomicU64::new(1);
        let seq = SEQ.fetch_add(1, Ordering::Relaxed);
        let ts = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_millis());
        let root: PathBuf = env::temp_dir().join(format!(
            "niridesk-net-fallback-{}-{ts}-{seq}",
            std::process::id()
        ));
        let sys_net = root.join("sys/class/net");
        fs::create_dir_all(sys_net.join("lo")).unwrap();
        fs::create_dir_all(sys_net.join("eth0/device")).unwrap();
        fs::write(sys_net.join("eth0/operstate"), "up\n").unwrap();
        fs::write(sys_net.join("eth0/address"), "aa:bb:cc:dd:ee:ff\n").unwrap();

        let resolv = root.join("resolv.conf");
        fs::write(&resolv, "nameserver 8.8.8.8\nnameserver 8.8.4.4\n").unwrap();

        let out = probe_network_interfaces_fallback(&sys_net, &resolv);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].device, "eth0");
        assert_eq!(out[0].kind, "ethernet");
        assert_eq!(out[0].state, "up");
        assert_eq!(out[0].mac.as_deref(), Some("aa:bb:cc:dd:ee:ff"));
        assert_eq!(out[0].dns_servers, vec!["8.8.8.8", "8.8.4.4"]);

        let _ = fs::remove_dir_all(&root);
    }
}
