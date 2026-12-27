//! Read-only container/virtualization and remote-access/security probes.
//!
//! - **What this file owns**: `ContainerVirtReport`, `probe_containers_and_virt`,
//!   `RemoteSecurityReport`, `parse_ufw_conf_enabled`, and `probe_remote_and_security`.
//! - **Explicitly does NOT do**: Never starts/stops services, modifies `/etc/ufw/ufw.conf`, or
//!   unlocks keyrings.
//! - **Safety boundaries**: Uses read-only `systemctl is-active` probes, bounded non-`O_NOFOLLOW`
//!   sysfs reads on `/sys/class/net/tailscale0/operstate`, and delegates keyring inspection to
//!   `keyring_audit::probe_keyring_audit`. Missing daemons or configs degrade cleanly to `false`/`None`.

use std::env;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::system_ops::{command_in_path, keyring_audit};

use super::super::systemd_journal::systemctl_is_active;

/// Read-only status summary for container runtimes and virtualization stacks.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContainerVirtReport {
    pub docker_installed: bool,
    pub docker_active: bool,
    pub podman_installed: bool,
    pub waydroid_installed: bool,
    pub waydroid_active: bool,
    pub libvirt_installed: bool,
    pub libvirt_active: bool,
}

/// Probe installed status and systemd active state for Docker, Podman, Waydroid, and libvirt.
pub async fn probe_containers_and_virt() -> ContainerVirtReport {
    let docker_installed = command_in_path("docker");
    let podman_installed = command_in_path("podman");
    let waydroid_installed = command_in_path("waydroid");
    let libvirt_installed = command_in_path("virsh") || command_in_path("virt-manager");

    let (docker_active, waydroid_active, libvirt_active) = tokio::join!(
        systemctl_is_active("docker.service", false),
        systemctl_is_active("waydroid-container.service", false),
        systemctl_is_active("libvirtd.service", false),
    );

    ContainerVirtReport {
        docker_installed,
        docker_active,
        podman_installed,
        waydroid_installed,
        waydroid_active,
        libvirt_installed,
        libvirt_active,
    }
}

/// Read-only status summary for remote access (Tailscale, SSH), firewalls, and secret keyring.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoteSecurityReport {
    pub tailscale_installed: bool,
    pub tailscale_active: bool,
    pub sshd_active: bool,
    pub ssh_agent_socket_present: bool,
    pub ufw_service_active: bool,
    pub ufw_conf_enabled: Option<bool>,
    pub firewalld_active: bool,
    pub keyring_active: bool,
    #[serde(default)]
    pub keyring_audit: keyring_audit::KeyringAuditReport,
}

/// Parse `ENABLED=yes|no` from a `ufw.conf` file, ignoring comments and surrounding quotes.
/// Returns `None` when the file is unreadable or contains no recognized `ENABLED` setting.
pub fn parse_ufw_conf_enabled(conf_path: &Path) -> Option<bool> {
    let text = crate::fs_safe::read_string_bounded_strict(conf_path, 64 * 1024, false).ok()?;
    let mut found = None;
    for raw in text.lines() {
        let line = raw.split('#').next().unwrap_or("").trim();
        if let Some((k, v)) = line.split_once('=')
            && k.trim().eq_ignore_ascii_case("ENABLED")
        {
            let v_trimmed = v.trim();
            let clean = v_trimmed
                .strip_prefix('"')
                .and_then(|s| s.strip_suffix('"'))
                .or_else(|| {
                    v_trimmed
                        .strip_prefix('\'')
                        .and_then(|s| s.strip_suffix('\''))
                })
                .unwrap_or(v_trimmed);
            if clean.eq_ignore_ascii_case("yes") {
                found = Some(true);
            } else if clean.eq_ignore_ascii_case("no") {
                found = Some(false);
            }
        }
    }
    found
}

/// Probe Tailscale, SSH, UFW, firewalld, and keyring unlock state concurrently and read-only.
pub async fn probe_remote_and_security() -> RemoteSecurityReport {
    let tailscale_installed = command_in_path("tailscale");
    // Use 4096 (not 1024): Linux sysfs reports `st_size == PAGE_SIZE` (4096), which `read_string_bounded_strict` checks pre-read.
    let tailscale_iface_up = crate::fs_safe::read_string_bounded_strict(
        Path::new("/sys/class/net/tailscale0/operstate"),
        4 * 1024,
        false,
    )
    .is_ok_and(|s| s.trim() != "down");
    let (ts_svc, sshd_active, ufw_service_active, firewalld_active) = tokio::join!(
        systemctl_is_active("tailscaled.service", false),
        systemctl_is_active("sshd.service", false),
        systemctl_is_active("ufw.service", false),
        systemctl_is_active("firewalld.service", false),
    );

    let ssh_agent_socket_present = env::var_os("SSH_AUTH_SOCK")
        .is_some_and(|p| !p.is_empty() && Path::new(&p).exists());
    let ufw_conf_enabled = parse_ufw_conf_enabled(Path::new("/etc/ufw/ufw.conf"));

    let keyring_audit = keyring_audit::probe_keyring_audit().await;
    let keyring_active = keyring_audit.state == keyring_audit::KeyringUnlockState::Unlocked;

    RemoteSecurityReport {
        tailscale_installed,
        tailscale_active: tailscale_iface_up || ts_svc,
        sshd_active,
        ssh_agent_socket_present,
        ufw_service_active,
        ufw_conf_enabled,
        firewalld_active,
        keyring_active,
        keyring_audit,
    }
}
