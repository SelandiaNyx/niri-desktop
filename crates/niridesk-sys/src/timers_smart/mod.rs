//! Systemd timers & scheduled tasks engine, read-only physical block device SMART & NVMe
//! health inspector, and read-only `/etc/fstab` mount table inspector.
//!
//! - **Owns**: Thin module facade exposing `timers_parse`, `timers_ctrl`, `smart_nvme`, and
//!   `fstab` submodules while keeping 100% public API compatibility.
//!   1. `SystemdTimerInfo` / `TimerScope` (`--user` and system `*.timer` discovery via bounded
//!      `systemctl list-timers --all --output=json` with text-table fallback, active/enabled
//!      state merging, strict unit identifier validation, critical system timer protection,
//!      and user/Polkit `toggle_timer_enabled` + `trigger_timer_now`).
//!   2. `BlockDeviceHealthInfo` / `BlockHealthReport`: read-only sysfs enumeration of physical
//!      disks (`/sys/block/{nvme*,sd*,vd*}`, `/sys/class/nvme` thermals & PCIe link), bounded
//!      `lsblk -J` fallback metadata enrichment, and optional unprivileged `smartctl -j -H -A`
//!      probing (strictly NEVER invokes `sudo` or `pkexec` during read-only probes).
//!   3. `FstabEntry`: strictly read-only parser for `/etc/fstab` cross-referenced against
//!      `/proc/mounts` and `/proc/swaps`.
//! - **Does NOT own**: `.service` lifecycle control (`systemd_ctrl.rs`), `/proc/mounts` `statvfs`
//!   capacity or UDisks2 removable mounting (`system_ops/storage_and_packages.rs`), or writing
//!   `/etc/fstab` (explicitly prohibited by `AGENTS.md` boot safety boundaries).
//! - **Fault-isolation & safety boundaries**: All external commands enforce bounded timeouts (`3s`-`5s`)
//!   with `LC_ALL=C` and `Stdio::null()`; unit identifiers must match `^[A-Za-z0-9@._:-]+$` ending
//!   in `.timer` or `.service`; protected core timers reject `disable`; missing `smartctl`,
//!   permission-denied SMART reads, or absent `/etc/fstab` degrade cleanly without panicking.

use std::env;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

mod fstab;
mod smart_nvme;
mod timers_ctrl;
mod timers_parse;

#[cfg(test)]
mod tests;

pub use fstab::{FstabEntry, parse_fstab_with_live_mounts, probe_fstab_mounts, probe_fstab_mounts_from};
pub use smart_nvme::{
    BlockDeviceHealthInfo, BlockHealthReport, DriveMediaKind, LsblkDiskMeta, SmartCtlParsed,
    SmartHealthStatus, is_physical_block_device_name, parse_lsblk_disks_json, parse_smartctl_json,
    probe_block_devices_health, probe_block_devices_sysfs_in,
};
pub use timers_ctrl::{
    build_toggle_timer_invocation, build_trigger_timer_now_invocation, list_systemd_timers,
    toggle_timer_enabled, trigger_timer_now,
};
pub use timers_parse::{
    SystemdTimerInfo, TimerScope, format_duration_usec, format_unix_usec_utc,
    is_protected_critical_system_timer, is_valid_timer_or_service_unit, is_valid_timer_unit,
    parse_timers_json, parse_timers_text,
};

#[cfg(test)]
use fstab::parse_fstab_with_live_mounts_and_disk_dir;

pub(super) const SUBPROCESS_PROBE_TIMEOUT: Duration = Duration::from_secs(4);
pub(super) const POLKIT_CONTROL_TIMEOUT: Duration = Duration::from_secs(60);
pub(super) const USER_CONTROL_TIMEOUT: Duration = Duration::from_secs(15);

/// Minimum Unix epoch timestamp in microseconds (`2000-01-01T00:00:00Z`) used to distinguish
/// wall-clock timestamps from relative microsecond durations in `systemctl list-timers --output=json`.
pub(super) const EPOCH_2000_USEC: u64 = 946_684_800_000_000;
pub(super) const ONE_YEAR_USEC: u64 = 365 * 86_400 * 1_000_000;

/// Core system maintenance and Arch security/keyring timers protected against accidental disable.
/// Note: `fstrim.timer` is intentionally omitted here because Domain 7's dedicated Maintenance
/// Guards card already exposes a Polkit toggle for `fstrim.timer`.
pub const PROTECTED_CRITICAL_SYSTEM_TIMERS: &[&str] = &[
    "systemd-tmpfiles-clean.timer",
    "shadow.timer",
    "archlinux-keyring-wkd-sync.timer",
];

pub(super) fn command_in_path(bin: &str) -> bool {
    let Some(path_var) = env::var_os("PATH") else {
        return false;
    };
    env::split_paths(&path_var).any(|dir| {
        let p = dir.join(bin);
        fs::metadata(&p).is_ok_and(|m| m.is_file() && (m.permissions().mode() & 0o111) != 0)
    })
}

pub(super) fn current_unix_usec() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_micros() as u64)
}

pub(super) fn read_trimmed(path: &Path) -> Option<String> {
    let raw = fs::read_to_string(path).ok()?;
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    }
}

pub(super) fn read_u64_sysfs(path: &Path) -> Option<u64> {
    read_trimmed(path)?.parse::<u64>().ok()
}

pub(super) fn read_i64_sysfs(path: &Path) -> Option<i64> {
    read_trimmed(path)?.parse::<i64>().ok()
}
