//! Dual-stack DNS preset matching, NetworkManager DNS updates, and allowlisted remote services.
//!
//! # Responsibilities
//! - Matches active DNS resolver lists canonically against built-in [`DnsPreset`] IPv4 AND IPv6
//!   addresses so ISP IPv6 DNS leaks never cause false preset matches.
//! - Validates NetworkManager connection names and builds dual-stack `nmcli` modify arguments.
//! - Controls strictly allowlisted remote services (`sshd.service`, `tailscaled.service`) via
//!   Polkit and restarts user `xdg-desktop-portal.service`.
//!
//! # Non-Responsibilities
//! - Does NOT probe interfaces or parse `/etc/resolv.conf` (`probe_and_parse.rs`).

use std::env;
use std::fs;
use std::net::{IpAddr, Ipv6Addr};
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::time::Duration;

use crate::cmd_env::{SessionEnvScope, sanitized_tokio_command};
use crate::system_ops::SystemOpsError;

use super::{ALLOWED_REMOTE_SERVICE_UNITS, DnsPreset, RemoteServiceKind};

fn command_in_path(bin: &str) -> bool {
    if bin.is_empty() || bin == "." || bin == ".." || bin.contains('/') || bin.contains('\0') {
        return false;
    }
    let Some(path_var) = env::var_os("PATH") else {
        return false;
    };
    env::split_paths(&path_var).any(|dir| {
        if dir.as_os_str().is_empty() || !dir.is_absolute() {
            return false;
        }
        let candidate = dir.join(bin);
        fs::metadata(&candidate)
            .is_ok_and(|m| m.is_file() && (m.permissions().mode() & 0o111) != 0)
    })
}

pub(super) fn validate_nm_connection_name(connection_name: &str) -> Result<&str, SystemOpsError> {
    let trimmed = connection_name.trim();
    if connection_name.is_empty()
        || trimmed.is_empty()
        || connection_name.len() > 256
        || connection_name.starts_with('-')
        || trimmed.starts_with('-')
        || connection_name.contains('\0')
        // Reject control chars AND canonical 17 Bidi/invisible format chars (matches D-Bus path).
        || connection_name
            .chars()
            .any(|c| c.is_control() || crate::text_sanitize::is_bidi_or_invisible_format(c))
    {
        return Err(SystemOpsError::Validation(format!(
            "invalid NetworkManager connection name: {connection_name:?}"
        )));
    }
    Ok(connection_name)
}

fn parse_canonical_ip(raw: &str) -> Option<IpAddr> {
    let trimmed = raw.trim();
    if let Some((addr, zone)) = trimmed.split_once('%') {
        if zone.is_empty()
            || !zone
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
        {
            return None;
        }
        return addr.parse::<Ipv6Addr>().ok().map(IpAddr::V6);
    }
    trimmed.parse::<IpAddr>().ok()
}

/// Match an active DNS server list against a built-in [`DnsPreset`] (`None` when custom, router
/// DHCP, unparseable, or leaking an ISP IPv6 resolver alongside a preset's IPv4 addresses).
pub fn detect_matching_dns_preset(dns_servers: &[String]) -> Option<DnsPreset> {
    let mut v4: Vec<IpAddr> = Vec::new();
    let mut v6: Vec<IpAddr> = Vec::new();
    for raw in dns_servers {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            continue;
        }
        let ip = parse_canonical_ip(trimmed)?;
        match ip {
            IpAddr::V4(_) => v4.push(ip),
            IpAddr::V6(_) => v6.push(ip),
        }
    }
    if v4.is_empty() && v6.is_empty() {
        return None;
    }

    for preset in [
        DnsPreset::Cloudflare,
        DnsPreset::Quad9,
        DnsPreset::Google,
        DnsPreset::AliDns,
    ] {
        let exp_v4: Vec<IpAddr> = preset
            .ipv4_servers()
            .iter()
            .filter_map(|s| s.parse().ok())
            .collect();
        let exp_v6: Vec<IpAddr> = preset
            .ipv6_servers()
            .iter()
            .filter_map(|s| s.parse().ok())
            .collect();
        let v4_ok = if v4.is_empty() {
            true
        } else {
            !exp_v4.is_empty() && v4[0] == exp_v4[0] && v4.iter().all(|ip| exp_v4.contains(ip))
        };
        let v6_ok = if v6.is_empty() {
            true
        } else if v4.is_empty() {
            !exp_v6.is_empty() && v6[0] == exp_v6[0] && v6.iter().all(|ip| exp_v6.contains(ip))
        } else {
            v6.iter().all(|ip| exp_v6.contains(ip))
        };
        if v4_ok && v6_ok {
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

/// Apply a [`DnsPreset`] to an active NetworkManager connection directly via `zbus`
/// `Settings.Connection.Update` + `Device.Reapply` (zero `nmcli` spawns).
pub async fn apply_nm_connection_dns(
    connection_name: &str,
    preset: DnsPreset,
) -> Result<(), SystemOpsError> {
    let valid_conn = validate_nm_connection_name(connection_name)?;
    crate::dbus_services::apply_nm_connection_dns_dbus(valid_conn, preset).await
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
            crate::polkit::PkexecError::Dismissed => SystemOpsError::PermissionDenied(
                "Polkit authentication cancelled or dismissed".into(),
            ),
            crate::polkit::PkexecError::AuthOrExecFailed(detail) => {
                SystemOpsError::PermissionDenied(detail)
            }
            other => SystemOpsError::CommandFailed(other.to_string()),
        })
}

/// Restart the current user's `xdg-desktop-portal.service` (`systemctl --user restart ...`,
/// 10-second timeout) to recover Wayland screen sharing / remote desktop portals safely.
pub async fn restart_xdg_portal_user() -> Result<(), SystemOpsError> {
    let mut cmd = sanitized_tokio_command("systemctl", SessionEnvScope::UserBus).map_err(|_| {
        SystemOpsError::CommandFailed(
            "systemctl is unavailable to restart xdg-desktop-portal.service".into(),
        )
    })?;
    cmd.args(["--user", "restart", "xdg-desktop-portal.service"]);

    let out = crate::polkit::run_command_output_bounded_async(
        cmd,
        Duration::from_secs(10),
        1024 * 1024,
        "systemctl",
    )
    .await
    .map_err(|err| match err {
        crate::polkit::PkexecError::TimedOut { .. } => SystemOpsError::CommandFailed(
            "timed out restarting user xdg-desktop-portal.service".into(),
        ),
        crate::polkit::PkexecError::Io(io_err) => SystemOpsError::Io(io_err),
        other => SystemOpsError::CommandFailed(other.to_string()),
    })?;

    if !out.status.success() {
        return Err(SystemOpsError::CommandFailed(
            format_command_failure_detail(&out, "systemctl --user restart"),
        ));
    }

    Ok(())
}
