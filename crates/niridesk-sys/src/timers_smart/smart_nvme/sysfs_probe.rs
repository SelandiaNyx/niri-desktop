//! Passive block inventory and a separate explicit one-drive sensor read.
//! Never read hwmon, firmware, serial numbers or live PCIe links while
//! enumerating storage. The selected device is rechecked by selected.rs.
//!
//! - **Owns**: Bounded directory scans of `/sys/block/{nvme*,sd*,vd*}` and `/sys/class/nvme`,
//!   hwmon millidegree thermal parsing with integer-space range guards, transport classification,
//!   and PCIe link speed formatting.
//! - **Does NOT own**: `smartctl` / `lsblk` JSON parsing or subprocess invocation (`smartctl_lsblk.rs`),
//!   or Bidi/control sanitization primitives (`sanitize.rs`).
//! - **Safety & degradation boundaries**: All directory scans are capped (`MAX_BLOCK_ENTRIES`,
//!   `MAX_HWMON_DIRS`) and all attribute reads go through bounded non-blocking helpers that follow
//!   `/sys/class/*` symlinks while rejecting FIFOs and oversized entries.

use std::fs;
use std::path::{Path, PathBuf};

use super::sanitize::{
    MAX_FIRMWARE_CHARS, MAX_PCIE_LINK_CHARS, MAX_STATE_CHARS, MAX_TRANSPORT_CHARS,
    compose_vendor_model, is_physical_block_device_name, nvme_controller_from_block_name,
    read_sysfs_i64, read_sysfs_sanitized, read_sysfs_trimmed, read_sysfs_u64, sanitize_single_line,
};
use super::{BlockDeviceHealthInfo, DriveMediaKind, SmartHealthStatus};

/// Cap on `/sys/block` entries collected to bound memory/CPU on pathological directory trees.
pub(super) const MAX_BLOCK_ENTRIES: usize = 128;
/// Cap on `hwmon*` subdirectories inspected per device/controller.
const MAX_HWMON_DIRS: usize = 64;

/// Valid millidegree Celsius bounds enforced in integer space before `f32` conversion.
const MIN_TEMP_MILLIC: i64 = -40_000;
const MAX_TEMP_MILLIC: i64 = 150_000;
const MIN_CRIT_TEMP_MILLIC: i64 = 0;
const MAX_CRIT_TEMP_MILLIC: i64 = 200_000;

fn read_hwmon_temps_in(parent_dir: &Path) -> (Option<f32>, Option<f32>) {
    let Ok(entries) = fs::read_dir(parent_dir) else {
        return (None, None);
    };
    let mut hwmon_dirs: Vec<PathBuf> = entries
        .take(4096)
        .flatten()
        .filter_map(|e| {
            let name = e.file_name();
            let s = name.to_string_lossy();
            if s.starts_with("hwmon") && e.path().is_dir() {
                Some(e.path())
            } else {
                None
            }
        })
        .take(MAX_HWMON_DIRS)
        .collect();
    hwmon_dirs.sort();

    for hwmon_dir in hwmon_dirs {
        if let Some(mc) = read_sysfs_i64(&hwmon_dir.join("temp1_input"))
            && (MIN_TEMP_MILLIC..=MAX_TEMP_MILLIC).contains(&mc)
        {
            let temp_c = mc as f32 / 1000.0;
            if temp_c.is_finite() {
                let crit_c = read_sysfs_i64(&hwmon_dir.join("temp1_crit"))
                    .filter(|c| (MIN_CRIT_TEMP_MILLIC..=MAX_CRIT_TEMP_MILLIC).contains(c))
                    .map(|c| c as f32 / 1000.0)
                    .filter(|c| c.is_finite());
                return (Some(temp_c), crit_c);
            }
        }
    }
    (None, None)
}

fn detect_transport(name: &str, dev_sub: &Path, nvme_ctrl_dir: Option<&Path>) -> String {
    if name.starts_with("nvme") {
        read_sysfs_sanitized(&dev_sub.join("transport"), MAX_TRANSPORT_CHARS)
            .or_else(|| {
                nvme_ctrl_dir
                    .and_then(|d| read_sysfs_sanitized(&d.join("transport"), MAX_TRANSPORT_CHARS))
            })
            .unwrap_or_else(|| "nvme".to_string())
    } else if name.starts_with("mmcblk") {
        "mmc".into()
    } else if name.starts_with("xvd") {
        "xen".into()
    } else if name.starts_with("vd") {
        "virtio".to_string()
    } else {
        let resolved = fs::canonicalize(dev_sub)
            .map(|p| p.to_string_lossy().to_ascii_lowercase())
            .unwrap_or_default();
        if resolved.contains("/usb") {
            "usb".to_string()
        } else if resolved.contains("virtio") {
            "virtio".to_string()
        } else if resolved.contains("ata") {
            "sata".to_string()
        } else if resolved.contains("nvme") {
            "nvme".to_string()
        } else {
            String::new()
        }
    }
}

pub(super) fn names(sys_block_root: &Path) -> Vec<String> {
    let Ok(entries) = fs::read_dir(sys_block_root) else {
        return Vec::new();
    };
    let mut names: Vec<String> = entries
        .take(4096)
        .flatten()
        .filter_map(|e| e.file_name().to_str().map(ToOwned::to_owned))
        .filter(|n| is_physical_block_device_name(n))
        .take(MAX_BLOCK_ENTRIES)
        .collect();
    names.sort();
    names
}

/// Cached kernel attributes only. Helper callers cannot accidentally
/// perform a full hardware survey by passing a real sysfs root.
pub fn probe_block_devices_sysfs_in(
    blocks: &Path,
    controllers: &Path,
) -> Vec<BlockDeviceHealthInfo> {
    names(blocks)
        .into_iter()
        .filter_map(|name| cached(blocks, controllers, name))
        .collect()
}

pub(super) fn cached(
    blocks: &Path,
    controllers: &Path,
    name: String,
) -> Option<BlockDeviceHealthInfo> {
    let dir = blocks.join(&name);
    if dir.join("partition").try_exists().ok()?
        || read_sysfs_trimmed(&dir.join("hidden")).as_deref() == Some("1")
    {
        return None;
    }
    let size_bytes = read_sysfs_u64(&dir.join("size"))
        .unwrap_or(0)
        .saturating_mul(512);
    let rotation = read_sysfs_u64(&dir.join("queue/rotational"));
    let rotational = rotation == Some(1);
    let dev_sub = dir.join("device");
    let ctrl = nvme_controller_from_block_name(&name).map(|c| controllers.join(c));
    let vendor = read_sysfs_trimmed(&dev_sub.join("vendor"));
    let raw_model = read_sysfs_trimmed(&dev_sub.join("model")).or_else(|| {
        ctrl.as_ref()
            .and_then(|d| read_sysfs_trimmed(&d.join("model")))
    });
    let model = compose_vendor_model(vendor, raw_model, &name);
    let transport = detect_transport(&name, &dev_sub, ctrl.as_deref());
    let media_kind = if name.starts_with("nvme") {
        DriveMediaKind::NvmeSsd
    } else if rotational {
        DriveMediaKind::Hdd
    } else if rotation == Some(0) {
        DriveMediaKind::SataOrVirtualSsd
    } else {
        DriveMediaKind::Unknown
    };
    Some(BlockDeviceHealthInfo {
        dev_path: format!("/dev/{name}"),
        name,
        model,
        serial: None,
        firmware_rev: None,
        transport,
        media_kind,
        rotational,
        size_bytes,
        temp_c: None,
        temp_crit_c: None,
        nvme_wear_percent_used: None,
        nvme_available_spare_percent: None,
        power_on_hours: None,
        media_errors: None,
        pcie_link_speed: None,
        nvme_state: None,
        smart_status: SmartHealthStatus::NotChecked,
        smart_detail: None,
    })
}

/// Invoked only for an explicitly selected row. Do not read a serial
/// number or WWID. Those values neither pin a kernel object nor describe
/// drive health and should not appear on screenshots or in diagnostics.
pub(in crate::timers_smart) fn details(
    row: &mut BlockDeviceHealthInfo,
    blocks: &Path,
    controllers: &Path,
) {
    let dev_sub = blocks.join(&row.name).join("device");
    let nvme_ctrl_dir = nvme_controller_from_block_name(&row.name).map(|c| controllers.join(c));
    let firmware_rev = read_sysfs_sanitized(&dev_sub.join("firmware_rev"), MAX_FIRMWARE_CHARS)
        .or_else(|| {
            nvme_ctrl_dir
                .as_ref()
                .and_then(|d| read_sysfs_sanitized(&d.join("firmware_rev"), MAX_FIRMWARE_CHARS))
        })
        .or_else(|| read_sysfs_sanitized(&dev_sub.join("rev"), MAX_FIRMWARE_CHARS));

    let (mut temp_c, mut temp_crit_c) = read_hwmon_temps_in(&dev_sub);
    if temp_c.is_none()
        && let Some(ref ctrl_dir) = nvme_ctrl_dir
    {
        (temp_c, temp_crit_c) = read_hwmon_temps_in(ctrl_dir);
    }

    let nvme_state = nvme_ctrl_dir
        .as_ref()
        .and_then(|d| read_sysfs_sanitized(&d.join("state"), MAX_STATE_CHARS))
        .or_else(|| read_sysfs_sanitized(&dev_sub.join("state"), MAX_STATE_CHARS));

    let pcie_link_speed = nvme_ctrl_dir.as_ref().and_then(|ctrl_dir| {
        let pci_dir = ctrl_dir.join("device");
        if !crate::fs_safe::runtime_power::may_sample(&pci_dir) {
            return None;
        }
        let speed = read_sysfs_sanitized(&pci_dir.join("current_link_speed"), MAX_PCIE_LINK_CHARS)?;
        let width = read_sysfs_sanitized(&pci_dir.join("current_link_width"), 16);
        let combined = match width {
            Some(w) if !w.is_empty() => format!("{speed} x{w}"),
            _ => speed,
        };
        sanitize_single_line(&combined, MAX_PCIE_LINK_CHARS)
    });

    row.firmware_rev = firmware_rev;
    row.temp_c = temp_c;
    row.temp_crit_c = temp_crit_c;
    row.nvme_state = nvme_state;
    row.pcie_link_speed = pcie_link_speed;
}
