//! Strictly read-only physical block device SMART & NVMe health inspector.
//!
//! - **Owns**: Thin module facade exposing `DriveMediaKind`, `SmartHealthStatus`,
//!   `BlockDeviceHealthInfo`, `BlockHealthReport`, `LsblkDiskMeta`, `SmartCtlParsed`,
//!   physical block device validators, sysfs enumeration (`sysfs_probe`), JSON parsers and
//!   bounded unprivileged `smartctl` probing (`smartctl_lsblk`), and text/path hardening
//!   helpers (`sanitize`).
//! - **Does NOT own**: Privileged SMART reads (never invokes `sudo`/`pkexec`), filesystem mounts
//!   (`fstab.rs`), or systemd timer control (`timers_parse.rs`, `timers_ctrl.rs`).
//! - **Safety & degradation boundaries**: Missing `smartctl`, permission-denied SMART access, and
//!   virtual disks degrade cleanly to `ToolUnavailable`, `PermissionRequired`, or `Unsupported`.
//!   All sysfs reads use `O_NONBLOCK` bounded reads without `O_NOFOLLOW` so `/sys/class/*`
//!   directory symlinks resolve properly while rejecting FIFOs, devices, and oversized inputs.

mod sanitize;
mod selected;
mod smartctl_lsblk;
mod sysfs_probe;
#[cfg(test)]
pub(super) use sysfs_probe::details as fixture_details;

#[cfg(test)]
mod tests;

use serde::{Deserialize, Serialize};

pub use sanitize::is_physical_block_device_name;
pub use selected::{DriveQuery, DriveQueryError, probe_block_devices_health};
pub use smartctl_lsblk::{
    LsblkDiskMeta, SmartCtlParsed, parse_lsblk_disks_json, parse_smartctl_json,
};
pub use sysfs_probe::probe_block_devices_sysfs_in;

/// Physical drive media classification.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DriveMediaKind {
    NvmeSsd,
    SataOrVirtualSsd,
    Hdd,
    Unknown,
}

/// Read-only SMART diagnostic status (never auto-invokes `sudo` or `pkexec`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SmartHealthStatus {
    NotChecked,
    Incomplete,
    Healthy,
    Warning,
    Failed,
    PermissionRequired,
    ToolUnavailable,
    Unsupported,
}

/// Health, thermal, wear, and identity telemetry for one physical block device.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BlockDeviceHealthInfo {
    pub name: String,
    pub dev_path: String,
    pub model: String,
    pub serial: Option<String>,
    pub firmware_rev: Option<String>,
    pub transport: String,
    pub media_kind: DriveMediaKind,
    pub rotational: bool,
    pub size_bytes: u64,
    pub temp_c: Option<f32>,
    pub temp_crit_c: Option<f32>,
    pub nvme_wear_percent_used: Option<u8>,
    pub nvme_available_spare_percent: Option<u8>,
    pub power_on_hours: Option<u64>,
    pub media_errors: Option<u64>,
    pub pcie_link_speed: Option<String>,
    pub nvme_state: Option<String>,
    pub smart_status: SmartHealthStatus,
    pub smart_detail: Option<String>,
}

/// Combined read-only health snapshot across all detected physical drives.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct BlockHealthReport {
    pub smartctl_installed: bool,
    pub devices: Vec<BlockDeviceHealthInfo>,
    // Selection authority exists only for a live, in-process snapshot.
    #[serde(skip)]
    targets: std::collections::BTreeMap<String, DriveQuery>,
}
