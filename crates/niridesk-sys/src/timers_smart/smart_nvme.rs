//! Strictly read-only physical block device SMART & NVMe health inspector.
//!
//! - **Owns**: Sysfs physical disk enumeration (`/sys/block/{nvme*,sd*,vd*}`, `/sys/class/nvme`
//!   thermals and PCIe link speed), `lsblk -d -J -b` metadata parser, and unprivileged
//!   `smartctl -j -H -A` parsing and concurrent read-only probing.
//! - **Does NOT own**: Privileged SMART reads (never invokes `sudo`/`pkexec`), filesystem mounts
//!   (`fstab.rs`), or systemd timer control (`timers_parse.rs`, `timers_ctrl.rs`).
//! - **Safety & degradation boundaries**: Missing `smartctl`, permission-denied SMART access, and
//!   virtual disks degrade cleanly to `ToolUnavailable`, `PermissionRequired`, or `Unsupported`.

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Stdio;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::process::Command;

use super::{SUBPROCESS_PROBE_TIMEOUT, command_in_path, read_i64_sysfs, read_trimmed, read_u64_sysfs};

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
}

/// Return `true` if a `/sys/block/<name>` entry is a physical disk (`nvme*`, `sd*`, `vd*`)
/// and not a virtual loop, zram, optical, or device-mapper block node.
pub fn is_physical_block_device_name(name: &str) -> bool {
    if name.is_empty() || name.contains('/') || name.contains("..") {
        return false;
    }
    if let Some(rest) = name.strip_prefix("nvme") {
        // Match `nvme<ctrl>n<ns>` (e.g. `nvme0n1`) while excluding multipath char/sub-nodes (`nvme0c0n1`)
        // and partition suffixes (`nvme0n1p1`).
        let Some((ctrl, ns)) = rest.split_once('n') else {
            return false;
        };
        return !ctrl.is_empty()
            && ctrl.chars().all(|c| c.is_ascii_digit())
            && !ns.is_empty()
            && ns.chars().all(|c| c.is_ascii_digit());
    }
    if let Some(rest) = name.strip_prefix("sd") {
        return !rest.is_empty() && rest.chars().all(|c| c.is_ascii_lowercase());
    }
    if let Some(rest) = name.strip_prefix("vd") {
        return !rest.is_empty() && rest.chars().all(|c| c.is_ascii_lowercase());
    }
    false
}

fn nvme_controller_from_block_name(name: &str) -> Option<String> {
    let rest = name.strip_prefix("nvme")?;
    let (ctrl, _) = rest.split_once('n')?;
    if !ctrl.is_empty() && ctrl.chars().all(|c| c.is_ascii_digit()) {
        Some(format!("nvme{ctrl}"))
    } else {
        None
    }
}

fn read_hwmon_temps_in(parent_dir: &Path) -> (Option<f32>, Option<f32>) {
    let Ok(entries) = fs::read_dir(parent_dir) else {
        return (None, None);
    };
    let mut hwmon_dirs: Vec<PathBuf> = entries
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
        .collect();
    hwmon_dirs.sort();

    for hwmon_dir in hwmon_dirs {
        if let Some(mc) = read_i64_sysfs(&hwmon_dir.join("temp1_input")) {
            let temp_c = mc as f32 / 1000.0;
            if (-40.0..=150.0).contains(&temp_c) {
                let crit_c = read_i64_sysfs(&hwmon_dir.join("temp1_crit"))
                    .map(|c| c as f32 / 1000.0)
                    .filter(|&c| (0.0..=200.0).contains(&c));
                return (Some(temp_c), crit_c);
            }
        }
    }
    (None, None)
}

fn compose_vendor_model(vendor: Option<String>, model: Option<String>, fallback_name: &str) -> String {
    match (vendor, model) {
        (Some(v), Some(m)) => {
            if v.eq_ignore_ascii_case("ATA")
                || m.to_ascii_lowercase().starts_with(&v.to_ascii_lowercase())
            {
                m
            } else {
                format!("{v} {m}")
            }
        }
        (None, Some(m)) => m,
        (Some(v), None) => v,
        (None, None) => fallback_name.to_string(),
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
        .flatten()
        .filter_map(|e| e.file_name().to_str().map(ToOwned::to_owned))
        .filter(|n| is_physical_block_device_name(n))
        .collect();
    names.sort();

    let mut out = Vec::with_capacity(names.len());
    for name in names {
        let block_dir = sys_block_root.join(&name);
        if block_dir.join("partition").exists() {
            continue;
        }
        if read_trimmed(&block_dir.join("hidden")).as_deref() == Some("1") {
            continue;
        }

        let sectors = read_u64_sysfs(&block_dir.join("size")).unwrap_or(0);
        let size_bytes = sectors.saturating_mul(512);
        let rotational = read_u64_sysfs(&block_dir.join("queue/rotational")).unwrap_or(0) != 0;

        let dev_sub = block_dir.join("device");
        let nvme_ctrl_dir = nvme_controller_from_block_name(&name).map(|c| sys_nvme_root.join(c));

        let vendor = read_trimmed(&dev_sub.join("vendor"));
        let raw_model = read_trimmed(&dev_sub.join("model")).or_else(|| {
            nvme_ctrl_dir
                .as_ref()
                .and_then(|d| read_trimmed(&d.join("model")))
        });
        let model = compose_vendor_model(vendor, raw_model, &name);

        let serial = read_trimmed(&dev_sub.join("serial"))
            .or_else(|| {
                nvme_ctrl_dir
                    .as_ref()
                    .and_then(|d| read_trimmed(&d.join("serial")))
            })
            .or_else(|| read_trimmed(&dev_sub.join("wwid")));

        let firmware_rev = read_trimmed(&dev_sub.join("firmware_rev"))
            .or_else(|| {
                nvme_ctrl_dir
                    .as_ref()
                    .and_then(|d| read_trimmed(&d.join("firmware_rev")))
            })
            .or_else(|| read_trimmed(&dev_sub.join("rev")));

        let transport = if name.starts_with("nvme") {
            read_trimmed(&dev_sub.join("transport"))
                .or_else(|| {
                    nvme_ctrl_dir
                        .as_ref()
                        .and_then(|d| read_trimmed(&d.join("transport")))
                })
                .unwrap_or_else(|| "nvme".to_string())
        } else if name.starts_with("vd") {
            "virtio".to_string()
        } else if name.starts_with("mmcblk") {
            "mmc".to_string()
        } else {
            let resolved = fs::canonicalize(&dev_sub)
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
        };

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
            .and_then(|d| read_trimmed(&d.join("state")))
            .or_else(|| read_trimmed(&dev_sub.join("state")));

        let pcie_link_speed = nvme_ctrl_dir.as_ref().and_then(|ctrl_dir| {
            let pci_dir = ctrl_dir.join("device");
            let speed = read_trimmed(&pci_dir.join("current_link_speed"))?;
            let width = read_trimmed(&pci_dir.join("current_link_width"));
            Some(match width {
                Some(w) if !w.is_empty() => format!("{speed} x{w}"),
                _ => speed,
            })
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

/// Fallback disk metadata parsed from `lsblk -d -J -b -o NAME,PATH,MODEL,SERIAL,SIZE,ROTA,TRAN,TYPE`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LsblkDiskMeta {
    pub name: String,
    pub model: Option<String>,
    pub serial: Option<String>,
    pub size_bytes: Option<u64>,
    pub rotational: Option<bool>,
    pub transport: Option<String>,
}

/// Parse `lsblk -d -J -b` output for fallback enrichment of physical disk metadata.
pub fn parse_lsblk_disks_json(raw: &str) -> HashMap<String, LsblkDiskMeta> {
    let Ok(root) = serde_json::from_str::<Value>(raw) else {
        return HashMap::new();
    };
    let Some(devs) = root.get("blockdevices").and_then(Value::as_array) else {
        return HashMap::new();
    };

    let mut map = HashMap::new();
    for item in devs {
        let Some(name) = item
            .get("name")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|n| is_physical_block_device_name(n))
        else {
            continue;
        };
        let dev_type = item.get("type").and_then(Value::as_str).unwrap_or("disk");
        if dev_type != "disk" {
            continue;
        }
        let model = item
            .get("model")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned);
        let serial = item
            .get("serial")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned);
        let size_bytes = item.get("size").and_then(|v| {
            v.as_u64()
                .or_else(|| v.as_str().and_then(|s| s.parse::<u64>().ok()))
        });
        let rotational = item.get("rota").and_then(Value::as_bool);
        let transport = item
            .get("tran")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned);

        map.insert(
            name.to_string(),
            LsblkDiskMeta {
                name: name.to_string(),
                model,
                serial,
                size_bytes,
                rotational,
                transport,
            },
        );
    }
    map
}

/// Parsed SMART attributes and status from `smartctl -j -H -A`.
#[derive(Debug, Clone, PartialEq)]
pub struct SmartCtlParsed {
    pub status: SmartHealthStatus,
    pub temp_c: Option<f32>,
    pub nvme_wear_percent_used: Option<u8>,
    pub nvme_available_spare_percent: Option<u8>,
    pub power_on_hours: Option<u64>,
    pub media_errors: Option<u64>,
    pub detail: Option<String>,
}

/// Parse `smartctl -j -H -A <dev>` JSON output, gracefully handling unprivileged permission errors
/// (`"Permission denied"` / `"exit_status": 2`) and unsupported virtual disks without failing.
pub fn parse_smartctl_json(raw: &str) -> SmartCtlParsed {
    let Ok(root) = serde_json::from_str::<Value>(raw) else {
        return SmartCtlParsed {
            status: SmartHealthStatus::Unsupported,
            temp_c: None,
            nvme_wear_percent_used: None,
            nvme_available_spare_percent: None,
            power_on_hours: None,
            media_errors: None,
            detail: None,
        };
    };

    let messages: Vec<String> = root
        .pointer("/smartctl/messages")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|m| m.get("string").and_then(Value::as_str))
                .map(ToOwned::to_owned)
                .collect()
        })
        .unwrap_or_default();

    let combined_msg = messages.join("; ");
    let lower_msg = combined_msg.to_ascii_lowercase();
    if lower_msg.contains("permission denied")
        || lower_msg.contains("operation not permitted")
        || lower_msg.contains("eacces")
    {
        return SmartCtlParsed {
            status: SmartHealthStatus::PermissionRequired,
            temp_c: None,
            nvme_wear_percent_used: None,
            nvme_available_spare_percent: None,
            power_on_hours: None,
            media_errors: None,
            detail: Some(combined_msg),
        };
    }

    let passed = root.pointer("/smart_status/passed").and_then(Value::as_bool);
    let temp_c = root
        .pointer("/temperature/current")
        .and_then(Value::as_f64)
        .map(|t| t as f32);

    let nvme_log = root.get("nvme_smart_health_information_log");
    let nvme_wear_percent_used = nvme_log
        .and_then(|l| l.get("percentage_used"))
        .and_then(Value::as_u64)
        .and_then(|v| u8::try_from(v).ok());
    let nvme_available_spare_percent = nvme_log
        .and_then(|l| l.get("available_spare"))
        .and_then(Value::as_u64)
        .and_then(|v| u8::try_from(v).ok());
    let nvme_poh = nvme_log
        .and_then(|l| l.get("power_on_hours"))
        .and_then(Value::as_u64);
    let media_errors = nvme_log
        .and_then(|l| l.get("media_errors"))
        .and_then(Value::as_u64);
    let critical_warning = nvme_log
        .and_then(|l| l.get("critical_warning"))
        .and_then(Value::as_u64)
        .unwrap_or(0);

    let mut ata_poh = None;
    let mut ata_pending_or_realloc = 0_u64;
    if let Some(table) = root
        .pointer("/ata_smart_attributes/table")
        .and_then(Value::as_array)
    {
        for attr in table {
            let id = attr.get("id").and_then(Value::as_u64).unwrap_or(0);
            let raw_val = attr.pointer("/raw/value").and_then(Value::as_u64).unwrap_or(0);
            match id {
                9 => ata_poh = Some(raw_val),
                5 | 197 | 198 => ata_pending_or_realloc = ata_pending_or_realloc.saturating_add(raw_val),
                _ => {}
            }
        }
    }

    let power_on_hours = nvme_poh
        .or(ata_poh)
        .or_else(|| root.pointer("/power_on_time/hours").and_then(Value::as_u64));

    let status = match passed {
        Some(false) => SmartHealthStatus::Failed,
        Some(true) => {
            if critical_warning > 0
                || media_errors.unwrap_or(0) > 0
                || ata_pending_or_realloc > 0
                || nvme_wear_percent_used.is_some_and(|w| w >= 90)
            {
                SmartHealthStatus::Warning
            } else {
                SmartHealthStatus::Healthy
            }
        }
        None => SmartHealthStatus::Unsupported,
    };

    SmartCtlParsed {
        status,
        temp_c,
        nvme_wear_percent_used,
        nvme_available_spare_percent,
        power_on_hours,
        media_errors,
        detail: if combined_msg.is_empty() {
            None
        } else {
            Some(combined_msg)
        },
    }
}

async fn probe_single_smartctl_readonly(dev_path: &str) -> SmartCtlParsed {
    // Strictly read-only unprivileged invocation: never auto-invoke `sudo` or `pkexec`.
    let out_res = tokio::time::timeout(
        SUBPROCESS_PROBE_TIMEOUT,
        Command::new("smartctl")
            .args(["-j", "-H", "-A", dev_path])
            .env("LC_ALL", "C")
            .stdin(Stdio::null())
            .kill_on_drop(true)
            .output(),
    )
    .await;

    let Ok(Ok(out)) = out_res else {
        return SmartCtlParsed {
            status: SmartHealthStatus::Unsupported,
            temp_c: None,
            nvme_wear_percent_used: None,
            nvme_available_spare_percent: None,
            power_on_hours: None,
            media_errors: None,
            detail: None,
        };
    };

    let stdout = String::from_utf8_lossy(&out.stdout);
    if stdout.trim().starts_with('{') {
        return parse_smartctl_json(&stdout);
    }

    let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
    let lower = stderr.to_ascii_lowercase();
    let status = if lower.contains("permission denied") || lower.contains("operation not permitted") {
        SmartHealthStatus::PermissionRequired
    } else {
        SmartHealthStatus::Unsupported
    };
    SmartCtlParsed {
        status,
        temp_c: None,
        nvme_wear_percent_used: None,
        nvme_available_spare_percent: None,
        power_on_hours: None,
        media_errors: None,
        detail: if stderr.is_empty() { None } else { Some(stderr) },
    }
}

/// Probe all physical block devices (`/sys/block/{nvme*,sd*,vd*,mmcblk*}`) with pure-sysfs
/// metadata discovery and unprivileged `smartctl -j -H -A` checks (zero `lsblk` spawns; NEVER runs
/// `sudo`/`pkexec`).
pub async fn probe_block_devices_health() -> BlockHealthReport {
    let smartctl_installed = command_in_path("smartctl");

    let mut devices = tokio::task::spawn_blocking(|| {
        probe_block_devices_sysfs_in(Path::new("/sys/block"), Path::new("/sys/class/nvme"))
    })
    .await
    .unwrap_or_default();

    if smartctl_installed && !devices.is_empty() {
        let mut handles = Vec::with_capacity(devices.len());
        for dev in &devices {
            let path = dev.dev_path.clone();
            handles.push(tokio::spawn(async move {
                probe_single_smartctl_readonly(&path).await
            }));
        }
        for (idx, handle) in handles.into_iter().enumerate() {
            if let Ok(parsed) = handle.await
                && let Some(dev) = devices.get_mut(idx)
            {
                dev.smart_status = parsed.status;
                if dev.temp_c.is_none() {
                    dev.temp_c = parsed.temp_c;
                }
                dev.nvme_wear_percent_used = parsed.nvme_wear_percent_used;
                dev.nvme_available_spare_percent = parsed.nvme_available_spare_percent;
                dev.power_on_hours = parsed.power_on_hours;
                dev.media_errors = parsed.media_errors;
                dev.smart_detail = parsed.detail;
            }
        }
    }

    BlockHealthReport {
        smartctl_installed,
        devices,
    }
}
