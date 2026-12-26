//! Full-system `hwmon` thermal and active fan sensor matrix (`/sys/class/hwmon`).
//!
//! - **What this file owns**: `SensorCategory`, `HwmonSensorReading`, `classify_hwmon_chip`,
//!   `probe_all_hwmon_sensors_in`, `probe_all_hwmon_sensors`, and shared `read_i64_file`.
//! - **Explicitly does NOT touch**: USB peripherals, battery thresholds, `logind`, or ZRAM.
//! - **Safety boundary**: Skips runtime-suspended PCI devices (never waking a sleeping dGPU),
//!   out-of-range temperatures (`<= -40 °C` or `>= 150 °C`), and `0 RPM` unplugged fan headers.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::deep_kernel::{read_trimmed_file, read_u64_file, strip_bidi_and_control};
use crate::hardware::is_device_runtime_suspended;

const HWMON_SYSFS_ROOT: &str = "/sys/class/hwmon";

pub(super) fn read_i64_file(path: &Path) -> Option<i64> {
    read_trimmed_file(path)?.parse::<i64>().ok()
}

/// High-level hardware subsystem category for `hwmon` sensors.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SensorCategory {
    Cpu,
    Gpu,
    Storage,
    Motherboard,
    Other,
}

impl SensorCategory {
    const fn sort_rank(self) -> u8 {
        match self {
            Self::Cpu => 0,
            Self::Gpu => 1,
            Self::Storage => 2,
            Self::Motherboard => 3,
            Self::Other => 4,
        }
    }

    pub const fn slug(self) -> &'static str {
        match self {
            Self::Cpu => "cpu",
            Self::Gpu => "gpu",
            Self::Storage => "storage",
            Self::Motherboard => "motherboard",
            Self::Other => "other",
        }
    }

    pub const fn label(self, is_zh: bool) -> &'static str {
        if is_zh {
            match self {
                Self::Cpu => "处理器",
                Self::Gpu => "显卡",
                Self::Storage => "固态存储",
                Self::Motherboard => "主板与内存",
                Self::Other => "其他设备",
            }
        } else {
            match self {
                Self::Cpu => "CPU",
                Self::Gpu => "GPU",
                Self::Storage => "Storage",
                Self::Motherboard => "Motherboard & RAM",
                Self::Other => "Other",
            }
        }
    }
}

/// Individual temperature or fan speed sensor reading from `/sys/class/hwmon`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HwmonSensorReading {
    pub chip_name: String,
    pub label: String,
    pub temp_c: Option<f32>,
    pub fan_rpm: Option<u32>,
    pub category: SensorCategory,
}

/// Map a Linux `hwmon` `name` attribute to [`SensorCategory`].
pub fn classify_hwmon_chip(chip_name: &str) -> SensorCategory {
    let lower = chip_name.trim().to_ascii_lowercase();
    if matches!(
        lower.as_str(),
        "coretemp" | "k10temp" | "zenpower" | "cpu_thermal" | "x86_pkg_temp" | "fam15h_power"
    ) {
        SensorCategory::Cpu
    } else if matches!(
        lower.as_str(),
        "amdgpu" | "xe" | "i915" | "nouveau" | "nvidia" | "radeon"
    ) {
        SensorCategory::Gpu
    } else if matches!(lower.as_str(), "nvme" | "drivetemp") {
        SensorCategory::Storage
    } else if matches!(
        lower.as_str(),
        "acpitz" | "spd5118" | "jc42" | "dell_smm" | "thinkpad" | "asus-ec-sensors" | "asusec"
    ) || lower.starts_with("nct")
        || lower.starts_with("it8")
        || lower.starts_with("f718")
        || lower.starts_with("w83627")
        || lower.starts_with("lm7")
        || lower.starts_with("gigabyte")
        || lower.starts_with("msi")
    {
        SensorCategory::Motherboard
    } else {
        SensorCategory::Other
    }
}

fn parse_numbered_hwmon_input(file_name: &str, prefix: &str) -> Option<u32> {
    file_name
        .strip_prefix(prefix)
        .and_then(|rest| rest.strip_suffix("_input"))
        .and_then(|num| num.parse::<u32>().ok())
}

/// Probe all valid temperature and active fan sensors under `hwmon_root`.
///
/// Filters out runtime-suspended PCI devices, out-of-range temperature readings (`<= -40 °C`
/// or `>= 150 °C`), and `0 RPM` unplugged fan headers.
pub fn probe_all_hwmon_sensors_in(hwmon_root: &Path) -> Vec<HwmonSensorReading> {
    let Ok(entries) = fs::read_dir(hwmon_root) else {
        return Vec::new();
    };
    let mut dirs: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
    dirs.sort();

    let mut out = Vec::new();

    for dir in dirs {
        // Never wake a runtime-suspended discrete GPU or PCIe endpoint while sampling sensors.
        let dev_dir = dir.join("device");
        if dev_dir.exists() && is_device_runtime_suspended(&dev_dir) {
            continue;
        }
        let Some(raw_chip_name) = read_trimmed_file(&dir.join("name")) else {
            continue;
        };
        let category = classify_hwmon_chip(&raw_chip_name);
        let chip_name = strip_bidi_and_control(&raw_chip_name);
        if chip_name.is_empty() {
            continue;
        }
        let device_model = if category == SensorCategory::Storage {
            read_trimmed_file(&dev_dir.join("model"))
                .map(|m| strip_bidi_and_control(&m))
                .filter(|m| !m.is_empty())
        } else {
            None
        };

        let Ok(children) = fs::read_dir(&dir) else {
            continue;
        };
        let mut temp_indices = BTreeSet::new();
        let mut fan_indices = BTreeSet::new();

        for child in children.flatten() {
            let fname = child.file_name().to_string_lossy().into_owned();
            if let Some(idx) = parse_numbered_hwmon_input(&fname, "temp") {
                temp_indices.insert(idx);
            } else if let Some(idx) = parse_numbered_hwmon_input(&fname, "fan") {
                fan_indices.insert(idx);
            }
        }

        for idx in temp_indices {
            let Some(mc) = read_i64_file(&dir.join(format!("temp{idx}_input"))) else {
                continue;
            };
            let temp_c = mc as f32 / 1000.0;
            if !temp_c.is_finite() || temp_c <= -40.0 || temp_c >= 150.0 {
                continue;
            }
            let raw_label = read_trimmed_file(&dir.join(format!("temp{idx}_label")))
                .map(|s| strip_bidi_and_control(&s))
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| format!("temp{idx}"));
            let label = match device_model.as_deref() {
                Some(model) => format!("{model} ({raw_label})"),
                None => raw_label,
            };
            out.push(HwmonSensorReading {
                chip_name: chip_name.clone(),
                label,
                temp_c: Some(temp_c),
                fan_rpm: None,
                category,
            });
        }

        for idx in fan_indices {
            let Some(rpm_u64) = read_u64_file(&dir.join(format!("fan{idx}_input"))) else {
                continue;
            };
            let rpm = u32::try_from(rpm_u64).unwrap_or(u32::MAX);
            // Skip `0 RPM` unplugged or stationary fan headers to avoid false noise in telemetry.
            if rpm == 0 {
                continue;
            }
            let label = read_trimmed_file(&dir.join(format!("fan{idx}_label")))
                .map(|s| strip_bidi_and_control(&s))
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| format!("Fan {idx}"));
            out.push(HwmonSensorReading {
                chip_name: chip_name.clone(),
                label,
                temp_c: None,
                fan_rpm: Some(rpm),
                category,
            });
        }
    }

    out.sort_by(|a, b| {
        a.category
            .sort_rank()
            .cmp(&b.category.sort_rank())
            .then_with(|| a.chip_name.cmp(&b.chip_name))
            .then_with(|| a.label.cmp(&b.label))
    });
    out
}

/// Probe all live `hwmon` thermal and active fan sensors under `/sys/class/hwmon`.
pub fn probe_all_hwmon_sensors() -> Vec<HwmonSensorReading> {
    probe_all_hwmon_sensors_in(Path::new(HWMON_SYSFS_ROOT))
}
