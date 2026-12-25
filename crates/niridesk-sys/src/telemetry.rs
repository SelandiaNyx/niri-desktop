//! In-process RSS/FD self-health sampler (`ProcessHealth`) and canonical D-Bus name registry.
//!
//! Samples `/proc/self/status` (`VmRSS`, `Threads`) and `/proc/self/fd` open file descriptor counts
//! with zero subprocess spawning, and validates D-Bus well-known names in `dbus_names`.
//! Does NOT own system-wide CPU/GPU/memory telemetry (`hardware.rs`) or arbitrary PID control (`process_ctrl.rs`).

use std::fs;
use std::io;
use std::path::Path;

use serde::{Deserialize, Serialize};
use zbus::names::WellKnownName;

/// Live process RSS & file-descriptor telemetry read directly from Linux `/proc/self`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProcessHealth {
    pub pid: u32,
    pub rss_kib: u64,
    pub threads: u32,
    pub open_fds: u32,
}

impl ProcessHealth {
    /// Sample current process RSS (`VmRSS`), thread count, and open FD count without spawning subprocesses.
    pub fn sample_self() -> io::Result<Self> {
        let status = crate::fs_safe::read_string_bounded_strict(
            Path::new("/proc/self/status"),
            64 * 1024,
            false,
        )?;
        let mut rss_kib = 0_u64;
        let mut threads = 1_u32;
        let mut saw_rss = false;
        let mut saw_threads = false;

        for line in status.lines() {
            if let Some(rest) = line.strip_prefix("VmRSS:") {
                rss_kib = rest
                    .split_whitespace()
                    .next()
                    .and_then(|v| v.parse::<u64>().ok())
                    .unwrap_or(0);
                saw_rss = true;
            } else if let Some(rest) = line.strip_prefix("Threads:") {
                threads = rest.trim().parse::<u32>().unwrap_or(1);
                saw_threads = true;
            }
            if saw_rss && saw_threads {
                break;
            }
        }

        let open_fds = fs::read_dir("/proc/self/fd")?.count() as u32;
        Ok(Self {
            pid: std::process::id(),
            rss_kib,
            threads,
            open_fds,
        })
    }
}

/// Canonical D-Bus well-known bus names orchestrated by `niridesk-shell` & `niridesk-studio`.
pub mod dbus_names {
    pub const NOTIFICATIONS: &str = "org.freedesktop.Notifications";
    pub const NETWORK_MANAGER: &str = "org.freedesktop.NetworkManager";
    pub const BLUEZ: &str = "org.bluez";
    pub const UPOWER: &str = "org.freedesktop.UPower";
    pub const POWER_PROFILES: &str = "org.freedesktop.UPower.PowerProfiles";
    pub const LOGIN1: &str = "org.freedesktop.login1";
    pub const POLICYKIT1: &str = "org.freedesktop.PolicyKit1";
}

/// Validate a D-Bus well-known bus name via `zbus` 6.6.
pub fn parse_well_known_bus_name(name: &str) -> Result<WellKnownName<'_>, zbus::Error> {
    WellKnownName::try_from(name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn samples_proc_self_and_validates_zbus_well_known_names() {
        let health = ProcessHealth::sample_self().expect("read /proc/self");
        assert!(health.rss_kib > 0);
        assert!(health.open_fds >= 3);
        assert!(health.threads >= 1);

        for name in [
            dbus_names::NOTIFICATIONS,
            dbus_names::NETWORK_MANAGER,
            dbus_names::BLUEZ,
            dbus_names::UPOWER,
            dbus_names::POWER_PROFILES,
            dbus_names::LOGIN1,
            dbus_names::POLICYKIT1,
        ] {
            assert!(parse_well_known_bus_name(name).is_ok());
        }
    }
}
