//! Full-system `hwmon` thermal and active fan sensor matrix (`/sys/class/hwmon`).
//!
//! - **What this file owns**: `SensorCategory`, `HwmonSensorReading`, `classify_hwmon_chip`,
//!   `probe_all_hwmon_sensors_in`, `probe_all_hwmon_sensors`, and shared `read_i64_file`.
//! - **Explicitly does NOT touch**: USB peripherals, battery thresholds, `logind`, or ZRAM.
//! - Studio reads known non-storage chips only. Custom chips need a separate request.
//! - **Safety boundary**: Skips runtime-suspended PCI devices (never waking a sleeping dGPU),
//!   out-of-range temperatures (`<= -40 °C` or `>= 150 °C`), and `0 RPM` unplugged fan headers.

use std::collections::BTreeSet;
use std::fs;
use std::os::unix::{fs::MetadataExt, io::AsRawFd};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::deep_kernel::{read_trimmed_file, read_u64_file, strip_bidi_and_control};
use crate::hardware::gpu_power::hwmon_allowed;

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
    scan(hwmon_root, false).readings
}

/// A Studio refresh never reads storage inputs or unclassified devices.
/// Keep unknown names available for a separate, one-time request.
#[derive(Default)]
pub struct StudioSensors {
    pub readings: Vec<HwmonSensorReading>,
    pub deferred: Vec<SensorQuery>,
}

#[derive(Clone)]
pub struct SensorQuery {
    path: PathBuf,
    id: (u64, u64),
    chip: String,
}

impl SensorQuery {
    pub fn title(&self) -> String {
        let chip = strip_bidi_and_control(&self.chip);
        let instance = self
            .path
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or_default();
        format!("{chip} · {instance}")
    }

    // A class index is reused at hotplug. Pin the actual sysfs directory
    // during the sample, rechecking the selected identity and power policy.
    fn sample(&self) -> Option<Vec<HwmonSensorReading>> {
        let file = directory(&self.path)?;
        let meta = file.metadata().ok()?;
        if (meta.dev(), meta.ino()) != self.id || !meta.is_dir() {
            return None;
        }
        let pinned = PathBuf::from(format!("/proc/self/fd/{}", file.as_raw_fd()));
        if read_trimmed_file(&pinned.join("name")).as_ref() != Some(&self.chip)
            || classify_hwmon_chip(&self.chip) != SensorCategory::Other
            || !hwmon_allowed(&pinned, &self.chip)
        {
            return None;
        }
        let mut readings = Vec::new();
        read_chip(&pinned, &self.chip, SensorCategory::Other, &mut readings);
        let current = fs::metadata(&self.path).ok()?;
        if (current.dev(), current.ino()) != self.id || readings.is_empty() {
            return None;
        }
        sort_readings(&mut readings);
        Some(readings)
    }

    pub async fn read(self) -> Option<Vec<HwmonSensorReading>> {
        tokio::time::timeout(
            std::time::Duration::from_secs(6),
            tokio::task::spawn_blocking(move || self.sample()),
        )
        .await
        .ok()?
        .ok()
        .flatten()
    }
}

pub fn probe_studio_sensors() -> StudioSensors {
    scan(Path::new(HWMON_SYSFS_ROOT), true)
}

fn directory(path: &Path) -> Option<fs::File> {
    use rustix::fs::{Mode, OFlags, open};
    open(
        path,
        OFlags::PATH | OFlags::CLOEXEC | OFlags::DIRECTORY,
        Mode::empty(),
    )
    .ok()
    .map(Into::into)
}

fn scan(hwmon_root: &Path, studio: bool) -> StudioSensors {
    let mut result = StudioSensors::default();
    let Ok(entries) = fs::read_dir(hwmon_root) else {
        return result;
    };
    let mut dirs: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
    dirs.sort();
    for path in dirs {
        // Opening a directory and reading its static name requests no
        // dynamic inputs. Resolve every child against this same directory
        // so hardware replacement cannot redirect an allowed sensor read.
        let Some(file) = directory(&path) else {
            continue;
        };
        let Ok(meta) = file.metadata() else {
            continue;
        };
        if !meta.is_dir() {
            continue;
        }
        let dir = PathBuf::from(format!("/proc/self/fd/{}", file.as_raw_fd()));
        let Some(name) = read_trimmed_file(&dir.join("name")) else {
            continue;
        };
        let category = classify_hwmon_chip(&name);
        if (studio && category == SensorCategory::Storage) || !hwmon_allowed(&dir, &name) {
            continue;
        }
        if studio && category == SensorCategory::Other {
            if !strip_bidi_and_control(&name).is_empty() {
                result.deferred.push(SensorQuery {
                    path,
                    id: (meta.dev(), meta.ino()),
                    chip: name,
                });
            }
            continue;
        }
        read_chip(&dir, &name, category, &mut result.readings);
    }
    sort_readings(&mut result.readings);
    result
}

fn read_chip(
    dir: &Path,
    raw_chip_name: &str,
    category: SensorCategory,
    out: &mut Vec<HwmonSensorReading>,
) {
    let dev_dir = dir.join("device");
    let chip_name = strip_bidi_and_control(raw_chip_name);
    if chip_name.is_empty() {
        return;
    }
    let device_model = if category == SensorCategory::Storage {
        read_trimmed_file(&dev_dir.join("model"))
            .map(|m| strip_bidi_and_control(&m))
            .filter(|m| !m.is_empty())
    } else {
        None
    };

    let Ok(children) = fs::read_dir(dir) else {
        return;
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

fn sort_readings(out: &mut [HwmonSensorReading]) {
    out.sort_by(|a, b| {
        a.category
            .sort_rank()
            .cmp(&b.category.sort_rank())
            .then_with(|| a.chip_name.cmp(&b.chip_name))
            .then_with(|| a.label.cmp(&b.label))
    });
}

/// Probe all live `hwmon` thermal and active fan sensors under `/sys/class/hwmon`.
pub fn probe_all_hwmon_sensors() -> Vec<HwmonSensorReading> {
    probe_all_hwmon_sensors_in(Path::new(HWMON_SYSFS_ROOT))
}

#[cfg(test)]
mod studio {
    use super::*;

    #[test]
    fn passive_read_skips_both_storage_classes_and_custom_names_require_fresh_identity() {
        let root = crate::fs_safe::sockets::SocketWorkspace::new().unwrap();
        for (index, name) in ["coretemp", "nvme", "drivetemp", "custom_sensor", "amdgpu"]
            .iter()
            .enumerate()
        {
            let chip = root.join(format!("hwmon{index}"));
            fs::create_dir_all(chip.join("device/power")).unwrap();
            fs::write(chip.join("name"), name).unwrap();
            fs::write(chip.join("temp1_input"), "37000").unwrap();
            if *name == "amdgpu" {
                fs::write(chip.join("device/power/runtime_status"), "suspended").unwrap();
            }
        }
        let snapshot = scan(&root, true);
        assert_eq!(snapshot.readings.len(), 1);
        assert_eq!(snapshot.readings[0].chip_name, "coretemp");
        assert_eq!(snapshot.deferred.len(), 1);
        let query = &snapshot.deferred[0];
        assert!(query.title().contains("custom_sensor"));
        assert_eq!(query.sample().unwrap()[0].temp_c, Some(37.));
        let chip = root.join("hwmon3");
        fs::write(chip.join("device/power/runtime_status"), "suspended").unwrap();
        assert!(query.sample().is_none());
        fs::write(chip.join("device/power/runtime_status"), "active").unwrap();
        fs::write(chip.join("name"), "nvme").unwrap();
        assert!(query.sample().is_none());
        fs::rename(&chip, root.join("old")).unwrap();
        fs::create_dir(&chip).unwrap();
        fs::write(chip.join("name"), "custom_sensor").unwrap();
        fs::write(chip.join("temp1_input"), "21000").unwrap();
        assert!(query.sample().is_none());
    }
}
