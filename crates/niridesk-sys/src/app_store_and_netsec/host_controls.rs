//! Host firewall detection and fixed, allowlisted container service actions.
//! Keep these Polkit and systemd operations independent of XDG autostart. Package
//! installation and cleanup are always handled by the separate transaction layer.

#[cfg(test)]
mod tests;

use crate::cmd_env::{SessionEnvScope, sanitized_std_command};
use std::path::Path;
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

/// Probe only binaries a privileged action could actually launch. An executable
/// in the desktop user's PATH alone must not qualify as a system firewall.
fn command_in_path(bin: &str) -> bool {
    crate::cmd_env::resolve_polkit_target(bin).is_some()
}

fn systemd_unit_active_sync(unit: &str) -> bool {
    if !command_in_path("systemctl") {
        return false;
    }
    let Ok(mut cmd) = sanitized_std_command("systemctl", SessionEnvScope::Minimal) else {
        return false;
    };
    cmd.args(["is-active", "--quiet", unit]);
    crate::polkit::run_command_output_bounded_sync(cmd, Duration::from_secs(2), 1024, "systemctl")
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

fn run_pkexec_command(args: &[&str]) -> Result<(), SystemOpsError> {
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
        crate::polkit::PkexecError::AuthOrExecFailed(msg) => SystemOpsError::PermissionDenied(msg),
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
                run_pkexec_command(&[
                    "/usr/bin/sh",
                    "-ec",
                    "ufw --force enable && systemctl enable --now ufw.service",
                ])?;
            } else {
                let argv = build_host_firewall_toggle_command(HostFirewallBackend::Ufw, enable);
                let arg_refs: Vec<&str> = argv[1..].iter().map(String::as_str).collect();
                run_pkexec_command(&arg_refs)?;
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
            run_pkexec_command(&arg_refs)?;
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
    run_pkexec_command(&["systemctl", verb, runtime_unit])
}

/// Probe whether `podman.socket` is currently active without privilege escalation.
pub async fn probe_podman_socket_active() -> bool {
    systemctl_is_active("podman.socket", false).await
}
