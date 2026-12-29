//! Pure sysfs physical block device enumeration and hwmon thermal probing.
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
    MAX_FIRMWARE_CHARS, MAX_PCIE_LINK_CHARS, MAX_SERIAL_CHARS, MAX_STATE_CHARS,
    MAX_TRANSPORT_CHARS, compose_vendor_model, is_physical_block_device_name,
    nvme_controller_from_block_name, read_sysfs_i64, read_sysfs_sanitized, read_sysfs_trimmed,
    read_sysfs_u64, sanitize_single_line,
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
            "sata".to_string()
        }
    }
}

/// Probe physical block devices purely from sysfs roots (`/sys/block` & `/sys/class/nvme`).
pub fn probe_block_devices_sysfs_in(
    sys_block_root: &Path,
    sys_nvme_root: &Path,
) -> Vec<BlockDeviceHealthInfo> {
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

    let mut out = Vec::with_capacity(names.len());
    for name in names {
        let block_dir = sys_block_root.join(&name);
        if block_dir.join("partition").exists() {
            continue;
        }
        if read_sysfs_trimmed(&block_dir.join("hidden")).as_deref() == Some("1") {
            continue;
        }

        let sectors = read_sysfs_u64(&block_dir.join("size")).unwrap_or(0);
        let size_bytes = sectors.saturating_mul(512);
        let rotational = read_sysfs_u64(&block_dir.join("queue/rotational")).unwrap_or(0) != 0;

        let dev_sub = block_dir.join("device");
        let nvme_ctrl_dir = nvme_controller_from_block_name(&name).map(|c| sys_nvme_root.join(c));

        let vendor = read_sysfs_trimmed(&dev_sub.join("vendor"));
        let raw_model = read_sysfs_trimmed(&dev_sub.join("model")).or_else(|| {
            nvme_ctrl_dir
                .as_ref()
                .and_then(|d| read_sysfs_trimmed(&d.join("model")))
        });
        let model = compose_vendor_model(vendor, raw_model, &name);

        let serial = read_sysfs_sanitized(&dev_sub.join("serial"), MAX_SERIAL_CHARS)
            .or_else(|| {
                nvme_ctrl_dir
                    .as_ref()
                    .and_then(|d| read_sysfs_sanitized(&d.join("serial"), MAX_SERIAL_CHARS))
            })
            .or_else(|| read_sysfs_sanitized(&dev_sub.join("wwid"), MAX_SERIAL_CHARS));

        let firmware_rev = read_sysfs_sanitized(&dev_sub.join("firmware_rev"), MAX_FIRMWARE_CHARS)
            .or_else(|| {
                nvme_ctrl_dir
                    .as_ref()
                    .and_then(|d| read_sysfs_sanitized(&d.join("firmware_rev"), MAX_FIRMWARE_CHARS))
            })
            .or_else(|| read_sysfs_sanitized(&dev_sub.join("rev"), MAX_FIRMWARE_CHARS));

        let transport = detect_transport(&name, &dev_sub, nvme_ctrl_dir.as_deref());

        let media_kind = if name.starts_with("nvme") {
            DriveMediaKind::NvmeSsd
        } else if rotational {
            DriveMediaKind::Hdd
        } else {
            DriveMediaKind::SataOrVirtualSsd
        };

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
            if !crate::fs_safe::runtime_power::may_sample(&pci_dir) {return None;}
            let speed = read_sysfs_sanitized(&pci_dir.join("current_link_speed"), MAX_PCIE_LINK_CHARS)?;
            let width = read_sysfs_sanitized(&pci_dir.join("current_link_width"), 16);
            let combined = match width {
                Some(w) if !w.is_empty() => format!("{speed} x{w}"),
                _ => speed,
            };
            sanitize_single_line(&combined, MAX_PCIE_LINK_CHARS)
        });

        out.push(BlockDeviceHealthInfo {
            dev_path: format!("/dev/{name}"),
            name,
            model,
            serial,
            firmware_rev,
            transport,
            media_kind,
            rotational,
            size_bytes,
            temp_c,
            temp_crit_c,
            nvme_wear_percent_used: None,
            nvme_available_spare_percent: None,
            power_on_hours: None,
            media_errors: None,
            pcie_link_speed,
            nvme_state,
            smart_status: SmartHealthStatus::ToolUnavailable,
            smart_detail: None,
        });
    }

    out
}
