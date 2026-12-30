//! Shared telemetry structs, internal sampling snapshots, and tiny sysfs reader helpers
//! for CPU, memory, disk, thermals, multi-vendor GPUs, and network interfaces.

use std::collections::HashMap;
use std::io;
use std::path::{Path, PathBuf};
use std::time::Instant;

use serde::{Deserialize, Serialize};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum HardwareError {
    #[error("hardware I/O error: {0}")]
    Io(#[from] io::Error),

    #[error("DRM xe ioctl failed on {device}: {source}")]
    XeIoctl {
        device: PathBuf,
        #[source]
        source: io::Error,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CpuTelemetry {
    pub usage_percent: f32,
    pub per_core_percent: Vec<f32>,
    pub cur_freq_mhz: u32,
    pub min_freq_mhz: u32,
    pub max_freq_mhz: u32,
    pub scaling_driver: String,
    pub scaling_governor: String,
    pub epp: Option<String>,
    pub available_epp: Vec<String>,
    pub package_temp_c: Option<f32>,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct MemoryTelemetry {
    pub total_bytes: u64,
    pub available_bytes: u64,
    pub used_bytes: u64,
    pub usage_percent: f32,
    pub swap_total_bytes: u64,
    pub swap_free_bytes: u64,
    pub swap_used_bytes: u64,
    pub swap_usage_percent: f32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DiskTelemetry {
    pub mount_point: PathBuf,
    /// Backing block device / source from `/proc/mounts` (e.g. `/dev/nvme0n1p2`), empty if unknown.
    #[serde(default)]
    pub device: String,
    /// Kernel filesystem type from `/proc/mounts` (e.g. `btrfs`, `ext4`, `xfs`, `vfat`), empty if unknown.
    #[serde(default)]
    pub fs_type: String,
    pub total_bytes: u64,
    pub available_bytes: u64,
    pub used_bytes: u64,
    pub usage_percent: f32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ThermalSensor {
    pub subsystem: String,
    pub label: String,
    pub temp_c: f32,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct GpuEngineUtilization {
    pub render_3d_percent: f32,
    pub video_decode_percent: f32,
    pub video_enhance_percent: f32,
    pub copy_percent: f32,
    pub compute_percent: f32,
    /// Additional driver-defined engine classes such as xe's "other".
    #[serde(default)]
    pub other_percent: f32,
}

impl GpuEngineUtilization {
    pub fn max_busy_percent(&self) -> f32 {
        [
            self.render_3d_percent,
            self.video_decode_percent,
            self.video_enhance_percent,
            self.copy_percent,
            self.compute_percent,
            self.other_percent,
        ]
        .into_iter()
        .filter(|v| v.is_finite())
        .fold(0.0_f32, f32::max)
        .clamp(0.0, 100.0)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GpuKind {
    Integrated,
    Discrete,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GpuDeviceInfo {
    pub card_name: String,
    pub sysfs_card_path: PathBuf,
    pub sysfs_device_path: PathBuf,
    pub render_node: Option<PathBuf>,
    pub pci_bdf: String,
    pub vendor_id: String,
    pub device_id: String,
    pub driver: String,
    pub model_name: String,
    pub has_connected_display: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GpuTelemetry {
    pub info: GpuDeviceInfo,
    /// None when runtime state is unavailable or transitional.
    #[serde(default)]
    pub runtime_suspended: Option<bool>,
    /// A matched counter delta or a device-wide driver reading. Missing
    /// evidence (including an incomplete walk) must not appear as idle.
    pub busy_percent: Option<f32>,
    pub engines: GpuEngineUtilization,
    pub vram_total_bytes: u64,
    pub vram_used_bytes: u64,
    pub sysmem_used_bytes: u64,
    pub act_freq_mhz: u32,
    pub cur_freq_mhz: u32,
    pub max_freq_mhz: u32,
    pub power_profile: Option<String>,
    pub power_watts: Option<f32>,
    pub power_cap_watts: Option<f32>,
    pub pkg_temp_c: Option<f32>,
    pub vram_temp_c: Option<f32>,
    pub fan_rpm: Option<u32>,
}

impl GpuTelemetry {
    /// Preserve an observed zero. A missing sensor or malformed value is
    /// distinct both in labels and in sampled histories.
    pub fn usage_percent(&self) -> Option<f32> {
        self.busy_percent
            .filter(|v| v.is_finite() && *v >= 0.0)
            .map(|v| if v == 0.0 { 0.0 } else { v.min(100.0) })
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct NetworkTelemetry {
    pub interface: Option<String>,
    pub ipv4: Option<String>,
    pub rx_bytes_per_sec: u64,
    pub tx_bytes_per_sec: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SystemTelemetrySnapshot {
    pub cpu: CpuTelemetry,
    pub memory: MemoryTelemetry,
    pub disks: Vec<DiskTelemetry>,
    /// Legacy serialized name. Older snapshots can contain drives and DIMMs.
    /// Only DIMM temperatures are collected during passive telemetry. Drive
    /// readings use an explicit, identity-checked DriveQuery in Storage.
    pub nvme_temps: Vec<ThermalSensor>,
    pub gpus: Vec<GpuTelemetry>,
    #[serde(default)]
    pub network: NetworkTelemetry,
}

impl SystemTelemetrySnapshot {
    /// Return the primary active GPU (preferring connected discrete `xe` / `amdgpu`).
    pub fn primary_gpu(&self) -> Option<&GpuTelemetry> {
        self.gpus
            .iter()
            .find(|gpu| gpu.runtime_suspended == Some(false))
    }

    /// Return the hottest DIMM/memory thermal sensor (`spd5118` / `jc42`), if present.
    pub fn memory_temp_c(&self) -> Option<f32> {
        self.nvme_temps
            .iter()
            .filter(|s| matches!(s.subsystem.as_str(), "spd5118" | "jc42") && s.temp_c.is_finite())
            .map(|s| s.temp_c)
            .fold(None, |acc: Option<f32>, t| {
                Some(acc.map_or(t, |a| a.max(t)))
            })
    }
}

#[derive(Debug, Clone, Copy, Default)]
pub(super) struct CpuTicks {
    pub(super) active: u64,
    pub(super) total: u64,
}

#[derive(Debug, Clone, Default)]
pub(super) struct DrmFdinfoSnapshot {
    pub(super) clients: HashMap<u64, DrmClientCounters>,
    /// Wall-clock instant of this sample for converting `drm-engine-*` ns deltas into `%`.
    pub(super) sample_at: Option<Instant>,
}

/// Four independent extended counters accompany the five common classes.
/// See gpu_telemetry::fdinfo for the on-wire names and output categories.
pub(super) const DRM_ENGINE_SLOTS: usize = 9;

/// Keep zero distinct from an unsupported engine or a missing baseline.
#[derive(Debug, Clone, Default)]
pub(super) struct DrmClientCounters {
    pub(super) cycles: [Option<u64>; DRM_ENGINE_SLOTS],
    pub(super) totals: [Option<u64>; DRM_ENGINE_SLOTS],
    pub(super) engine_ns: [Option<u64>; DRM_ENGINE_SLOTS],
    pub(super) capacity: [Option<u64>; DRM_ENGINE_SLOTS],
}

#[derive(Debug, Clone, Copy)]
pub(super) struct EnergyReading {
    pub(super) energy_uj: u64,
    pub(super) at: Instant,
}

#[derive(Debug, Clone)]
pub(super) struct NetBytesReading {
    pub(super) interface: String,
    pub(super) rx_bytes: u64,
    pub(super) tx_bytes: u64,
    pub(super) at: Instant,
}

pub(super) fn read_trimmed_sysfs(path: &Path) -> Option<String> {
    crate::fs_safe::read_string_bounded_strict(path, 16 * 1024, false)
        .ok()
        .map(|s| s.trim().to_string())
}

pub(super) fn read_u64_sysfs(path: &Path) -> Option<u64> {
    read_trimmed_sysfs(path)?.parse().ok()
}

/// Sanitize kernel/firmware-provided display names (GPU models, NVMe/hwmon labels, cpufreq tokens).
/// Collapses whitespace BEFORE checking `is_control()` so tabs/newlines become spaces instead of
/// concatenating adjacent words, and strips canonical Bidi/format and non-whitespace control chars.
pub(super) fn sanitize_display_name(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut prev_ws = true;
    for ch in raw.chars() {
        if crate::text_sanitize::is_bidi_or_invisible_format(ch) {
            continue;
        }
        if ch.is_whitespace() {
            if !prev_ws {
                out.push(' ');
                prev_ws = true;
            }
            continue;
        }
        if ch.is_control() {
            continue;
        }
        out.push(ch);
        prev_ws = false;
    }
    if out.ends_with(' ') {
        out.pop();
    }
    out
}

/// Convert hwmon millidegrees Celsius into a finite, physically plausible `f32` temperature.
pub(super) fn millidegrees_to_celsius(mc: i64) -> Option<f32> {
    let celsius = mc as f64 / 1000.0;
    (celsius.is_finite() && (-50.0..=250.0).contains(&celsius)).then_some(celsius as f32)
}

pub(super) fn read_i64_sysfs(path: &Path) -> Option<i64> {
    read_trimmed_sysfs(path)?.parse().ok()
}
