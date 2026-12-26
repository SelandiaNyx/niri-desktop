//! Dynamic host firewall (`ufw`/`firewalld`) Polkit control, allowlisted container daemon
//! control, and safe interactive Arch package maintenance command builders.
//!
//! - **What this file owns**: `ALLOWED_CONTAINER_RUNTIME_UNITS`, `HostFirewallBackend`,
//!   firewall detection & Polkit toggle, container runtime Polkit control, and `pacman -Rn` /
//!   `paccache -rk2` / `pacman -Sc` terminal command builders.
//! - **Explicitly does NOT own**: XDG `.desktop` autostart scanning/toggling (`desktop_entries.rs`).

use std::env;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use crate::cmd_env::{SessionEnvScope, sanitized_std_command};
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::system_ops::{SystemOpsError, systemctl_is_active};

/// Strictly allowlisted systemd units controllable from the Containers & Virtualization card.
pub const ALLOWED_CONTAINER_RUNTIME_UNITS: &[&str] = &[
    "docker.service",
    "podman.socket",
    "waydroid-container.service",
    "libvirtd.service",
];

/// Installed host firewall backend detected dynamically on the Arch system.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HostFirewallBackend {
    Ufw,
    Firewalld,
}

impl HostFirewallBackend {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Ufw => "ufw",
            Self::Firewalld => "firewalld",
        }
    }
}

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

fn systemd_unit_active_sync(unit: &str) -> bool {
    if !command_in_path("systemctl") {
        return false;
    }
    let Ok(mut cmd) = sanitized_std_command("systemctl", SessionEnvScope::Minimal) else {
        return false;
    };
    cmd.args(["is-active", "--quiet", unit]);
    crate::polkit::run_command_output_bounded_sync(
        cmd,
        Duration::from_secs(2),
        1024,
        "systemctl",
    )
    .is_ok_and(|out| out.status.success())
}

/// Detect which host firewall backend (`ufw` or `firewalld`) is installed on the Arch system.
pub fn detect_installed_host_firewall() -> Option<HostFirewallBackend> {
    let has_ufw = command_in_path("ufw");
    let has_firewalld = command_in_path("firewalld")
        || command_in_path("firewall-cmd")
        || Path::new("/usr/lib/systemd/system/firewalld.service").is_file();

    if has_firewalld && systemd_unit_active_sync("firewalld.service") {
        return Some(HostFirewallBackend::Firewalld);
    }
    if has_ufw && systemd_unit_active_sync("ufw.service") {
        return Some(HostFirewallBackend::Ufw);
    }
    if has_ufw {
        Some(HostFirewallBackend::Ufw)
    } else if has_firewalld && command_in_path("systemctl") {
        Some(HostFirewallBackend::Firewalld)
    } else {
        None
    }
}

/// Build the exact `pkexec` argv for toggling `backend` (`ufw` or `firewalld`).
pub fn build_host_firewall_toggle_command(
    backend: HostFirewallBackend,
    enable: bool,
) -> Vec<String> {
    match (backend, enable) {
        (HostFirewallBackend::Ufw, true) => vec![
            "pkexec".into(),
            "ufw".into(),
            "--force".into(),
            "enable".into(),
        ],
        (HostFirewallBackend::Ufw, false) => {
            vec!["pkexec".into(), "ufw".into(), "disable".into()]
        }
        (HostFirewallBackend::Firewalld, true) => vec![
            "pkexec".into(),
            "systemctl".into(),
            "enable".into(),
            "--now".into(),
            "firewalld.service".into(),
        ],
        (HostFirewallBackend::Firewalld, false) => vec![
            "pkexec".into(),
            "systemctl".into(),
            "disable".into(),
            "--now".into(),
            "firewalld.service".into(),
        ],
    }
}

fn run_pkexec_command(_program: &str, args: &[&str]) -> Result<(), SystemOpsError> {
    let owned: Vec<String> = args.iter().map(|s| (*s).to_string()).collect();
    crate::polkit::run_pkexec_strict_sync(
        &owned,
        Duration::from_secs(60),
        "privileged system operation",
    )
    .map(|_| ())
    .map_err(|err| match err {
        crate::polkit::PkexecError::NotFound => SystemOpsError::CommandFailed(
            "pkexec is not installed for privileged system operations".into(),
        ),
        crate::polkit::PkexecError::Dismissed => {
            SystemOpsError::PermissionDenied("Polkit authentication cancelled".into())
        }
        crate::polkit::PkexecError::AuthOrExecFailed(msg) => {
            SystemOpsError::PermissionDenied(msg)
        }
        other => SystemOpsError::CommandFailed(other.to_string()),
    })
}

/// Enable or disable the host firewall via Polkit (`ufw` or `firewalld`), dynamically choosing
/// whichever firewall backend is installed on the target Arch system.
pub fn toggle_host_firewall_via_polkit(enable: bool) -> Result<String, SystemOpsError> {
    let backend = detect_installed_host_firewall().ok_or_else(|| {
        SystemOpsError::CommandFailed(
            "neither ufw nor firewalld is installed on this system".into(),
        )
    })?;

    match backend {
        HostFirewallBackend::Ufw => {
            if enable && !systemd_unit_active_sync("ufw.service") && command_in_path("systemctl") {
                // Ensure both UFW rules AND `ufw.service` become active/enabled in a single Polkit prompt.
                run_pkexec_command(
                    "pkexec",
                    &[
                        "/usr/bin/sh",
                        "-ec",
                        "ufw --force enable && systemctl enable --now ufw.service",
                    ],
                )?;
            } else {
                let argv = build_host_firewall_toggle_command(HostFirewallBackend::Ufw, enable);
                let arg_refs: Vec<&str> = argv[1..].iter().map(String::as_str).collect();
                run_pkexec_command(&argv[0], &arg_refs)?;
            }
            Ok(format!(
                "ufw {}",
                if enable { "enabled" } else { "disabled" }
            ))
        }
        HostFirewallBackend::Firewalld => {
            if !command_in_path("systemctl") {
                return Err(SystemOpsError::CommandFailed(
                    "systemctl is unavailable to control firewalld.service".into(),
                ));
            }
            let argv = build_host_firewall_toggle_command(HostFirewallBackend::Firewalld, enable);
            let arg_refs: Vec<&str> = argv[1..].iter().map(String::as_str).collect();
            run_pkexec_command(&argv[0], &arg_refs)?;
            Ok(format!(
                "firewalld {}",
                if enable { "enabled" } else { "disabled" }
            ))
        }
    }
}

/// Start or stop a strictly allowlisted container/virtualization systemd unit via Polkit (`pkexec`).
pub fn control_container_runtime_via_polkit(
    runtime_unit: &str,
    start: bool,
) -> Result<(), SystemOpsError> {
    if !ALLOWED_CONTAINER_RUNTIME_UNITS.contains(&runtime_unit) {
        return Err(SystemOpsError::Validation(format!(
            "container runtime unit '{runtime_unit}' is not in the allowlist"
        )));
    }
    if !command_in_path("systemctl") {
        return Err(SystemOpsError::CommandFailed(
            "systemctl is unavailable to control system services".into(),
        ));
    }
    let verb = if start { "start" } else { "stop" };
    run_pkexec_command("pkexec", &["systemctl", verb, runtime_unit])
}

/// Probe whether `podman.socket` is currently active without privilege escalation.
pub async fn probe_podman_socket_active() -> bool {
    systemctl_is_active("podman.socket", false).await
}

fn validate_arch_package_names(packages: &[String]) -> Result<Vec<String>, SystemOpsError> {
    let mut clean_pkgs = Vec::new();
    for pkg in packages {
        let p = pkg.trim();
        if p.is_empty()
            || p.starts_with('-')
            || !p
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '+' | '.'))
        {
            return Err(SystemOpsError::Validation(format!(
                "invalid Arch package identifier: {p}"
            )));
        }
        if !clean_pkgs.iter().any(|existing| existing == p) {
            clean_pkgs.push(p.to_string());
        }
    }
    if clean_pkgs.is_empty() {
        return Err(SystemOpsError::Validation(
            "at least one package must be specified".into(),
        ));
    }
    Ok(clean_pkgs)
}

fn resolve_terminal_exec_prefix() -> Vec<String> {
    crate::system_ops::resolve_installed_terminal_exec_argv()
        .unwrap_or_else(|_| vec!["alacritty".into(), "-e".into()])
}

/// Build an interactive terminal command (`<term> sudo pacman -Rn -- <orphans...>`) for removing
/// an explicit list of orphan packages (strictly uses `-Rn`, never `-Rns`).
pub fn build_terminal_orphan_cleanup_command(
    orphans: &[String],
) -> Result<Vec<String>, SystemOpsError> {
    let clean_pkgs = validate_arch_package_names(orphans)?;
    let mut argv = resolve_terminal_exec_prefix();
    argv.extend([
        "sudo".into(),
        "pacman".into(),
        "-Rn".into(),
        "--".into(),
    ]);
    argv.extend(clean_pkgs);
    Ok(argv)
}

pub(super) fn build_terminal_cache_clean_command_with(
    term_prefix: Vec<String>,
    has_paccache: bool,
) -> Result<Vec<String>, SystemOpsError> {
    if term_prefix.is_empty() {
        return Err(SystemOpsError::Validation(
            "terminal command prefix cannot be empty".into(),
        ));
    }
    let mut argv = term_prefix;
    if has_paccache {
        argv.extend(["sudo".into(), "paccache".into(), "-rk2".into()]);
    } else {
        argv.extend(["sudo".into(), "pacman".into(), "-Sc".into()]);
    }
    Ok(argv)
}

/// Build an interactive terminal command for safely pruning old pacman package cache entries
/// (`sudo paccache -rk2` when `paccache` is installed, otherwise `sudo pacman -Sc`).
pub fn build_terminal_cache_clean_command() -> Result<Vec<String>, SystemOpsError> {
    build_terminal_cache_clean_command_with(
        resolve_terminal_exec_prefix(),
        command_in_path("paccache"),
    )
}
