//! Firewall backend detection, bounded read-only probes, and Polkit rule builders/appliers.
//!
//! - **What this file owns**: `probe_firewall_rules` (concurrent `firewalld` queries,
//!   `env_clear()` bounded probe runner, `fs_safe` bounded unprivileged UFW rule reads),
//!   validated `pkexec` argument builders, and async Polkit mutation helpers.
//! - **Explicitly does NOT touch**: Listening sockets (`listening`) or rule parsers
//!   (`rules_parse`).
//! - **Safety & fault-isolation boundaries**:
//!   - Read-only `probe_firewall_rules` NEVER spawns `pkexec`.
//!   - Every probe subprocess runs with `env_clear()`, sanitized `PATH`/`LC_ALL=C`/`NO_COLOR=1`,
//!     timeout, `kill_on_drop(true)`, and `256 KiB` pipe capture cap (`Rule 5.1`).
//!   - Rejects port `0`, invalid protocols, invalid service names, and rule number `0` before
//!     invoking Polkit; passes `firewalld` arguments via `$1` to prevent shell interpolation.

use std::path::Path;

use crate::app_store_and_netsec::{
    POLKIT_SHORT_TIMEOUT, SHORT_PROBE_TIMEOUT, command_in_path, run_pkexec_strict,
};
use crate::cmd_env::{SessionEnvScope, sanitized_tokio_command};
use crate::fs_safe::read_string_bounded_strict;
use crate::polkit::run_command_output_bounded_async;
use crate::system_ops::{SystemOpsError, parse_ufw_conf_enabled, systemctl_is_active};

use super::rules_parse::{
    FirewallBackendKind, FirewallPortRule, FirewallRulesSnapshot, MAX_FIREWALL_RULES,
    is_valid_firewalld_service_name, parse_firewalld_list_ports, parse_ufw_status_numbered,
    parse_ufw_user_rules,
};

const UFW_CONF_PATH: &str = "/etc/ufw/ufw.conf";
const UFW_USER_RULES_V4_PATH: &str = "/etc/ufw/user.rules";
const UFW_USER_RULES_V6_PATH: &str = "/etc/ufw/user6.rules";
const MAX_FIREWALL_PROBE_OUTPUT_BYTES: usize = 256 * 1024;
pub(super) const MAX_UFW_RULES_BYTES: usize = 512 * 1024;

async fn run_firewall_probe_cmd(bin: &str, args: &[&str], label: &str) -> Option<String> {
    let mut cmd = sanitized_tokio_command(bin, SessionEnvScope::Minimal).ok()?;
    cmd.args(args);
    let out = run_command_output_bounded_async(
        cmd,
        SHORT_PROBE_TIMEOUT,
        MAX_FIREWALL_PROBE_OUTPUT_BYTES,
        label,
    )
    .await
    .ok()?;
    if !out.status.success() {
        return None;
    }
    Some(String::from_utf8_lossy(&out.stdout).into_owned())
}

pub(super) fn read_ufw_rules_files_bounded(
    conf_path: &Path,
    v4_path: &Path,
    v6_path: &Path,
    ufw_svc: bool,
) -> FirewallRulesSnapshot {
    let conf_enabled = parse_ufw_conf_enabled(conf_path);
    let active = ufw_svc && conf_enabled.unwrap_or(true);
    let v4_raw = read_string_bounded_strict(v4_path, MAX_UFW_RULES_BYTES, false).unwrap_or_default();
    let v6_raw = read_string_bounded_strict(v6_path, MAX_UFW_RULES_BYTES, false).unwrap_or_default();
    parse_ufw_user_rules(&v4_raw, &v6_raw, active)
}

fn detect_firewall_backend_sync(firewalld_active: bool) -> FirewallBackendKind {
    let has_ufw = command_in_path("ufw");
    let has_firewalld = command_in_path("firewalld")
        || command_in_path("firewall-cmd")
        || Path::new("/usr/lib/systemd/system/firewalld.service").is_file();

    if has_firewalld && firewalld_active {
        FirewallBackendKind::Firewalld
    } else if has_ufw {
        FirewallBackendKind::Ufw
    } else if has_firewalld && command_in_path("systemctl") {
        FirewallBackendKind::Firewalld
    } else {
        FirewallBackendKind::None
    }
}

/// Read-only probe of the host firewall backend (`UFW`, `firewalld`, or `None`), active state,
/// and configured port rules without ever triggering a Polkit elevation prompt.
pub async fn probe_firewall_rules() -> FirewallRulesSnapshot {
    let (ufw_svc, firewalld_svc) = tokio::join!(
        systemctl_is_active("ufw.service", false),
        systemctl_is_active("firewalld.service", false),
    );
    let backend = detect_firewall_backend_sync(firewalld_svc);

    match backend {
        FirewallBackendKind::None => FirewallRulesSnapshot {
            backend: FirewallBackendKind::None,
            active: false,
            rules: Vec::new(),
        },
        // Read active firewalld ports & services concurrently; fall back to offline query when stopped.
        FirewallBackendKind::Firewalld => {
            let mut rules = Vec::new();
            if firewalld_svc && command_in_path("firewall-cmd") {
                let (ports_out, svcs_out) = tokio::join!(
                    run_firewall_probe_cmd(
                        "firewall-cmd",
                        &["--list-ports"],
                        "firewall-cmd --list-ports",
                    ),
                    run_firewall_probe_cmd(
                        "firewall-cmd",
                        &["--list-services"],
                        "firewall-cmd --list-services",
                    ),
                );
                if let Some(stdout) = ports_out {
                    rules.extend(parse_firewalld_list_ports(&stdout));
                }
                if let Some(stdout) = svcs_out {
                    for svc in stdout.split_whitespace() {
                        if rules.len() >= MAX_FIREWALL_RULES {
                            break;
                        }
                        if !is_valid_firewalld_service_name(svc) {
                            continue;
                        }
                        rules.push(FirewallPortRule {
                            rule_num: None,
                            target: format!("service:{svc}"),
                            action: "ALLOW".into(),
                            from: "default-zone".into(),
                        });
                    }
                }
            } else if !firewalld_svc
                && command_in_path("firewall-offline-cmd")
                && let Some(stdout) = run_firewall_probe_cmd(
                    "firewall-offline-cmd",
                    &["--list-ports"],
                    "firewall-offline-cmd --list-ports",
                )
                .await
            {
                rules.extend(parse_firewalld_list_ports(&stdout));
            }
            FirewallRulesSnapshot {
                backend: FirewallBackendKind::Firewalld,
                active: firewalld_svc,
                rules,
            }
        }
        FirewallBackendKind::Ufw => {
            // SAFETY: `geteuid()` is thread-safe and infallible.
            let is_root = unsafe { libc::geteuid() } == 0;
            if is_root
                && command_in_path("ufw")
                && let Some(stdout) = run_firewall_probe_cmd(
                    "ufw",
                    &["status", "numbered"],
                    "ufw status numbered",
                )
                .await
            {
                return parse_ufw_status_numbered(&stdout);
            }

            // Unprivileged path: bounded reads of world-readable `/etc/ufw/ufw.conf` + `user{,6}.rules`.
            tokio::task::spawn_blocking(move || {
                read_ufw_rules_files_bounded(
                    Path::new(UFW_CONF_PATH),
                    Path::new(UFW_USER_RULES_V4_PATH),
                    Path::new(UFW_USER_RULES_V6_PATH),
                    ufw_svc,
                )
            })
            .await
            .unwrap_or(FirewallRulesSnapshot {
                backend: FirewallBackendKind::Ufw,
                active: ufw_svc,
                rules: Vec::new(),
            })
        }
    }
}

/// Validate firewall port/protocol and build exact `pkexec` arguments for the target backend.
pub fn build_apply_firewall_port_rule_args(
    backend: FirewallBackendKind,
    port: u16,
    proto: &str,
    allow: bool,
) -> Result<Vec<String>, SystemOpsError> {
    if port == 0 {
        return Err(SystemOpsError::Validation(
            "firewall port must be between 1 and 65535".into(),
        ));
    }
    if !matches!(proto, "tcp" | "udp") {
        return Err(SystemOpsError::Validation(format!(
            "invalid firewall protocol '{proto}' (expected 'tcp' or 'udp')"
        )));
    }

    let spec = format!("{port}/{proto}");
    match backend {
        FirewallBackendKind::Ufw => Ok(vec![
            "ufw".to_string(),
            if allow { "allow" } else { "deny" }.to_string(),
            spec,
        ]),
        FirewallBackendKind::Firewalld => {
            let flag = if allow {
                format!("--add-port={spec}")
            } else {
                format!("--remove-port={spec}")
            };
            Ok(vec![
                "/usr/bin/sh".to_string(),
                "-ec".to_string(),
                "if systemctl is-active --quiet firewalld.service; then firewall-cmd --permanent \"$1\" && firewall-cmd --reload; else firewall-offline-cmd \"$1\"; fi".to_string(),
                "niridesk-firewalld".to_string(),
                flag,
            ])
        }
        FirewallBackendKind::None => Err(SystemOpsError::CommandFailed(
            "neither ufw nor firewalld is installed on this system".into(),
        )),
    }
}

/// Build validated `pkexec` arguments for deleting a numbered UFW firewall rule.
pub fn build_delete_ufw_rule_args(rule_num: u32) -> Result<Vec<String>, SystemOpsError> {
    if rule_num == 0 {
        return Err(SystemOpsError::Validation(
            "UFW rule number must be >= 1".into(),
        ));
    }
    Ok(vec![
        "ufw".to_string(),
        "--force".to_string(),
        "delete".to_string(),
        rule_num.to_string(),
    ])
}

/// Build validated `pkexec` arguments for removing a permanent `firewalld` port, port range, or service rule.
/// Accepts `"<port>/<tcp|udp>"`, `"<start>-<end>/<tcp|udp>"`, or `"service:<name>"`.
pub fn build_delete_firewalld_port_rule_args(target: &str) -> Result<Vec<String>, SystemOpsError> {
    let clean = target.trim();
    if let Some(svc) = clean.strip_prefix("service:") {
        if !is_valid_firewalld_service_name(svc) {
            return Err(SystemOpsError::Validation(format!(
                "invalid firewalld service name '{svc}'"
            )));
        }
        return Ok(vec![
            "/usr/bin/sh".to_string(),
            "-ec".to_string(),
            "if systemctl is-active --quiet firewalld.service; then firewall-cmd --permanent --remove-service=\"$1\" && firewall-cmd --reload; else firewall-offline-cmd --remove-service=\"$1\"; fi".to_string(),
            "niridesk-firewalld-rm-svc".to_string(),
            svc.to_string(),
        ]);
    }
    let Some((port_s, proto)) = clean.split_once('/') else {
        return Err(SystemOpsError::Validation(format!(
            "invalid firewalld target '{clean}' (expected '<port>/<tcp|udp>', '<start>-<end>/<tcp|udp>', or 'service:<name>')"
        )));
    };
    let normalized_port = if let Some((lo_s, hi_s)) = port_s.split_once('-') {
        if hi_s.contains('-')
            || lo_s.is_empty()
            || hi_s.is_empty()
            || !lo_s.bytes().all(|b| b.is_ascii_digit())
            || !hi_s.bytes().all(|b| b.is_ascii_digit())
        {
            return Err(SystemOpsError::Validation(format!(
                "invalid firewalld port range '{port_s}'"
            )));
        }
        let lo: u16 = lo_s.parse().map_err(|_| {
            SystemOpsError::Validation(format!("invalid firewalld range start '{lo_s}'"))
        })?;
        let hi: u16 = hi_s.parse().map_err(|_| {
            SystemOpsError::Validation(format!("invalid firewalld range end '{hi_s}'"))
        })?;
        if lo == 0 || hi == 0 || hi < lo {
            return Err(SystemOpsError::Validation(format!(
                "invalid firewalld port range '{port_s}'"
            )));
        }
        format!("{lo}-{hi}")
    } else {
        if port_s.is_empty() || !port_s.bytes().all(|b| b.is_ascii_digit()) {
            return Err(SystemOpsError::Validation(format!(
                "invalid firewalld port '{port_s}'"
            )));
        }
        let port: u16 = port_s.parse().map_err(|_| {
            SystemOpsError::Validation(format!("invalid firewalld port '{port_s}'"))
        })?;
        if port == 0 {
            return Err(SystemOpsError::Validation(format!(
                "invalid firewalld port '{port_s}'"
            )));
        }
        port.to_string()
    };
    if !matches!(proto, "tcp" | "udp") {
        return Err(SystemOpsError::Validation(format!(
            "invalid firewalld rule '{clean}' (expected proto tcp|udp)"
        )));
    }
    let flag = format!("--remove-port={normalized_port}/{proto}");
    Ok(vec![
        "/usr/bin/sh".to_string(),
        "-ec".to_string(),
        "if systemctl is-active --quiet firewalld.service; then firewall-cmd --permanent \"$1\" && firewall-cmd --reload; else firewall-offline-cmd \"$1\"; fi".to_string(),
        "niridesk-firewalld-rm".to_string(),
        flag,
    ])
}

/// Remove a permanent `firewalld` port or service rule (`pkexec firewall-cmd --permanent ... && --reload`).
pub async fn delete_firewalld_port_rule_via_polkit(target: &str) -> Result<(), SystemOpsError> {
    let args = build_delete_firewalld_port_rule_args(target)?;
    if !command_in_path("firewall-cmd") && !command_in_path("firewall-offline-cmd") {
        return Err(SystemOpsError::CommandFailed(
            "firewall-cmd is not installed on this system".into(),
        ));
    }
    run_pkexec_strict(&args, POLKIT_SHORT_TIMEOUT, "firewalld remove rule").await?;
    Ok(())
}

/// Apply or deny a host firewall port rule (`port >= 1`, `proto` in `["tcp", "udp"]`) via Polkit,
/// supporting both `ufw` and `firewalld` dynamically.
pub async fn apply_firewall_port_rule_via_polkit(
    port: u16,
    proto: &str,
    allow: bool,
) -> Result<(), SystemOpsError> {
    let firewalld_svc = systemctl_is_active("firewalld.service", false).await;
    let backend = detect_firewall_backend_sync(firewalld_svc);
    let args = build_apply_firewall_port_rule_args(backend, port, proto, allow)?;
    run_pkexec_strict(&args, POLKIT_SHORT_TIMEOUT, "firewall port rule update").await?;
    Ok(())
}

/// Delete a numbered UFW firewall rule (`pkexec ufw --force delete <rule_num>`).
pub async fn delete_ufw_rule_via_polkit(rule_num: u32) -> Result<(), SystemOpsError> {
    let args = build_delete_ufw_rule_args(rule_num)?;
    if !command_in_path("ufw") {
        return Err(SystemOpsError::CommandFailed(
            "ufw is not installed on this system".into(),
        ));
    }
    run_pkexec_strict(&args, POLKIT_SHORT_TIMEOUT, "ufw delete rule").await?;
    Ok(())
}
