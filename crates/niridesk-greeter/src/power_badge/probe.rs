//! Bounded non-blocking sysfs battery discovery (`probe`) for `niridesk-greeter`.
//!
//! Owns:
//! - Safe bounded reads of sysfs attribute files (`O_NONBLOCK`, `meta.is_file()`, hard byte cap).
//! - Dynamic enumeration of `/sys/class/power_supply/*` with entry/battery count caps and strict
//!   filtering for system batteries (`type == "Battery"`, `scope != "Device"`, `present` not absent).
//! - Atomic `(energy_now, energy_full)` / `(charge_now, charge_full)` pair parsing so µWh and µAh
//!   attributes are never cross-paired.
//!
//! Does NOT own:
//! - Multi-battery aggregation math (`aggregate.rs`).
//! - Display formatting (`mod.rs`) or rendering (`renderer.rs`).
//!
//! Safety & degradation invariants:
//! - Never passes `O_NOFOLLOW` on `entry.path()` directories because real Linux
//!   `/sys/class/power_supply/BAT*` directories are symlinks to `/sys/devices/...`.
//! - Only validates `meta.is_file()` on each opened attribute fd to reject FIFOs/devices/dirs
//!   without blocking the greeter login path.

use std::fs::{self, OpenOptions};
use std::io::Read;
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;

use super::aggregate::aggregate_samples;
use super::{BatteryMetric, BatteryStatus, ChargeState, RawBatterySample};

/// Default Linux sysfs root for power supply devices.
const DEFAULT_POWER_SUPPLY_ROOT: &str = "/sys/class/power_supply";

/// Maximum bytes accepted from a single sysfs attribute file (real values are short ASCII lines).
pub(crate) const MAX_SYSFS_ATTR_BYTES: usize = 256;

/// Upper bound on directory entries scanned under `power_supply_root`.
pub(crate) const MAX_POWER_SUPPLY_ENTRIES: usize = 64;

/// Upper bound on readable system batteries collected per probe pass.
pub(crate) const MAX_BATTERIES: usize = 16;

fn read_trimmed(path: &Path) -> Option<String> {
    // Open with `O_NONBLOCK` so a hostile FIFO never stalls login. Only check `meta.is_file()` on
    // the opened attribute fd; parent `BAT*` directory entries in sysfs are symlinks by design.
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK)
        .open(path)
        .ok()?;
    let meta = file.metadata().ok()?;
    if !meta.is_file() {
        return None;
    }

    let mut buf = Vec::with_capacity(MAX_SYSFS_ATTR_BYTES.min(64));
    file.take(MAX_SYSFS_ATTR_BYTES as u64 + 1)
        .read_to_end(&mut buf)
        .ok()?;
    if buf.len() > MAX_SYSFS_ATTR_BYTES {
        return None;
    }

    let text = String::from_utf8(buf).ok()?;
    Some(text.trim().to_string())
}

fn parse_u64_file(path: &Path) -> Option<u64> {
    read_trimmed(path)?.parse::<u64>().ok()
}

fn parse_capacity_file(path: &Path) -> Option<u8> {
    let raw = read_trimmed(path)?;
    // Parse as signed integer first so negative corrupt kernel readings clamp to 0 rather than
    // silently rejecting an otherwise readable battery directory or panicking.
    let val = raw.parse::<i64>().ok()?;
    Some(val.clamp(0, 100) as u8)
}

/// Parse `(now_name, full_name)` strictly as an atomic unit pair; both must exist and `full > 0`.
fn parse_metric_pair(dir: &Path, now_name: &str, full_name: &str) -> Option<(u64, u64)> {
    let now = parse_u64_file(&dir.join(now_name))?;
    let full = parse_u64_file(&dir.join(full_name))?;
    (full > 0).then_some((now, full))
}

fn parse_battery_metric(dir: &Path) -> Option<BatteryMetric> {
    // Prefer atomic `energy_*` (µWh) pair, then atomic `charge_*` (µAh) pair, then `capacity`.
    // Never cross-pair `energy_now` (µWh) with `charge_full` (µAh) or vice versa.
    if let Some((now, full)) = parse_metric_pair(dir, "energy_now", "energy_full") {
        return Some(BatteryMetric::EnergyUwh { now, full });
    }
    if let Some((now, full)) = parse_metric_pair(dir, "charge_now", "charge_full") {
        return Some(BatteryMetric::ChargeUah { now, full });
    }
    parse_capacity_file(&dir.join("capacity")).map(BatteryMetric::CapacityOnly)
}

/// Return `true` when a sysfs `present` attribute explicitly marks a battery bay absent
/// (`"0"`, `"00"`, `"+0"`, `"false"` case-insensitively, or any `u64` value equal to `0`).
fn is_present_absent(raw: &str) -> bool {
    raw.eq_ignore_ascii_case("false") || raw.parse::<u64>().is_ok_and(|v| v == 0)
}

/// Probe system laptop batteries from the live Linux `/sys/class/power_supply` hierarchy.
/// Returns `None` cleanly on desktops or when no readable system battery exists.
pub fn probe_battery_status() -> Option<BatteryStatus> {
    probe_battery_status_in(Path::new(DEFAULT_POWER_SUPPLY_ROOT))
}

/// Probe and aggregate all system laptop batteries under `power_supply_root`.
///
/// Filtering invariants:
/// - Keeps only entries with `type == "Battery"` (case-insensitive).
/// - Skips entries with `scope == "Device"` so wireless mice/keyboards/headsets on desktops
///   never masquerade as a laptop battery.
/// - Skips entries whose `present` attribute marks the bay absent (`"0"`, `"00"`, `"false"`,
///   or any `u64 == 0`, covering empty hot-swap / modular battery bays).
/// - Skips entries lacking both a valid `capacity` and a complete atomic `(energy_now,
///   energy_full)` or `(charge_now, charge_full)` pair (`full > 0`).
pub fn probe_battery_status_in(power_supply_root: &Path) -> Option<BatteryStatus> {
    let entries = fs::read_dir(power_supply_root).ok()?;
    let mut samples: Vec<RawBatterySample> = Vec::new();

    for entry in entries.take(MAX_POWER_SUPPLY_ENTRIES) {
        if samples.len() >= MAX_BATTERIES {
            break;
        }
        let Ok(entry) = entry else {
            continue;
        };
        let dir = entry.path();
        // Follow sysfs symlinks on the directory entry (real `BAT*` entries are symlinks).
        if !dir.is_dir() {
            continue;
        }
        let Some(kind) = read_trimmed(&dir.join("type")) else {
            continue;
        };
        if !kind.eq_ignore_ascii_case("Battery") {
            continue;
        }
        if let Some(scope) = read_trimmed(&dir.join("scope"))
            && scope.eq_ignore_ascii_case("Device")
        {
            continue;
        }
        if let Some(present) = read_trimmed(&dir.join("present"))
            && is_present_absent(&present)
        {
            continue;
        }

        let Some(metric) = parse_battery_metric(&dir) else {
            continue;
        };

        let state = read_trimmed(&dir.join("status"))
            .map(|s| ChargeState::from_sysfs(&s))
            .unwrap_or(ChargeState::Unknown);

        samples.push(RawBatterySample { metric, state });
    }

    aggregate_samples(&samples)
}
