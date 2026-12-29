//! The Linux HID battery getter can issue a feature request when queried
//! through power_supply/{capacity,status} (drivers/hid/hid-input.c).
//! Discovery pins directory identities without reading any attributes.
//! Only an explicitly selected device may be queried on a blocking worker.

use super::types::{
    PERIPHERAL_POWER_SUPPLY_PREFIXES, SYSFS_POWER_SUPPLY_ROOT, WirelessBatteryDevice,
    WirelessBatterySource, WirelessChargingState, compose_vendor_model_name, extract_embedded_mac,
    extract_vid_pid_from_uevent, infer_device_kind_from_text,
};
use crate::fs_safe::read_string_bounded_strict;
use std::fs::{self, File, OpenOptions};
use std::io;
use std::os::fd::AsRawFd;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::Arc;

const SYSFS_MAGIC: u64 = 0x6265_6572;
const MAX_DEVICES: usize = 64;

use super::WirelessBatteryLevel;

/// A coarse kernel reading is not a measured percentage.
pub fn parse_sysfs_capacity_level(level: &str) -> Option<WirelessBatteryLevel> {
    use WirelessBatteryLevel::*;
    match level.trim().to_ascii_lowercase().as_str() {
        "full" => Some(Full),
        "high" => Some(High),
        "normal" => Some(Normal),
        "low" => Some(Low),
        "critical" => Some(Critical),
        _ => None,
    }
}

pub fn parse_sysfs_charging_status(status: &str) -> WirelessChargingState {
    match status.trim().to_ascii_lowercase().as_str() {
        "charging" => WirelessChargingState::Charging,
        "discharging" => WirelessChargingState::Discharging,
        "full" => WirelessChargingState::Full,
        "not charging" | "not_charging" | "notcharging" => WirelessChargingState::NotCharging,
        _ => WirelessChargingState::Unknown,
    }
}

/// The descriptor pins one kobject only for the lifetime of the selector.
/// A hotplug replacement at an identical path cannot receive the request.
#[derive(Debug, Clone)]
pub struct KernelBatteryTarget {
    name: String,
    class_path: PathBuf,
    directory: Arc<File>,
}

fn candidate(name: &str) -> bool {
    name.len() <= 96
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_:-.+".contains(&b))
        && !name.contains("..")
        && PERIPHERAL_POWER_SUPPLY_PREFIXES
            .iter()
            .any(|prefix| name.to_ascii_lowercase().starts_with(prefix))
}

pub fn list_kernel_battery_targets() -> io::Result<Vec<KernelBatteryTarget>> {
    discover(
        Path::new(SYSFS_POWER_SUPPLY_ROOT),
        Some(Path::new("/sys/devices")),
    )
}

fn discover(root: &Path, devices: Option<&Path>) -> io::Result<Vec<KernelBatteryTarget>> {
    if !root.try_exists()? {
        return Ok(vec![]);
    }
    let mut targets = Vec::new();
    for (index, entry) in fs::read_dir(root)?.enumerate() {
        if index >= 1024 {
            return Err(io::Error::other("Power supply enumeration limit exceeded"));
        }
        let entry = entry?;
        let Ok(name) = entry.file_name().into_string() else {
            continue;
        };
        if !candidate(&name) {
            continue;
        }
        let class_path = entry.path();
        let Ok(canonical) = class_path.canonicalize() else {
            continue;
        };
        if canonical.file_name() != Some(name.as_ref())
            || devices.is_some_and(|root| {
                !canonical.starts_with(root)
                    || canonical.parent().and_then(Path::file_name) != Some("power_supply".as_ref())
            })
        {
            continue;
        }
        let Ok(file) = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_PATH | libc::O_DIRECTORY | libc::O_NOFOLLOW)
            .open(canonical)
        else {
            continue;
        };
        if devices.is_some()
            && (file.metadata()?.uid() != 0
                || rustix::fs::fstatfs(&file)?.f_type as u64 != SYSFS_MAGIC)
        {
            continue;
        }
        if targets.len() >= MAX_DEVICES {
            return Err(io::Error::other("Too many peripheral power supplies"));
        }
        let target = KernelBatteryTarget {
            name,
            class_path,
            directory: Arc::new(file),
        };
        if target.is_current() {
            targets.push(target);
        }
    }
    targets.sort_unstable_by(|a, b| a.name.cmp(&b.name));
    Ok(targets)
}

impl KernelBatteryTarget {
    pub fn label(&self) -> &str {
        &self.name
    }

    fn is_current(&self) -> bool {
        let (Ok(current), Ok(pinned)) = (self.class_path.metadata(), self.directory.metadata())
        else {
            return false;
        };
        (current.dev(), current.ino()) == (pinned.dev(), pinned.ino())
    }

    /// May briefly wake this single peripheral. Never called during
    /// startup, page navigation, passive refresh, or read-only preview.
    pub fn read_confirmed(&self) -> Option<WirelessBatteryDevice> {
        if !self.is_current() {
            return None;
        }
        let dir = PathBuf::from(format!("/proc/self/fd/{}", self.directory.as_raw_fd()));
        let attr = |name: &str| {
            read_string_bounded_strict(&dir.join(name), 8192, true)
                .ok()
                .map(|text| text.trim().to_owned())
        };
        if !attr("type")?.eq_ignore_ascii_case("Battery")
            || attr("scope").is_some_and(|s| !s.eq_ignore_ascii_case("Device"))
            || attr("present").as_deref() == Some("0")
        {
            return None;
        }
        let percent = attr("capacity")
            .and_then(|v| v.parse::<u8>().ok())
            .filter(|v| *v <= 100);
        let level = if percent.is_none() {
            attr("capacity_level").and_then(|v| parse_sysfs_capacity_level(&v))
        } else {
            None
        };
        if percent.is_none() && level.is_none() {
            return None;
        }
        let charging_state = attr("status")
            .as_deref()
            .map(parse_sysfs_charging_status)
            .unwrap_or(WirelessChargingState::Unknown);
        let manufacturer = attr("manufacturer").unwrap_or_default();
        let model = attr("model_name").unwrap_or_default();
        let name = compose_vendor_model_name(&manufacturer, &model, &self.name, &self.name);
        let kind = infer_device_kind_from_text(&format!("{} {name}", self.name));
        let device = WirelessBatteryDevice {
            id: format!("sysfs:{}", self.name),
            name,
            kind,
            percent,
            level,
            charging_state,
            source: WirelessBatterySource::SysfsPowerSupply,
            needs_udev_permission: false,
            dev_path: Some(self.class_path.to_string_lossy().into_owned()),
            vid_pid: attr("device/uevent")
                .as_deref()
                .and_then(extract_vid_pid_from_uevent),
            mac_address: extract_embedded_mac(&self.name),
        };
        self.is_current().then_some(device)
    }
}

#[cfg(test)]
pub(super) fn fixture_targets(root: &Path) -> Vec<KernelBatteryTarget> {
    discover(root, None).unwrap()
}
