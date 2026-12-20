//! Zero-subprocess Linux hardware telemetry sampler (`HardwareMonitor`, `SystemTelemetrySnapshot`).
//!
//! Dynamically probes `/proc/stat`, `/proc/meminfo`, `/proc/net/dev`, `statvfs`, `hwmon` thermal sensors,
//! and PCI DRM GPUs under `/sys/class/drm` (`xe` via `DRM_IOCTL_XE_DEVICE_QUERY`, `i915`, `amdgpu`,
//! `nouveau`, `nvidia`) plus per-client `fdinfo` engines without hardcoding CPU topology or PCI addresses.
//! Does NOT own process affinity/nice control (`process_ctrl.rs`) or display brightness (`brightness.rs`).
//! Safety invariant: checks `power/runtime_status` (`is_device_runtime_suspended`) before probing GPUs so
//! runtime-suspended discrete GPUs are never woken by telemetry polling.

use std::collections::{HashMap, HashSet};
use std::ffi::CString;
use std::fs;
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::time::Instant;

use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Verified unprivileged `xe` ioctl command (`DRM_IOWR(0x40 + 0x00, struct drm_xe_device_query)`).
pub const DRM_IOCTL_XE_DEVICE_QUERY: libc::c_ulong = 0xc028_6440;
pub const DRM_XE_DEVICE_QUERY_MEM_REGIONS: u32 = 1;
pub const DRM_XE_MEM_REGION_CLASS_SYSMEM: u16 = 0;
pub const DRM_XE_MEM_REGION_CLASS_VRAM: u16 = 1;

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
struct DrmXeDeviceQuery {
    extensions: u64,
    query: u32,
    size: u32,
    data: u64,
    reserved: [u64; 2],
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
struct DrmXeMemRegion {
    mem_class: u16,
    instance: u16,
    min_page_size: u32,
    total_size: u64,
    used: u64,
    cpu_visible_size: u64,
    cpu_visible_used: u64,
    reserved: [u64; 6],
}

const _: () = assert!(size_of::<DrmXeDeviceQuery>() == 0x28);
const _: () = assert!(size_of::<DrmXeMemRegion>() == 88);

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
}

impl GpuEngineUtilization {
    pub fn max_busy_percent(&self) -> f32 {
        self.render_3d_percent
            .max(self.video_decode_percent)
            .max(self.video_enhance_percent)
            .max(self.copy_percent)
            .max(self.compute_percent)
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
    pub runtime_suspended: bool,
    pub busy_percent: f32,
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
    pub nvme_temps: Vec<ThermalSensor>,
    pub gpus: Vec<GpuTelemetry>,
    #[serde(default)]
    pub network: NetworkTelemetry,
}

impl SystemTelemetrySnapshot {
    /// Return the primary active GPU (preferring connected discrete `xe` / `amdgpu`).
    pub fn primary_gpu(&self) -> Option<&GpuTelemetry> {
        self.gpus.first()
    }

    /// Return the hottest DIMM/memory thermal sensor (`spd5118` / `jc42`), if present.
    pub fn memory_temp_c(&self) -> Option<f32> {
        self.nvme_temps
            .iter()
            .filter(|s| matches!(s.subsystem.as_str(), "spd5118" | "jc42"))
            .map(|s| s.temp_c)
            .fold(None, |acc: Option<f32>, t| Some(acc.map_or(t, |a| a.max(t))))
    }
}

#[derive(Debug, Clone, Copy, Default)]
struct CpuTicks {
    active: u64,
    total: u64,
}

const ENGINE_KEYS: [&str; 5] = ["rcs", "vcs", "vecs", "bcs", "ccs"];

#[derive(Debug, Clone, Default)]
struct DrmFdinfoSnapshot {
    /// Per `drm-client-id` active cycles per engine `[rcs, vcs, vecs, bcs, ccs]` (Intel `xe`/`i915`).
    client_cycles: HashMap<u64, [u64; 5]>,
    /// Hardware monotonic total cycles per engine `[rcs, vcs, vecs, bcs, ccs]` (Intel `xe`/`i915`).
    total_cycles: [u64; 5],
    /// Per `drm-client-id` active engine time in nanoseconds (AMD `amdgpu` `drm-engine-*`).
    client_engine_ns: HashMap<u64, [u64; 5]>,
    /// Wall-clock instant of this sample for converting `drm-engine-*` ns deltas into `%`.
    sample_at: Option<Instant>,
}

#[derive(Debug, Clone, Copy)]
struct EnergyReading {
    energy_uj: u64,
    at: Instant,
}

#[derive(Debug, Clone)]
struct NetBytesReading {
    interface: String,
    rx_bytes: u64,
    tx_bytes: u64,
    at: Instant,
}

/// Zero-subprocess stateful hardware telemetry sampler for Linux (`intel_pstate`, `coretemp`,
/// NVMe, `statvfs`, `/proc/net/dev`, and Intel Arc B580 `xe` / `i915` / `amdgpu` DRM).
pub struct HardwareMonitor {
    prev_cpu_agg: Option<CpuTicks>,
    prev_cpu_cores: Vec<CpuTicks>,
    gpus: Vec<GpuDeviceInfo>,
    prev_gpu_energy: HashMap<String, EnergyReading>,
    prev_gpu_fdinfo: HashMap<String, DrmFdinfoSnapshot>,
    prev_net: Option<NetBytesReading>,
    tracked_mounts: Vec<PathBuf>,
    cpu_freq_paths: Vec<PathBuf>,
    cpu_temp_path: Option<PathBuf>,
    cpu_min_freq_mhz: u32,
    cpu_max_freq_mhz: u32,
    cpu_scaling_driver: String,
    cpu_available_epp: Vec<String>,
}

impl Default for HardwareMonitor {
    fn default() -> Self {
        Self::new()
    }
}

impl HardwareMonitor {
    pub fn new() -> Self {
        let gpus = discover_gpus();
        let mut tracked_mounts = vec![PathBuf::from("/")];
        for candidate in ["/mnt/games", "/home"] {
            let p = Path::new(candidate);
            if p.is_dir() && is_distinct_mount(Path::new("/"), p) {
                tracked_mounts.push(p.to_path_buf());
            }
        }
        let cpu_freq_paths = discover_cpu_freq_paths();
        let cpu_temp_path = discover_cpu_package_temp_path();
        let cpu_min_freq_mhz =
            read_u64_sysfs(Path::new("/sys/devices/system/cpu/cpu0/cpufreq/cpuinfo_min_freq"))
                .map(|khz| (khz / 1000) as u32)
                .unwrap_or(0);
        let cpu_max_freq_mhz =
            read_u64_sysfs(Path::new("/sys/devices/system/cpu/cpu0/cpufreq/cpuinfo_max_freq"))
                .map(|khz| (khz / 1000) as u32)
                .unwrap_or(0);
        let cpu_scaling_driver =
            read_trimmed_sysfs(Path::new("/sys/devices/system/cpu/cpu0/cpufreq/scaling_driver"))
                .unwrap_or_default();
        let cpu_available_epp = read_trimmed_sysfs(Path::new(
            "/sys/devices/system/cpu/cpu0/cpufreq/energy_performance_available_preferences",
        ))
        .map(|s| s.split_whitespace().map(ToOwned::to_owned).collect())
        .unwrap_or_default();

        let mut monitor = Self {
            prev_cpu_agg: None,
            prev_cpu_cores: Vec::new(),
            gpus,
            prev_gpu_energy: HashMap::new(),
            prev_gpu_fdinfo: HashMap::new(),
            prev_net: None,
            tracked_mounts,
            cpu_freq_paths,
            cpu_temp_path,
            cpu_min_freq_mhz,
            cpu_max_freq_mhz,
            cpu_scaling_driver,
            cpu_available_epp,
        };
        // Prime baseline counters (`t0`) so the very next `sample()` yields real deltas.
        let _ = monitor.prime_baselines();
        monitor
    }

    pub fn discovered_gpus(&self) -> &[GpuDeviceInfo] {
        &self.gpus
    }

    fn prime_baselines(&mut self) -> Result<(), HardwareError> {
        if let Ok((agg, cores)) = read_proc_stat_ticks() {
            self.prev_cpu_agg = Some(agg);
            self.prev_cpu_cores = cores;
        }
        let all_fdinfo = scan_drm_fdinfo_by_pdev(&self.gpus);
        let now = Instant::now();
        for gpu in &self.gpus {
            if is_device_runtime_suspended(&gpu.sysfs_device_path) {
                continue;
            }
            if let Some(hwmon) = find_first_hwmon(&gpu.sysfs_device_path)
                && let Some(uj) = read_u64_sysfs(&hwmon.join("energy1_input"))
            {
                self.prev_gpu_energy
                    .insert(gpu.pci_bdf.clone(), EnergyReading { energy_uj: uj, at: now });
            }
            if let Some(snap) = all_fdinfo.get(&gpu.pci_bdf) {
                self.prev_gpu_fdinfo
                    .insert(gpu.pci_bdf.clone(), snap.clone());
            }
        }
        if let Some((iface, rx, tx)) = read_primary_net_bytes() {
            self.prev_net = Some(NetBytesReading {
                interface: iface,
                rx_bytes: rx,
                tx_bytes: tx,
                at: now,
            });
        }
        Ok(())
    }

    /// Capture a zero-spawn system telemetry snapshot.
    pub fn sample(&mut self) -> Result<SystemTelemetrySnapshot, HardwareError> {
        let cpu = self.sample_cpu()?;
        let memory = sample_memory()?;
        let disks = self
            .tracked_mounts
            .iter()
            .filter_map(|m| sample_disk_statvfs(m).ok())
            .collect();
        let nvme_temps = sample_nvme_and_dimm_thermals();
        let gpus = self.sample_gpus();
        let network = self.sample_network();

        Ok(SystemTelemetrySnapshot {
            cpu,
            memory,
            disks,
            nvme_temps,
            gpus,
            network,
        })
    }

    fn sample_network(&mut self) -> NetworkTelemetry {
        let now = Instant::now();
        let sampled = read_primary_net_bytes();
        let (interface, rx_bytes_per_sec, tx_bytes_per_sec) =
            if let Some((iface, rx, tx)) = sampled {
                let (rx_rate, tx_rate) = if let Some(ref prev) = self.prev_net
                    && prev.interface == iface
                {
                    let dt = now.saturating_duration_since(prev.at).as_secs_f64();
                    if dt >= 0.05 && rx >= prev.rx_bytes && tx >= prev.tx_bytes {
                        (
                            ((rx - prev.rx_bytes) as f64 / dt).round() as u64,
                            ((tx - prev.tx_bytes) as f64 / dt).round() as u64,
                        )
                    } else {
                        (0, 0)
                    }
                } else {
                    (0, 0)
                };
                self.prev_net = Some(NetBytesReading {
                    interface: iface.clone(),
                    rx_bytes: rx,
                    tx_bytes: tx,
                    at: now,
                });
                (Some(iface), rx_rate, tx_rate)
            } else {
                self.prev_net = None;
                (None, 0, 0)
            };

        let ipv4 = read_primary_ipv4(interface.as_deref());
        NetworkTelemetry {
            interface,
            ipv4,
            rx_bytes_per_sec,
            tx_bytes_per_sec,
        }
    }

    fn sample_cpu(&mut self) -> Result<CpuTelemetry, HardwareError> {
        let (agg, cores) = read_proc_stat_ticks()?;
        let usage_percent = self
            .prev_cpu_agg
            .map(|prev| compute_cpu_delta_pct(prev, agg))
            .unwrap_or(0.0);
        self.prev_cpu_agg = Some(agg);

        let mut per_core_percent = Vec::with_capacity(cores.len());
        for (idx, &cur) in cores.iter().enumerate() {
            let pct = self
                .prev_cpu_cores
                .get(idx)
                .copied()
                .map(|prev| compute_cpu_delta_pct(prev, cur))
                .unwrap_or(0.0);
            per_core_percent.push(pct);
        }
        self.prev_cpu_cores = cores;

        let cur_freq_mhz = sample_average_cpu_freq_from_paths(&self.cpu_freq_paths).unwrap_or_else(|| {
            read_u64_sysfs(Path::new(
                "/sys/devices/system/cpu/cpu0/cpufreq/scaling_cur_freq",
            ))
            .map(|khz| (khz / 1000) as u32)
            .unwrap_or(0)
        });
        let scaling_governor = read_trimmed_sysfs(Path::new(
            "/sys/devices/system/cpu/cpu0/cpufreq/scaling_governor",
        ))
        .unwrap_or_default();
        let epp = read_trimmed_sysfs(Path::new(
            "/sys/devices/system/cpu/cpu0/cpufreq/energy_performance_preference",
        ));

        let package_temp_c = self
            .cpu_temp_path
            .as_deref()
            .and_then(read_i64_sysfs)
            .map(|mc| mc as f32 / 1000.0)
            .or_else(sample_cpu_package_temp_c);

        Ok(CpuTelemetry {
            usage_percent,
            per_core_percent,
            cur_freq_mhz,
            min_freq_mhz: self.cpu_min_freq_mhz,
            max_freq_mhz: self.cpu_max_freq_mhz,
            scaling_driver: self.cpu_scaling_driver.clone(),
            scaling_governor,
            epp,
            available_epp: self.cpu_available_epp.clone(),
            package_temp_c,
        })
    }

    fn sample_gpus(&mut self) -> Vec<GpuTelemetry> {
        let active_gpus: Vec<GpuDeviceInfo> = self
            .gpus
            .iter()
            .filter(|g| !is_device_runtime_suspended(&g.sysfs_device_path))
            .cloned()
            .collect();

        let fdinfo_map = if active_gpus.is_empty() {
            HashMap::new()
        } else {
            scan_drm_fdinfo_by_pdev(&active_gpus)
        };

        let now = Instant::now();
        let mut out = Vec::with_capacity(self.gpus.len());

        for gpu in &self.gpus {
            if is_device_runtime_suspended(&gpu.sysfs_device_path) {
                out.push(GpuTelemetry {
                    info: gpu.clone(),
                    runtime_suspended: true,
                    busy_percent: 0.0,
                    engines: GpuEngineUtilization::default(),
                    vram_total_bytes: 0,
                    vram_used_bytes: 0,
                    sysmem_used_bytes: 0,
                    act_freq_mhz: 0,
                    cur_freq_mhz: 0,
                    max_freq_mhz: 0,
                    power_profile: None,
                    power_watts: Some(0.0),
                    power_cap_watts: None,
                    pkg_temp_c: None,
                    vram_temp_c: None,
                    fan_rpm: None,
                });
                continue;
            }

            // 1. Exact VRAM total & used (`xe` unprivileged ioctl or `amdgpu` sysfs)
            let (mut vram_total_bytes, mut vram_used_bytes, sysmem_used_bytes) =
                match gpu.driver.as_str() {
                    "xe" => gpu
                        .render_node
                        .as_deref()
                        .and_then(|node| query_xe_vram_ioctl(node).ok())
                        .unwrap_or((0, 0, 0)),
                    "amdgpu" => {
                        let tot = read_u64_sysfs(&gpu.sysfs_device_path.join("mem_info_vram_total"))
                            .unwrap_or(0);
                        let used = read_u64_sysfs(&gpu.sysfs_device_path.join("mem_info_vram_used"))
                            .unwrap_or(0);
                        let gtt = read_u64_sysfs(&gpu.sysfs_device_path.join("mem_info_gtt_used"))
                            .unwrap_or(0);
                        (tot, used, gtt)
                    }
                    _ => (0, 0, 0),
                };

            // 2. True GPU engine utilization % via `/proc/<pid>/fdinfo/*` cycle or ns deltas
            let engines = if let Some(cur_fd) = fdinfo_map.get(&gpu.pci_bdf) {
                let mut cur_stamped = cur_fd.clone();
                cur_stamped.sample_at = Some(now);
                let eng = self
                    .prev_gpu_fdinfo
                    .get(&gpu.pci_bdf)
                    .map(|prev_fd| compute_fdinfo_engine_utilization(prev_fd, &cur_stamped))
                    .unwrap_or_default();
                self.prev_gpu_fdinfo.insert(gpu.pci_bdf.clone(), cur_stamped);
                eng
            } else {
                GpuEngineUtilization::default()
            };
            let mut busy_percent = engines.max_busy_percent();
            // AMD GPUs without fdinfo cycle/ns counters (or single-process setups) expose `gpu_busy_percent`.
            if gpu.driver == "amdgpu"
                && busy_percent == 0.0
                && let Some(pct) = read_u64_sysfs(&gpu.sysfs_device_path.join("gpu_busy_percent"))
            {
                busy_percent = (pct as f32).clamp(0.0, 100.0);
            }

            // 3. Frequencies & power_profile (`xe` `tile0/gt0/freq0/*` vs `i915` `gt/gt0/rps_*` vs `amdgpu` `pp_dpm_sclk`)
            let (mut act_freq_mhz, mut cur_freq_mhz, mut max_freq_mhz, power_profile) =
                read_gpu_clocks_and_profile(gpu);

            // 4. Hwmon temperatures, fan RPM, and real-time board power watts (`Δenergy1_input / Δt`)
            let mut pkg_temp_c = None;
            let mut vram_temp_c = None;
            let mut fan_rpm = None;
            let mut power_watts = None;
            let mut power_cap_watts = None;

            if let Some(hwmon) = find_first_hwmon(&gpu.sysfs_device_path) {
                let (pkg, vram) = read_gpu_hwmon_temps(&hwmon);
                pkg_temp_c = pkg;
                vram_temp_c = vram;
                fan_rpm = read_gpu_max_fan_rpm(&hwmon);
                power_cap_watts = read_u64_sysfs(&hwmon.join("power1_cap"))
                    .map(|uw| uw as f64 / 1_000_000.0)
                    .filter(|w| w.is_finite())
                    .map(|w| w as f32);

                if let Some(cur_uj) = read_u64_sysfs(&hwmon.join("energy1_input")) {
                    if let Some(prev) = self.prev_gpu_energy.get(&gpu.pci_bdf) {
                        let dt = now.saturating_duration_since(prev.at).as_secs_f64();
                        if dt >= 0.005 && cur_uj >= prev.energy_uj {
                            let watts = ((cur_uj - prev.energy_uj) as f64 / 1_000_000.0) / dt;
                            if watts.is_finite() {
                                power_watts = Some(watts as f32);
                            }
                        }
                    }
                    self.prev_gpu_energy.insert(
                        gpu.pci_bdf.clone(),
                        EnergyReading {
                            energy_uj: cur_uj,
                            at: now,
                        },
                    );
                } else if let Some(uw) = read_u64_sysfs(&hwmon.join("power1_average"))
                    .or_else(|| read_u64_sysfs(&hwmon.join("power1_input")))
                {
                    let watts = uw as f64 / 1_000_000.0;
                    if watts.is_finite() {
                        power_watts = Some(watts as f32);
                    }
                }
            }

            // Optional proprietary NVIDIA telemetry fallback via bounded `nvidia-smi` (never runs on
            // runtime-suspended dGPUs, which returned early above).
            if gpu.driver == "nvidia"
                && let Some(nv) = query_nvidia_smi_fallback(&gpu.pci_bdf)
            {
                busy_percent = nv.busy_percent;
                vram_total_bytes = nv.vram_total_bytes;
                vram_used_bytes = nv.vram_used_bytes;
                act_freq_mhz = nv.cur_freq_mhz;
                cur_freq_mhz = nv.cur_freq_mhz;
                max_freq_mhz = nv.max_freq_mhz;
                power_watts = nv.power_watts;
                power_cap_watts = nv.power_cap_watts;
                pkg_temp_c = nv.temp_c;
            }

            out.push(GpuTelemetry {
                info: gpu.clone(),
                runtime_suspended: false,
                busy_percent,
                engines,
                vram_total_bytes,
                vram_used_bytes,
                sysmem_used_bytes,
                act_freq_mhz,
                cur_freq_mhz,
                max_freq_mhz,
                power_profile,
                power_watts,
                power_cap_watts,
                pkg_temp_c,
                vram_temp_c,
                fan_rpm,
            });
        }

        out
    }
}

/// Query exact usable VRAM `(vram_total_bytes, vram_used_bytes, sysmem_used_bytes)` from an
/// Intel `xe` render node (e.g. `/dev/dri/renderD129`) in a single unprivileged ioctl pair.
pub fn query_xe_vram_ioctl(
    render_node: impl AsRef<Path>,
) -> Result<(u64, u64, u64), HardwareError> {
    let path = render_node.as_ref();
    let c_path = CString::new(path.as_os_str().as_bytes()).map_err(|_| {
        io::Error::new(io::ErrorKind::InvalidInput, "invalid NUL in render node path")
    })?;

    // SAFETY: Valid NUL-terminated path opened read-only with `O_CLOEXEC | O_NONBLOCK`.
    let fd = unsafe {
        libc::open(
            c_path.as_ptr(),
            libc::O_RDONLY | libc::O_CLOEXEC | libc::O_NONBLOCK,
        )
    };
    if fd < 0 {
        return Err(HardwareError::XeIoctl {
            device: path.to_path_buf(),
            source: io::Error::last_os_error(),
        });
    }

    struct FdGuard(libc::c_int);
    impl Drop for FdGuard {
        fn drop(&mut self) {
            // SAFETY: `self.0` is a valid open FD owned exclusively by `FdGuard`.
            unsafe {
                let _ = libc::close(self.0);
            }
        }
    }
    let _guard = FdGuard(fd);

    let mut query = DrmXeDeviceQuery {
        extensions: 0,
        query: DRM_XE_DEVICE_QUERY_MEM_REGIONS,
        size: 0,
        data: 0,
        reserved: [0; 2],
    };

    // Pass 1: `size = 0` queries required payload buffer byte length.
    // SAFETY: `DRM_IOCTL_XE_DEVICE_QUERY` reads/writes `DrmXeDeviceQuery` (`0x28` bytes).
    let rc1 = unsafe { libc::ioctl(fd, DRM_IOCTL_XE_DEVICE_QUERY, &raw mut query) };
    if rc1 < 0 {
        return Err(HardwareError::XeIoctl {
            device: path.to_path_buf(),
            source: io::Error::last_os_error(),
        });
    }
    let byte_len = query.size as usize;
    if !(8..=65_536).contains(&byte_len) {
        return Ok((0, 0, 0));
    }

    // Allocate 8-byte aligned buffer for `drm_xe_query_mem_regions`.
    let mut aligned_buf = vec![0_u64; byte_len.div_ceil(8)];
    query.data = aligned_buf.as_mut_ptr() as usize as u64;

    // Pass 2: Populate `drm_xe_query_mem_regions` in `aligned_buf`.
    // SAFETY: `aligned_buf` has `>= query.size` writable 8-byte-aligned bytes.
    let rc2 = unsafe { libc::ioctl(fd, DRM_IOCTL_XE_DEVICE_QUERY, &raw mut query) };
    if rc2 < 0 {
        return Err(HardwareError::XeIoctl {
            device: path.to_path_buf(),
            source: io::Error::last_os_error(),
        });
    }

    let raw_bytes: &[u8] =
        // SAFETY: `aligned_buf` is initialized `u64` storage of length `>= byte_len` bytes.
        unsafe { std::slice::from_raw_parts(aligned_buf.as_ptr().cast::<u8>(), byte_len) };

    let num_regions =
        u32::from_ne_bytes([raw_bytes[0], raw_bytes[1], raw_bytes[2], raw_bytes[3]]) as usize;
    let region_size = size_of::<DrmXeMemRegion>();

    let mut vram_total = 0_u64;
    let mut vram_used = 0_u64;
    let mut sysmem_used = 0_u64;

    for idx in 0..num_regions {
        let offset = 8 + idx * region_size;
        if offset + region_size > raw_bytes.len() {
            break;
        }
        // SAFETY: `raw_bytes[offset..offset + region_size]` is in-bounds; `read_unaligned` avoids alignment assumptions.
        let reg = unsafe {
            std::ptr::read_unaligned(raw_bytes[offset..].as_ptr().cast::<DrmXeMemRegion>())
        };
        match reg.mem_class {
            DRM_XE_MEM_REGION_CLASS_VRAM => {
                vram_total = vram_total.saturating_add(reg.total_size);
                vram_used = vram_used.saturating_add(reg.used);
            }
            DRM_XE_MEM_REGION_CLASS_SYSMEM => {
                sysmem_used = sysmem_used.saturating_add(reg.used);
            }
            _ => {}
        }
    }

    Ok((vram_total, vram_used, sysmem_used))
}

/// Auto-discover PCI DRM GPUs (`xe`, `i915`, `amdgpu`, `nouveau`), ordering connected discrete GPUs first.
pub fn discover_gpus() -> Vec<GpuDeviceInfo> {
    let Ok(entries) = fs::read_dir("/sys/class/drm") else {
        return Vec::new();
    };

    let mut connector_connected: HashMap<String, bool> = HashMap::new();
    let mut cards: Vec<(String, PathBuf)> = Vec::new();

    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if let Some(rest) = name.strip_prefix("card") {
            if !rest.is_empty() && rest.chars().all(|c| c.is_ascii_digit()) {
                cards.push((name, entry.path()));
            } else if let Some((card_prefix, _conn)) = name.split_once('-')
                && read_trimmed_sysfs(&entry.path().join("status")).as_deref() == Some("connected")
            {
                connector_connected.insert(card_prefix.to_string(), true);
            }
        }
    }

    let mut out = Vec::new();
    for (card_name, sysfs_card_path) in cards {
        let sysfs_device_path = sysfs_card_path.join("device");
        if !sysfs_device_path.exists() {
            continue;
        }
        let pci_bdf = fs::read_link(&sysfs_device_path)
            .ok()
            .and_then(|p| p.file_name().map(|s| s.to_string_lossy().into_owned()))
            .unwrap_or_else(|| card_name.clone());
        let driver = fs::read_link(sysfs_device_path.join("driver"))
            .ok()
            .and_then(|p| p.file_name().map(|s| s.to_string_lossy().into_owned()))
            .unwrap_or_else(|| "drm".into());
        let vendor_id = read_trimmed_sysfs(&sysfs_device_path.join("vendor"))
            .unwrap_or_default()
            .trim_start_matches("0x")
            .to_ascii_lowercase();
        let device_id = read_trimmed_sysfs(&sysfs_device_path.join("device"))
            .unwrap_or_default()
            .trim_start_matches("0x")
            .to_ascii_lowercase();

        let render_node = find_render_node(&sysfs_device_path);
        let has_connected_display = connector_connected
            .get(&card_name)
            .copied()
            .unwrap_or(false);
        let model_name = identify_gpu_model(&vendor_id, &device_id, &driver);

        out.push(GpuDeviceInfo {
            card_name,
            sysfs_card_path,
            sysfs_device_path,
            render_node,
            pci_bdf,
            vendor_id,
            device_id,
            driver,
            model_name,
            has_connected_display,
        });
    }

    out.sort_by(|a, b| {
        b.has_connected_display
            .cmp(&a.has_connected_display)
            .then_with(|| is_discrete_gpu(b).cmp(&is_discrete_gpu(a)))
            .then_with(|| a.card_name.cmp(&b.card_name))
    });
    out
}

/// Normalize a PCI hex identifier (e.g. `"0x8086"` or `"8086"`) into lowercase without `0x`.
fn normalize_pci_hex(raw: &str) -> String {
    raw.trim()
        .trim_start_matches("0x")
        .trim_start_matches("0X")
        .to_ascii_lowercase()
}

/// Parse a Linux PCI BDF (`DDDD:BB:DD.F`, e.g. `0000:c4:00.0`) into `(domain, bus, dev, func)`.
pub fn parse_pci_bdf(bdf: &str) -> Option<(String, String, String, String)> {
    let trimmed = bdf.trim();
    let mut colon_parts = trimmed.split(':');
    let domain = colon_parts.next()?;
    let bus = colon_parts.next()?;
    let dev_fn = colon_parts.next()?;
    if colon_parts.next().is_some() {
        return None;
    }
    let (dev, func) = dev_fn.split_once('.')?;

    let valid_hex = |s: &str, min_len: usize, max_len: usize| {
        (min_len..=max_len).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_hexdigit())
    };
    if !valid_hex(domain, 4, 8)
        || !valid_hex(bus, 2, 2)
        || !valid_hex(dev, 2, 2)
        || func.len() != 1
        || !matches!(func.as_bytes()[0], b'0'..=b'7')
    {
        return None;
    }

    Some((
        domain.to_ascii_lowercase(),
        bus.to_ascii_lowercase(),
        dev.to_ascii_lowercase(),
        func.to_ascii_lowercase(),
    ))
}

/// Format a PCI BDF (`0000:03:00.0`) into Mesa's `DRI_PRIME` selector (`pci-0000_03_00_0`).
pub fn format_dri_prime_pci_tag(pci_bdf: &str) -> Option<String> {
    let (domain, bus, dev, func) = parse_pci_bdf(pci_bdf)?;
    Some(format!("pci-{domain}_{bus}_{dev}_{func}"))
}

fn is_known_amd_apu_device_id(device_hex: &str) -> bool {
    matches!(
        device_hex,
        // Raven / Picasso / Renoir / Lucienne / Cezanne / Barcelo
        "15dd" | "15d8" | "1636" | "1638" | "164c"
        // Van Gogh / Steam Deck
        | "163f" | "1435"
        // Rembrandt / Mendocino / Phoenix / Hawk Point
        | "1681" | "1506" | "15bf" | "15c8"
        // Raphael / Granite Ridge (Ryzen 7000/9000 desktop iGPU)
        | "164e" | "13c0"
        // Strix Point / Krackan Point / Strix Halo (Ryzen AI 300 / Max)
        | "150e" | "1114" | "1586"
    )
}

/// Check if an AMD GPU shares `<domain>:<bus>:<dev>.*` with AMD SoC functions (`vendor=0x1022`,
/// e.g. PSP/CCP, xHCI USB, ACP, Azalia Audio), which uniquely identifies Ryzen APUs behind an
/// internal NBIO bridge regardless of bus number or BIOS UMA VRAM carveout size.
fn has_amd_soc_sibling_function(real_dev: &Path, bdf_dev_prefix: &str, self_bdf: &str) -> bool {
    let check_dir = |dir: &Path| -> bool {
        let Ok(entries) = fs::read_dir(dir) else {
            return false;
        };
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
            if !name.starts_with(bdf_dev_prefix) || name == self_bdf {
                continue;
            }
            if let Some(vendor) = read_trimmed_sysfs(&entry.path().join("vendor"))
                && normalize_pci_hex(&vendor) == "1022"
            {
                return true;
            }
        }
        false
    };

    if let Some(parent_dir) = real_dev.parent()
        && check_dir(parent_dir)
    {
        return true;
    }
    real_dev.starts_with("/sys") && check_dir(Path::new("/sys/bus/pci/devices"))
}

fn is_amd_internal_nbio_bridge(parent_dir: &Path, parent_vendor: Option<&str>) -> bool {
    if parent_vendor != Some("1022") {
        return false;
    }
    let Some(parent_name) = parent_dir.file_name().and_then(|n| n.to_str()) else {
        return false;
    };
    matches!(
        parse_pci_bdf(parent_name),
        Some((_, bus, dev, _)) if bus == "00" && matches!(dev.as_str(), "07" | "08")
    )
}

fn has_amd_discrete_sysfs_markers(real_dev: &Path, parent_vendor: Option<&str>) -> bool {
    // Navi 10/2x/3x discrete cards sit behind an AMD (`0x1002`) upstream/downstream PCIe switch.
    if parent_vendor == Some("1002") {
        return true;
    }
    if let Some(vram_vendor) = read_trimmed_sysfs(&real_dev.join("mem_info_vram_vendor"))
        && !vram_vendor.is_empty()
        && !vram_vendor.eq_ignore_ascii_case("unknown")
    {
        return true;
    }
    real_dev.join("pcie_bw").exists() || real_dev.join("pp_dpm_pcie").exists()
}

fn has_integrated_root_link(real_dev: &Path) -> bool {
    if let Some(max_w) = read_trimmed_sysfs(&real_dev.join("max_link_width"))
        && matches!(max_w.as_str(), "0" | "255")
    {
        return true;
    }
    let max_speed = read_trimmed_sysfs(&real_dev.join("max_link_speed"));
    let cur_speed = read_trimmed_sysfs(&real_dev.join("current_link_speed"));
    max_speed
        .as_deref()
        .is_some_and(|s| s.eq_ignore_ascii_case("unknown"))
        && cur_speed
            .as_deref()
            .is_some_and(|s| s.eq_ignore_ascii_case("unknown"))
}

/// Classify a discovered DRM GPU as integrated (`GpuKind::Integrated`) or discrete
/// (`GpuKind::Discrete`) across Intel (`i915`/`xe`), AMD (`amdgpu`/`radeon`), and NVIDIA
/// (`nvidia`/`nouveau`) without hardcoding PCI slots or waking runtime-suspended dGPUs.
pub fn classify_gpu_kind(gpu: &GpuDeviceInfo) -> GpuKind {
    let vendor = normalize_pci_hex(&gpu.vendor_id);
    let device = normalize_pci_hex(&gpu.device_id);
    let driver = gpu.driver.trim().to_ascii_lowercase();
    let parsed_bdf = parse_pci_bdf(&gpu.pci_bdf);
    let bus = parsed_bdf.as_ref().map(|(_, b, _, _)| b.as_str());

    if vendor == "10de" || matches!(driver.as_str(), "nvidia" | "nouveau") {
        return GpuKind::Discrete;
    }

    let real_dev = fs::canonicalize(&gpu.sysfs_device_path)
        .unwrap_or_else(|_| gpu.sysfs_device_path.clone());
    let sys_available = real_dev.is_dir();
    let parent_dir = real_dev.parent();
    let parent_class = parent_dir.and_then(|p| read_trimmed_sysfs(&p.join("class")));
    let parent_vendor = parent_dir
        .and_then(|p| read_trimmed_sysfs(&p.join("vendor")))
        .map(|v| normalize_pci_hex(&v));
    let on_pci_root_bus = parent_dir.is_some_and(|p| {
        parent_class.is_none()
            && p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.starts_with("pci"))
    });

    if vendor == "8086" {
        if bus == Some("00")
            || (sys_available && (on_pci_root_bus || has_integrated_root_link(&real_dev)))
        {
            return GpuKind::Integrated;
        }
        return GpuKind::Discrete;
    }

    if vendor == "1002" || matches!(driver.as_str(), "amdgpu" | "radeon") {
        // 1. Legacy APUs directly on root bus `00` (e.g. `0000:00:01.0`)
        if bus == Some("00") || (sys_available && on_pci_root_bus) {
            return GpuKind::Integrated;
        }

        if sys_available {
            // 2. Modern AMD Ryzen APUs sit on a non-`00` internal bus (`0000:c4:00.0`, `0000:08:00.0`,
            //    etc.) alongside `0x1022` SoC functions (PSP/CCP, USB xHCI, ACP, Azalia Audio)
            //    under an internal NBIO bridge (`0000:00:08.1` / `0000:00:07.1`).
            if let Some((ref domain, ref b, ref dev, _)) = parsed_bdf {
                let prefix = format!("{domain}:{b}:{dev}.");
                let self_bdf = gpu.pci_bdf.trim().to_ascii_lowercase();
                if has_amd_soc_sibling_function(&real_dev, &prefix, &self_bdf) {
                    return GpuKind::Integrated;
                }
            }
            if let Some(p) = parent_dir
                && is_amd_internal_nbio_bridge(p, parent_vendor.as_deref())
            {
                return GpuKind::Integrated;
            }
            if has_integrated_root_link(&real_dev) {
                return GpuKind::Integrated;
            }
            // 3. Explicit discrete hardware signals prevent misclassifying 2 GiB dGPUs or cards
            //    on high-RAM systems (`vram_total <= gtt_total`) as APUs.
            if has_amd_discrete_sysfs_markers(&real_dev, parent_vendor.as_deref()) {
                return GpuKind::Discrete;
            }
        }

        if is_known_amd_apu_device_id(&device) {
            return GpuKind::Integrated;
        }

        if sys_available
            && let Some(vram_total) = read_u64_sysfs(&real_dev.join("mem_info_vram_total"))
            && vram_total > 0
        {
            const TWO_GIB: u64 = 2 * 1024 * 1024 * 1024;
            if vram_total <= TWO_GIB {
                return GpuKind::Integrated;
            }
            if let Some(gtt_total) = read_u64_sysfs(&real_dev.join("mem_info_gtt_total"))
                && gtt_total > 0
                && vram_total <= gtt_total
                && matches!(parent_vendor.as_deref(), None | Some("1022"))
            {
                return GpuKind::Integrated;
            }
        }

        return GpuKind::Discrete;
    }

    if bus == Some("00") {
        GpuKind::Integrated
    } else {
        GpuKind::Discrete
    }
}

/// Convenience predicate returning `true` when `gpu` is classified as a discrete GPU.
pub fn is_discrete_gpu(gpu: &GpuDeviceInfo) -> bool {
    classify_gpu_kind(gpu) == GpuKind::Discrete
}

fn identify_gpu_model(vendor: &str, device: &str, driver: &str) -> String {
    match (vendor, device) {
        ("8086", "e20b") => "Intel Arc B580".into(),
        ("8086", "e20c") => "Intel Arc B570".into(),
        ("8086", "56a0") => "Intel Arc A770".into(),
        ("8086", "56a1") => "Intel Arc A750".into(),
        ("8086", "7d67" | "7d55" | "7d45") => "Intel Arrow Lake Graphics".into(),
        ("8086", _) if driver == "xe" => format!("Intel Arc Xe ({device})"),
        ("8086", _) => format!("Intel Graphics ({device})"),
        ("1002", _) => format!("AMD Radeon ({device})"),
        ("10de", _) => format!("NVIDIA GPU ({device})"),
        _ => format!("DRM GPU ({vendor}:{device})"),
    }
}

fn find_render_node(sysfs_device_path: &Path) -> Option<PathBuf> {
    let drm_dir = sysfs_device_path.join("drm");
    for entry in fs::read_dir(drm_dir).ok()?.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with("renderD") {
            let dev_node = PathBuf::from("/dev/dri").join(name);
            if dev_node.exists() {
                return Some(dev_node);
            }
        }
    }
    None
}

/// Guard checking `<device>/power/runtime_status` so suspended dGPUs are never woken by telemetry reads.
pub fn is_device_runtime_suspended(sysfs_device_path: &Path) -> bool {
    let Some(status) = read_trimmed_sysfs(&sysfs_device_path.join("power/runtime_status")) else {
        return false;
    };
    matches!(status.as_str(), "suspended" | "suspending")
}

fn parse_xe_power_profile(raw: &str) -> String {
    // `xe` formats active profile in brackets: `"[base]    power_saving"`
    raw.split_whitespace()
        .find(|tok| tok.starts_with('[') && tok.ends_with(']') && tok.len() >= 2)
        .map(|tok| tok[1..tok.len() - 1].to_string())
        .unwrap_or_else(|| raw.trim().to_string())
}

fn read_gpu_clocks_and_profile(gpu: &GpuDeviceInfo) -> (u32, u32, u32, Option<String>) {
    match gpu.driver.as_str() {
        "xe" => {
            let freq_dir = gpu.sysfs_device_path.join("tile0/gt0/freq0");
            let act = read_u64_sysfs(&freq_dir.join("act_freq"))
                .map_or(0, |v| u32::try_from(v).unwrap_or(u32::MAX));
            let cur = read_u64_sysfs(&freq_dir.join("cur_freq"))
                .map_or(0, |v| u32::try_from(v).unwrap_or(u32::MAX));
            let max = read_u64_sysfs(&freq_dir.join("rp0_freq"))
                .or_else(|| read_u64_sysfs(&freq_dir.join("max_freq")))
                .map_or(0, |v| u32::try_from(v).unwrap_or(u32::MAX));
            let profile = read_trimmed_sysfs(&freq_dir.join("power_profile"))
                .filter(|s| !s.is_empty())
                .map(|raw| parse_xe_power_profile(&raw));
            (act, cur, max, profile)
        }
        "i915" => {
            let gt_dir = gpu.sysfs_card_path.join("gt/gt0");
            let act = read_u64_sysfs(&gt_dir.join("rps_act_freq_mhz")).unwrap_or(0) as u32;
            let cur = read_u64_sysfs(&gt_dir.join("rps_cur_freq_mhz")).unwrap_or(0) as u32;
            let max = read_u64_sysfs(&gt_dir.join("rps_RP0_freq_mhz")).unwrap_or(0) as u32;
            (act, cur, max, None)
        }
        "amdgpu" => {
            let (dpm_cur, dpm_max) = fs::read_to_string(gpu.sysfs_device_path.join("pp_dpm_sclk"))
                .ok()
                .map(|raw| parse_amdgpu_pp_dpm_sclk(&raw))
                .unwrap_or((0, 0));
            let hwmon_cur = find_first_hwmon(&gpu.sysfs_device_path)
                .and_then(|hwmon| read_u64_sysfs(&hwmon.join("freq1_input")))
                .map(|hz| (hz / 1_000_000) as u32)
                .unwrap_or(0);
            let cur = if hwmon_cur > 0 { hwmon_cur } else { dpm_cur };
            (cur, cur, dpm_max, None)
        }
        _ => (0, 0, 0, None),
    }
}

/// Parse AMD `pp_dpm_sclk` table (`"0: 500Mhz"`, `"1: 2450Mhz *"`) into `(active_mhz, max_mhz)`.
fn parse_amdgpu_pp_dpm_sclk(raw: &str) -> (u32, u32) {
    let mut active_mhz = 0_u32;
    let mut max_mhz = 0_u32;
    for line in raw.lines() {
        let trimmed = line.trim();
        let is_active = trimmed.ends_with('*');
        let Some((_idx, rest)) = trimmed.split_once(':') else {
            continue;
        };
        let digits: String = rest
            .trim()
            .chars()
            .take_while(|c| c.is_ascii_digit())
            .collect();
        let Ok(mhz) = digits.parse::<u32>() else {
            continue;
        };
        if mhz > max_mhz {
            max_mhz = mhz;
        }
        if is_active {
            active_mhz = mhz;
        }
    }
    (active_mhz, max_mhz)
}

#[derive(Debug, Clone, Copy, Default, PartialEq)]
struct NvidiaSmiSample {
    busy_percent: f32,
    vram_total_bytes: u64,
    vram_used_bytes: u64,
    cur_freq_mhz: u32,
    max_freq_mhz: u32,
    power_watts: Option<f32>,
    power_cap_watts: Option<f32>,
    temp_c: Option<f32>,
}

fn parse_nvidia_smi_csv_line(line: &str) -> Option<NvidiaSmiSample> {
    let cols: Vec<&str> = line.split(',').map(str::trim).collect();
    if cols.len() < 8 {
        return None;
    }
    let parse_f32 = |s: &str| -> Option<f32> {
        let v = s.parse::<f32>().ok()?;
        v.is_finite().then_some(v)
    };
    let parse_u64_mib = |s: &str| -> u64 {
        s.parse::<u64>()
            .ok()
            .map_or(0, |mib| mib.saturating_mul(1024 * 1024))
    };
    let parse_u32 = |s: &str| -> u32 { s.parse::<u32>().unwrap_or(0) };

    Some(NvidiaSmiSample {
        busy_percent: parse_f32(cols[0]).unwrap_or(0.0).clamp(0.0, 100.0),
        vram_total_bytes: parse_u64_mib(cols[1]),
        vram_used_bytes: parse_u64_mib(cols[2]),
        cur_freq_mhz: parse_u32(cols[3]),
        max_freq_mhz: parse_u32(cols[4]),
        power_watts: parse_f32(cols[5]).filter(|&w| w >= 0.0),
        power_cap_watts: parse_f32(cols[6]).filter(|&w| w > 0.0),
        temp_c: parse_f32(cols[7]).filter(|t| (-40.0..=150.0).contains(t)),
    })
}

fn query_nvidia_smi_fallback(pci_bdf: &str) -> Option<NvidiaSmiSample> {
    if pci_bdf.is_empty()
        || !pci_bdf
            .bytes()
            .all(|b| b.is_ascii_hexdigit() || matches!(b, b':' | b'.'))
    {
        return None;
    }
    let mut cmd = std::process::Command::new("nvidia-smi");
    cmd.args([
        "--query-gpu=utilization.gpu,memory.total,memory.used,clocks.gr,clocks.max.gr,power.draw,power.limit,temperature.gpu",
        "--format=csv,noheader,nounits",
        "-i",
        pci_bdf,
    ])
    .env("LC_ALL", "C");
    let out = crate::polkit::run_command_output_bounded_sync(
        cmd,
        std::time::Duration::from_millis(800),
        8192,
        "nvidia-smi",
    )
    .ok()?;
    if !out.status.success() {
        return None;
    }
    let stdout = String::from_utf8_lossy(&out.stdout);
    stdout.lines().find_map(parse_nvidia_smi_csv_line)
}

fn find_first_hwmon(sysfs_device_path: &Path) -> Option<PathBuf> {
    let hwmon_root = sysfs_device_path.join("hwmon");
    let mut dirs: Vec<PathBuf> = fs::read_dir(hwmon_root)
        .ok()?
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_dir())
        .collect();
    dirs.sort();
    dirs.into_iter().next()
}

fn read_gpu_hwmon_temps(hwmon: &Path) -> (Option<f32>, Option<f32>) {
    let mut pkg_temp = None;
    let mut vram_temp = None;

    for idx in 1..=20 {
        let Some(mc) = read_i64_sysfs(&hwmon.join(format!("temp{idx}_input"))) else {
            continue;
        };
        let celsius = mc as f32 / 1000.0;
        if !celsius.is_finite() || !(-50.0..=250.0).contains(&celsius) {
            continue;
        }
        let label = read_trimmed_sysfs(&hwmon.join(format!("temp{idx}_label")))
            .unwrap_or_default()
            .to_ascii_lowercase();
        match label.as_str() {
            "pkg" | "edge" | "gt" => pkg_temp = Some(celsius),
            // Prefer `pkg`/`edge`/`gt` over `junction` regardless of hwmon index enumeration order.
            "junction" => {
                pkg_temp.get_or_insert(celsius);
            }
            "vram" | "mem" => vram_temp = Some(celsius),
            l if l.starts_with("vram_ch_") => {
                vram_temp.get_or_insert(celsius);
            }
            _ => {
                if (idx == 2 || idx == 1) && pkg_temp.is_none() {
                    pkg_temp = Some(celsius);
                } else if idx == 3 && vram_temp.is_none() {
                    vram_temp = Some(celsius);
                }
            }
        }
    }

    (pkg_temp, vram_temp)
}

fn read_gpu_max_fan_rpm(hwmon: &Path) -> Option<u32> {
    let mut max_rpm: Option<u32> = None;
    for idx in 1..=4 {
        if let Some(rpm) = read_u64_sysfs(&hwmon.join(format!("fan{idx}_input"))) {
            let val = rpm as u32;
            max_rpm = Some(max_rpm.map_or(val, |prev| prev.max(val)));
        }
    }
    max_rpm
}

/// Fast `/proc/<pid>/fdinfo/*` DRM cycle scanner using `read_link("/proc/<pid>/fd/<fd>")`
/// to touch ONLY `/dev/dri/*` descriptors, skipping kernel threads and reusing scratch buffers.
fn scan_drm_fdinfo_by_pdev(active_gpus: &[GpuDeviceInfo]) -> HashMap<String, DrmFdinfoSnapshot> {
    use std::io::Read;

    let mut target_nodes: HashSet<PathBuf> = HashSet::new();
    let mut target_pdevs: HashSet<String> = HashSet::new();
    for gpu in active_gpus {
        target_pdevs.insert(gpu.pci_bdf.clone());
        target_nodes.insert(PathBuf::from("/dev/dri").join(&gpu.card_name));
        if let Some(ref render) = gpu.render_node {
            target_nodes.insert(render.clone());
        }
    }

    let mut out: HashMap<String, DrmFdinfoSnapshot> = HashMap::new();
    let Ok(proc_entries) = fs::read_dir("/proc") else {
        return out;
    };

    let mut cmdline_probe = [0_u8; 1];
    let mut fdinfo_buf = String::with_capacity(1024);
    let mut scratch_path = PathBuf::with_capacity(64);

    for proc_entry in proc_entries.flatten() {
        let pid_os = proc_entry.file_name();
        let Some(pid_str) = pid_os.to_str() else {
            continue;
        };
        if !pid_str.bytes().all(|b| b.is_ascii_digit()) {
            continue;
        }

        let proc_path = proc_entry.path();
        // Skip kernel threads / zombies (0-byte `/proc/<pid>/cmdline` or unreadable exe) early.
        scratch_path.clear();
        scratch_path.push(&proc_path);
        scratch_path.push("cmdline");
        let is_user_proc = fs::File::open(&scratch_path)
            .and_then(|mut f| f.read(&mut cmdline_probe))
            .is_ok_and(|n| n > 0);
        if !is_user_proc {
            continue;
        }

        scratch_path.clear();
        scratch_path.push(&proc_path);
        scratch_path.push("fd");
        let Ok(fds) = fs::read_dir(&scratch_path) else {
            continue;
        };

        for fd_entry in fds.flatten() {
            let Ok(link_target) = fs::read_link(fd_entry.path()) else {
                continue;
            };
            if !target_nodes.contains(&link_target) {
                continue;
            }

            scratch_path.clear();
            scratch_path.push(&proc_path);
            scratch_path.push("fdinfo");
            scratch_path.push(fd_entry.file_name());
            fdinfo_buf.clear();
            if let Ok(mut f) = fs::File::open(&scratch_path)
                && f.read_to_string(&mut fdinfo_buf).is_ok()
            {
                parse_single_drm_fdinfo(&fdinfo_buf, &target_pdevs, &mut out);
            }
        }
    }

    out
}

fn parse_single_drm_fdinfo(
    content: &str,
    target_pdevs: &HashSet<String>,
    out: &mut HashMap<String, DrmFdinfoSnapshot>,
) {
    let mut pdev: Option<&str> = None;
    let mut client_id: Option<u64> = None;
    let mut cycles = [0_u64; 5];
    let mut total_cycles = [0_u64; 5];
    let mut engine_ns = [0_u64; 5];
    let mut has_cycles = false;
    let mut has_engine_ns = false;

    for line in content.lines() {
        let Some((key, raw_val)) = line.split_once(':') else {
            continue;
        };
        let val = raw_val.trim();
        match key.trim() {
            "drm-pdev" => pdev = Some(val),
            "drm-client-id" => client_id = val.parse().ok(),
            k if k.starts_with("drm-cycles-") => {
                let eng = &k["drm-cycles-".len()..];
                if let Some(idx) = ENGINE_KEYS.iter().position(|&e| e == eng)
                    && let Ok(v) = val.parse::<u64>()
                {
                    cycles[idx] = v;
                    has_cycles = true;
                }
            }
            k if k.starts_with("drm-total-cycles-") => {
                let eng = &k["drm-total-cycles-".len()..];
                if let Some(idx) = ENGINE_KEYS.iter().position(|&e| e == eng)
                    && let Ok(v) = val.parse::<u64>()
                {
                    total_cycles[idx] = v;
                }
            }
            k if k.starts_with("drm-engine-") => {
                // AMD `amdgpu` emits `drm-engine-gfx: 12345 ns` (monotonic nanoseconds).
                let eng = &k["drm-engine-".len()..];
                let idx = match eng {
                    "gfx" | "rcs" => Some(0),
                    "dec" | "dec-unified" | "vcs" => Some(1),
                    "enc" | "enc-ll" | "vecs" => Some(2),
                    "dma" | "bcs" => Some(3),
                    "compute" | "ccs" => Some(4),
                    _ => None,
                };
                let num_tok = val.split_whitespace().next().unwrap_or("");
                if let Some(i) = idx
                    && let Ok(v) = num_tok.parse::<u64>()
                {
                    engine_ns[i] = v;
                    has_engine_ns = true;
                }
            }
            _ => {}
        }
    }

    let (Some(pdev_str), Some(cid)) = (pdev, client_id) else {
        return;
    };
    if (!has_cycles && !has_engine_ns) || !target_pdevs.contains(pdev_str) {
        return;
    }

    let snap = out.entry(pdev_str.to_string()).or_default();
    if has_cycles {
        snap.client_cycles.entry(cid).or_insert(cycles);
        for (dst, &src) in snap.total_cycles.iter_mut().zip(total_cycles.iter()) {
            if src > *dst {
                *dst = src;
            }
        }
    }
    if has_engine_ns {
        snap.client_engine_ns.entry(cid).or_insert(engine_ns);
    }
}

fn compute_fdinfo_engine_utilization(
    prev: &DrmFdinfoSnapshot,
    cur: &DrmFdinfoSnapshot,
) -> GpuEngineUtilization {
    let mut pcts = [0.0_f32; 5];
    let dt_ns = match (prev.sample_at, cur.sample_at) {
        (Some(t0), Some(t1)) => t1.saturating_duration_since(t0).as_nanos() as u64,
        _ => 0,
    };

    for (eng_idx, out_pct) in pcts.iter_mut().enumerate() {
        let dtot = cur.total_cycles[eng_idx].saturating_sub(prev.total_cycles[eng_idx]);
        if dtot > 0 {
            let mut active_delta = 0_u64;
            for (cid, cur_arr) in &cur.client_cycles {
                if let Some(prev_arr) = prev.client_cycles.get(cid)
                    && cur_arr[eng_idx] >= prev_arr[eng_idx]
                {
                    active_delta =
                        active_delta.saturating_add(cur_arr[eng_idx] - prev_arr[eng_idx]);
                }
            }
            *out_pct = ((active_delta as f64 / dtot as f64) * 100.0).clamp(0.0, 100.0) as f32;
        } else if dt_ns > 0 && !cur.client_engine_ns.is_empty() {
            let mut active_ns = 0_u64;
            for (cid, cur_arr) in &cur.client_engine_ns {
                if let Some(prev_arr) = prev.client_engine_ns.get(cid)
                    && cur_arr[eng_idx] >= prev_arr[eng_idx]
                {
                    active_ns = active_ns.saturating_add(cur_arr[eng_idx] - prev_arr[eng_idx]);
                }
            }
            *out_pct = ((active_ns as f64 / dt_ns as f64) * 100.0).clamp(0.0, 100.0) as f32;
        }
    }

    GpuEngineUtilization {
        render_3d_percent: pcts[0],
        video_decode_percent: pcts[1],
        video_enhance_percent: pcts[2],
        copy_percent: pcts[3],
        compute_percent: pcts[4],
    }
}

fn read_proc_stat_ticks() -> io::Result<(CpuTicks, Vec<CpuTicks>)> {
    let stat = fs::read_to_string("/proc/stat")?;
    let mut agg = CpuTicks::default();
    let mut cores = Vec::new();

    for line in stat.lines() {
        if let Some(rest) = line.strip_prefix("cpu") {
            if rest.starts_with(' ') {
                agg = parse_cpu_stat_fields(rest);
            } else if rest.as_bytes().first().is_some_and(u8::is_ascii_digit)
                && let Some((_core_id, fields)) = rest.split_once(' ')
            {
                cores.push(parse_cpu_stat_fields(fields));
            }
        }
    }

    Ok((agg, cores))
}

fn parse_cpu_stat_fields(fields: &str) -> CpuTicks {
    let nums: Vec<u64> = fields
        .split_whitespace()
        .take(10)
        .filter_map(|v| v.parse::<u64>().ok())
        .collect();
    // user, nice, system, idle, iowait, irq, softirq, steal
    let total: u64 = nums.iter().take(8).sum();
    let idle = nums.get(3).copied().unwrap_or(0) + nums.get(4).copied().unwrap_or(0);
    CpuTicks {
        active: total.saturating_sub(idle),
        total,
    }
}

fn compute_cpu_delta_pct(prev: CpuTicks, cur: CpuTicks) -> f32 {
    let d_total = cur.total.saturating_sub(prev.total);
    if d_total == 0 {
        return 0.0;
    }
    let d_active = cur.active.saturating_sub(prev.active);
    ((d_active as f64 / d_total as f64) * 100.0).clamp(0.0, 100.0) as f32
}

fn discover_cpu_freq_paths() -> Vec<PathBuf> {
    let Ok(entries) = fs::read_dir("/sys/devices/system/cpu") else {
        return Vec::new();
    };
    let mut paths = Vec::new();
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(s) = name.to_str() else {
            continue;
        };
        if let Some(rest) = s.strip_prefix("cpu")
            && !rest.is_empty()
            && rest.bytes().all(|b| b.is_ascii_digit())
        {
            let p = entry.path().join("cpufreq/scaling_cur_freq");
            if p.is_file() {
                paths.push(p);
            }
        }
    }
    paths
}

fn sample_average_cpu_freq_from_paths(paths: &[PathBuf]) -> Option<u32> {
    let mut sum_khz = 0_u64;
    let mut count = 0_u64;
    for path in paths {
        if let Some(khz) = read_u64_sysfs(path) {
            sum_khz += khz;
            count += 1;
        }
    }
    sum_khz
        .checked_div(count)
        .map(|avg_khz| (avg_khz / 1000) as u32)
}

fn discover_cpu_package_temp_path() -> Option<PathBuf> {
    let entries = fs::read_dir("/sys/class/hwmon").ok()?;
    let mut best: Option<(u8, PathBuf)> = None;
    for entry in entries.flatten() {
        let dir = entry.path();
        let Some(name) = read_trimmed_sysfs(&dir.join("name")) else {
            continue;
        };
        let rank = match name.as_str() {
            "coretemp" | "k10temp" | "zenpower" => 0,
            "cpu_thermal" => 1,
            "acpitz" => 2,
            _ => continue,
        };
        let input = dir.join("temp1_input");
        if input.is_file()
            && best.as_ref().is_none_or(|(best_rank, _)| rank < *best_rank)
        {
            best = Some((rank, input));
            if rank == 0 {
                break;
            }
        }
    }
    best.map(|(_, p)| p)
}

fn sample_cpu_package_temp_c() -> Option<f32> {
    discover_cpu_package_temp_path()
        .as_deref()
        .and_then(read_i64_sysfs)
        .map(|mc| mc as f32 / 1000.0)
}

/// Parse `/proc/meminfo` text safely with saturated byte conversions and zero-division guards.
pub fn parse_meminfo_str(text: &str) -> MemoryTelemetry {
    let mut mem_total_kib = 0_u64;
    let mut mem_avail_kib = 0_u64;
    let mut swap_total_kib = 0_u64;
    let mut swap_free_kib = 0_u64;

    for line in text.lines() {
        let mut parts = line.split_whitespace();
        let Some(key) = parts.next() else {
            continue;
        };
        let Some(val) = parts.next().and_then(|v| v.parse::<u64>().ok()) else {
            continue;
        };
        match key {
            "MemTotal:" => mem_total_kib = val,
            "MemAvailable:" => mem_avail_kib = val,
            "SwapTotal:" => swap_total_kib = val,
            "SwapFree:" => swap_free_kib = val,
            _ => {}
        }
    }

    let total_bytes = mem_total_kib.saturating_mul(1024);
    let available_bytes = mem_avail_kib.min(mem_total_kib).saturating_mul(1024);
    let used_bytes = total_bytes.saturating_sub(available_bytes);
    let usage_percent = if total_bytes > 0 {
        ((used_bytes as f64 / total_bytes as f64) * 100.0).clamp(0.0, 100.0) as f32
    } else {
        0.0
    };

    let swap_total_bytes = swap_total_kib.saturating_mul(1024);
    let swap_free_bytes = swap_free_kib.min(swap_total_kib).saturating_mul(1024);
    let swap_used_bytes = swap_total_bytes.saturating_sub(swap_free_bytes);
    let swap_usage_percent = if swap_total_bytes > 0 {
        ((swap_used_bytes as f64 / swap_total_bytes as f64) * 100.0).clamp(0.0, 100.0) as f32
    } else {
        0.0
    };

    MemoryTelemetry {
        total_bytes,
        available_bytes,
        used_bytes,
        usage_percent,
        swap_total_bytes,
        swap_free_bytes,
        swap_used_bytes,
        swap_usage_percent,
    }
}

/// Sample `/proc/meminfo` RAM and Swap usage without spawning subprocesses.
pub fn sample_memory() -> io::Result<MemoryTelemetry> {
    let text = fs::read_to_string("/proc/meminfo")?;
    Ok(parse_meminfo_str(&text))
}

/// Query filesystem capacity via direct POSIX `libc::statvfs`.
pub fn sample_disk_statvfs(mount_point: impl AsRef<Path>) -> io::Result<DiskTelemetry> {
    let path = mount_point.as_ref();
    let c_path = CString::new(path.as_os_str().as_bytes())
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "NUL byte in mount path"))?;

    let mut stat: libc::statvfs = unsafe { std::mem::zeroed() };
    // SAFETY: `c_path` is a valid NUL-terminated string and `stat` is writable `libc::statvfs`.
    let rc = unsafe { libc::statvfs(c_path.as_ptr(), &raw mut stat) };
    if rc != 0 {
        return Err(io::Error::last_os_error());
    }

    let frsize = if stat.f_frsize > 0 {
        stat.f_frsize as u64
    } else {
        stat.f_bsize as u64
    };
    let total_bytes = (stat.f_blocks as u64).saturating_mul(frsize);
    let available_bytes = (stat.f_bavail as u64).saturating_mul(frsize);
    let free_all_bytes = (stat.f_bfree as u64).saturating_mul(frsize);
    let used_bytes = total_bytes.saturating_sub(free_all_bytes);
    let usage_percent = if total_bytes > 0 {
        ((used_bytes as f64 / total_bytes as f64) * 100.0).clamp(0.0, 100.0) as f32
    } else {
        0.0
    };

    Ok(DiskTelemetry {
        mount_point: path.to_path_buf(),
        device: String::new(),
        fs_type: String::new(),
        total_bytes,
        available_bytes,
        used_bytes,
        usage_percent,
    })
}

fn is_distinct_mount(a: &Path, b: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    let (Ok(ma), Ok(mb)) = (fs::metadata(a), fs::metadata(b)) else {
        return false;
    };
    ma.dev() != mb.dev()
}

/// Sample only NVMe hwmon temperature sensors without running a full `/proc/<pid>/fd` GPU scan.
pub(crate) fn sample_nvme_thermals_only() -> Vec<ThermalSensor> {
    sample_hwmon_thermals_matching(&["nvme"])
}

fn sample_nvme_and_dimm_thermals() -> Vec<ThermalSensor> {
    sample_hwmon_thermals_matching(&["nvme", "spd5118", "jc42"])
}

fn sample_hwmon_thermals_matching(subsystems: &[&str]) -> Vec<ThermalSensor> {
    let Ok(entries) = fs::read_dir("/sys/class/hwmon") else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for entry in entries.flatten() {
        let dir = entry.path();
        let Some(name) = read_trimmed_sysfs(&dir.join("name")) else {
            continue;
        };
        if !subsystems.contains(&name.as_str()) {
            continue;
        }
        if let Some(mc) = read_i64_sysfs(&dir.join("temp1_input")) {
            let hwmon_id = entry.file_name().to_string_lossy().into_owned();
            let sub_label = read_trimmed_sysfs(&dir.join("temp1_label"))
                .unwrap_or_else(|| hwmon_id.clone());
            let device_model = read_trimmed_sysfs(&dir.join("device/model"));
            let label = match device_model {
                Some(model) if !model.is_empty() => format!("{model} ({sub_label})"),
                _ => format!("{name}:{hwmon_id} ({sub_label})"),
            };
            out.push(ThermalSensor {
                subsystem: name,
                label,
                temp_c: mc as f32 / 1000.0,
            });
        }
    }
    out.sort_by(|a, b| a.label.cmp(&b.label));
    out
}

fn read_default_route_interface() -> Option<String> {
    let raw = fs::read_to_string("/proc/net/route").ok()?;
    for line in raw.lines().skip(1) {
        let mut cols = line.split_whitespace();
        let iface = cols.next()?;
        let dest = cols.next()?;
        if dest == "00000000" && iface != "lo" {
            return Some(iface.to_string());
        }
    }
    None
}

fn read_primary_net_bytes() -> Option<(String, u64, u64)> {
    let raw = fs::read_to_string("/proc/net/dev").ok()?;
    let default_iface = read_default_route_interface();
    let mut fallback: Option<(String, u64, u64)> = None;

    for line in raw.lines().skip(2) {
        let Some((iface_raw, stats)) = line.split_once(':') else {
            continue;
        };
        let iface = iface_raw.trim();
        if iface.is_empty() || iface == "lo" {
            continue;
        }
        let mut cols = stats.split_whitespace();
        let Some(rx_bytes) = cols.next().and_then(|s| s.parse::<u64>().ok()) else {
            continue;
        };
        // Skip 7 RX columns to reach TX bytes (column index 8).
        let Some(tx_bytes) = cols.nth(7).and_then(|s| s.parse::<u64>().ok()) else {
            continue;
        };

        if default_iface.as_deref() == Some(iface) {
            return Some((iface.to_string(), rx_bytes, tx_bytes));
        }
        let is_virtual = iface.starts_with("docker")
            || iface.starts_with("br-")
            || iface.starts_with("veth")
            || iface.starts_with("virbr");
        if !is_virtual {
            let total = rx_bytes.saturating_add(tx_bytes);
            let replace = fallback
                .as_ref()
                .is_none_or(|(_, prx, ptx)| total > prx.saturating_add(*ptx));
            if replace {
                fallback = Some((iface.to_string(), rx_bytes, tx_bytes));
            }
        }
    }
    fallback
}

fn read_primary_ipv4(preferred_iface: Option<&str>) -> Option<String> {
    let mut ifaddrs: *mut libc::ifaddrs = std::ptr::null_mut();
    // SAFETY: `getifaddrs` writes a valid linked list head into `ifaddrs` and returns 0 on success.
    if unsafe { libc::getifaddrs(&mut ifaddrs) } != 0 || ifaddrs.is_null() {
        return None;
    }

    let mut fallback_ip: Option<String> = None;
    let mut preferred_ip: Option<String> = None;
    let mut cur = ifaddrs;

    while !cur.is_null() {
        // SAFETY: `cur` is a valid non-null node from `getifaddrs`.
        let ifa = unsafe { &*cur };
        cur = ifa.ifa_next;

        if ifa.ifa_addr.is_null() || ifa.ifa_name.is_null() {
            continue;
        }
        let flags = ifa.ifa_flags as i32;
        if (flags & libc::IFF_UP) == 0 || (flags & libc::IFF_LOOPBACK) != 0 {
            continue;
        }
        // SAFETY: `ifa_addr` is non-null; reading `sa_family` is always valid.
        let family = unsafe { (*ifa.ifa_addr).sa_family as i32 };
        if family != libc::AF_INET {
            continue;
        }
        // SAFETY: `ifa_name` is a NUL-terminated C string from `getifaddrs`.
        let name = unsafe { std::ffi::CStr::from_ptr(ifa.ifa_name) }
            .to_string_lossy()
            .into_owned();
        // SAFETY: `sa_family == AF_INET`, so `ifa_addr` points to a `sockaddr_in`.
        let sin = unsafe { &*(ifa.ifa_addr as *const libc::sockaddr_in) };
        let ip = std::net::Ipv4Addr::from(u32::from_be(sin.sin_addr.s_addr)).to_string();

        if preferred_iface == Some(name.as_str()) {
            preferred_ip = Some(ip);
            break;
        }
        let is_virtual = name.starts_with("docker")
            || name.starts_with("br-")
            || name.starts_with("veth")
            || name.starts_with("virbr");
        if !is_virtual && fallback_ip.is_none() {
            fallback_ip = Some(ip);
        }
    }

    // SAFETY: `ifaddrs` was allocated by `getifaddrs`.
    unsafe { libc::freeifaddrs(ifaddrs) };
    preferred_ip.or(fallback_ip)
}

fn read_trimmed_sysfs(path: &Path) -> Option<String> {
    fs::read_to_string(path).ok().map(|s| s.trim().to_string())
}

fn read_u64_sysfs(path: &Path) -> Option<u64> {
    read_trimmed_sysfs(path)?.parse().ok()
}

fn read_i64_sysfs(path: &Path) -> Option<i64> {
    read_trimmed_sysfs(path)?.parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::thread;
    use std::time::Duration;

    #[test]
    fn live_host_cpu_ram_nvme_and_arc_b580_xe_telemetry_work_zero_spawn() {
        let mut monitor = HardwareMonitor::new();
        thread::sleep(Duration::from_millis(25));
        let snap = monitor.sample().expect("sample live hardware telemetry");

        // CPU checks (generic across physical hosts and cpufreq-less VMs/containers)
        assert!(snap.cpu.usage_percent >= 0.0 && snap.cpu.usage_percent <= 100.0);
        assert!(!snap.cpu.per_core_percent.is_empty());
        let host_has_cpufreq = Path::new("/sys/devices/system/cpu/cpu0/cpufreq/cpuinfo_max_freq")
            .is_file()
            || Path::new("/sys/devices/system/cpu/cpu0/cpufreq/scaling_max_freq").is_file();
        if host_has_cpufreq {
            assert!(snap.cpu.max_freq_mhz > 0);
        }
        assert!(
            snap.cpu
                .package_temp_c
                .is_none_or(|t| t > 5.0 && t < 115.0)
        );

        // RAM & root disk statvfs
        assert!(snap.memory.total_bytes > 1_000_000_000);
        assert!(snap.memory.used_bytes > 0);
        assert!(!snap.disks.is_empty());
        assert!(snap.disks[0].total_bytes > 1_000_000_000);

        // Generic `xe` GPU invariants (works on Xe iGPUs, Arc A380, B580, etc. — no SKU-specific floors).
        if let Some(xe_gpu) = snap.gpus.iter().find(|g| g.info.driver == "xe")
            && !xe_gpu.runtime_suspended
        {
            assert!(
                xe_gpu.vram_total_bytes > 0,
                "expected active xe GPU to report usable VRAM > 0 via DRM_IOCTL_XE_DEVICE_QUERY"
            );
            assert!(
                xe_gpu.vram_used_bytes <= xe_gpu.vram_total_bytes,
                "unexpected xe VRAM used bytes: {} > {}",
                xe_gpu.vram_used_bytes,
                xe_gpu.vram_total_bytes
            );
            assert!(xe_gpu.max_freq_mhz > 0);
            assert!(xe_gpu.busy_percent >= 0.0 && xe_gpu.busy_percent <= 100.0);
            assert!(xe_gpu.pkg_temp_c.is_none_or(|t| t > 5.0 && t < 115.0));
            assert!(xe_gpu.power_watts.is_none_or(|w| (0.0..600.0).contains(&w)));
        }
    }

    #[test]
    fn xe_sysfs_fdinfo_and_proc_meminfo_edge_cases_work() {
        let tmp = std::env::temp_dir().join(format!("niridesk-hw-edge-{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        let freq_dir = tmp.join("tile0/gt0/freq0");
        let hwmon_dir = tmp.join("hwmon/hwmon9");
        fs::create_dir_all(&freq_dir).unwrap();
        fs::create_dir_all(&hwmon_dir).unwrap();

        fs::write(freq_dir.join("act_freq"), "2650\n").unwrap();
        fs::write(freq_dir.join("cur_freq"), "2400\n").unwrap();
        fs::write(freq_dir.join("rp0_freq"), "2850\n").unwrap();
        fs::write(freq_dir.join("power_profile"), "base  [compute]  power_saving\n").unwrap();

        // Populate valid pkg/vram temps + corrupt/bogus temp sensors
        fs::write(hwmon_dir.join("temp1_label"), "pkg\n").unwrap();
        fs::write(hwmon_dir.join("temp1_input"), "54000\n").unwrap();
        fs::write(hwmon_dir.join("temp2_label"), "vram\n").unwrap();
        fs::write(hwmon_dir.join("temp2_input"), "62000\n").unwrap();
        fs::write(hwmon_dir.join("temp3_label"), "bogus\n").unwrap();
        fs::write(hwmon_dir.join("temp3_input"), "999999999\n").unwrap();
        fs::write(hwmon_dir.join("fan1_input"), "1350\n").unwrap();

        let gpu = GpuDeviceInfo {
            card_name: "card1".into(),
            driver: "xe".into(),
            pci_bdf: "0000:0a:00.0".into(),
            vendor_id: "0x8086".into(),
            device_id: "0xe20b".into(),
            model_name: "Intel Arc B580".into(),
            has_connected_display: true,
            sysfs_device_path: tmp.clone(),
            sysfs_card_path: tmp.clone(),
            render_node: None,
        };
        let (act, cur, max, profile) = read_gpu_clocks_and_profile(&gpu);
        assert_eq!((act, cur, max), (2650, 2400, 2850));
        assert_eq!(profile.as_deref(), Some("compute"));

        let (pkg_t, vram_t) = read_gpu_hwmon_temps(&hwmon_dir);
        assert_eq!(pkg_t, Some(54.0));
        assert_eq!(vram_t, Some(62.0));
        assert_eq!(read_gpu_max_fan_rpm(&hwmon_dir), Some(1350));

        // `/proc/<pid>/fdinfo` wraparound + engine clamping
        let mut pdevs = HashSet::new();
        pdevs.insert("0000:0a:00.0".to_string());
        let mut prev_map = HashMap::new();
        let mut cur_map = HashMap::new();
        parse_single_drm_fdinfo(
            "drm-driver:\txe\ndrm-pdev:\t0000:0a:00.0\ndrm-client-id:\t7\ndrm-cycles-rcs:\t1000\ndrm-total-cycles-rcs:\t2000\n",
            &pdevs,
            &mut prev_map,
        );
        parse_single_drm_fdinfo(
            "drm-driver:\txe\ndrm-pdev:\t0000:0a:00.0\ndrm-client-id:\t7\ndrm-cycles-rcs:\t5000\ndrm-total-cycles-rcs:\t3000\n",
            &pdevs,
            &mut cur_map,
        );
        let util = compute_fdinfo_engine_utilization(&prev_map["0000:0a:00.0"], &cur_map["0000:0a:00.0"]);
        assert_eq!(util.render_3d_percent, 100.0);

        // AMD `amdgpu` `drm-engine-*` ns delta, `pp_dpm_sclk` max clock, and `nvidia-smi` CSV fallback parser
        let mut amd_prev = HashMap::new();
        let mut amd_cur = HashMap::new();
        parse_single_drm_fdinfo(
            "drm-driver:\tamdgpu\ndrm-pdev:\t0000:0a:00.0\ndrm-client-id:\t9\ndrm-engine-gfx:\t100000000 ns\ndrm-engine-dec:\t0 ns\n",
            &pdevs,
            &mut amd_prev,
        );
        parse_single_drm_fdinfo(
            "drm-driver:\tamdgpu\ndrm-pdev:\t0000:0a:00.0\ndrm-client-id:\t9\ndrm-engine-gfx:\t600000000 ns\ndrm-engine-dec:\t250000000 ns\n",
            &pdevs,
            &mut amd_cur,
        );
        let t0 = Instant::now();
        let t1 = t0 + std::time::Duration::from_secs(1);
        let p_snap = amd_prev.get_mut("0000:0a:00.0").unwrap();
        p_snap.sample_at = Some(t0);
        let c_snap = amd_cur.get_mut("0000:0a:00.0").unwrap();
        c_snap.sample_at = Some(t1);
        let amd_util = compute_fdinfo_engine_utilization(p_snap, c_snap);
        assert!((amd_util.render_3d_percent - 50.0).abs() < 0.1);
        assert!((amd_util.video_decode_percent - 25.0).abs() < 0.1);

        assert_eq!(
            parse_amdgpu_pp_dpm_sclk("0: 500Mhz\n1: 1850Mhz *\n2: 2650Mhz\n"),
            (1850, 2650)
        );
        let nv = parse_nvidia_smi_csv_line("42, 8192, 2048, 1800, 2520, 115.5, 220.0, 58").unwrap();
        assert_eq!(nv.busy_percent, 42.0);
        assert_eq!(nv.vram_total_bytes, 8192 * 1024 * 1024);
        assert_eq!(nv.vram_used_bytes, 2048 * 1024 * 1024);
        assert_eq!((nv.cur_freq_mhz, nv.max_freq_mhz), (1800, 2520));
        assert_eq!(nv.power_watts, Some(115.5));
        assert_eq!(nv.power_cap_watts, Some(220.0));
        assert_eq!(nv.temp_c, Some(58.0));
        let nv_na = parse_nvidia_smi_csv_line("0, 4096, 100, [N/A], [N/A], [N/A], [Not Supported], 40").unwrap();
        assert_eq!((nv_na.cur_freq_mhz, nv_na.power_watts, nv_na.power_cap_watts), (0, None, None));

        // `/proc/meminfo` edge cases: empty, MemAvailable > MemTotal, u64 saturation
        let empty_mem = parse_meminfo_str("");
        assert_eq!(empty_mem.total_bytes, 0);
        assert_eq!(empty_mem.usage_percent, 0.0);

        let clamped_mem = parse_meminfo_str(
            "MemTotal: 1000 kB\nMemAvailable: 2000 kB\nSwapTotal: 18446744073709551615 kB\nSwapFree: 0 kB\n",
        );
        assert_eq!(clamped_mem.used_bytes, 0);
        assert_eq!(clamped_mem.swap_total_bytes, u64::MAX);

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn live_host_arc_b580_xe_hwmon_and_i915_sysfs_layout_match_parser() {
        let tmp = std::env::temp_dir().join(format!(
            "niridesk-hw-live-xe-i915-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&tmp);

        // Exact captured Intel Arc B580 (`xe`, 0x8086:0xe20b) sysfs hierarchy on linux-zen
        let xe_dev = tmp.join("card0/device");
        let xe_freq = xe_dev.join("tile0/gt0/freq0");
        let xe_hwmon = xe_dev.join("hwmon/hwmon5");
        fs::create_dir_all(&xe_freq).unwrap();
        fs::create_dir_all(&xe_hwmon).unwrap();

        fs::write(xe_freq.join("act_freq"), "0\n").unwrap();
        fs::write(xe_freq.join("cur_freq"), "1200\n").unwrap();
        fs::write(xe_freq.join("rp0_freq"), "2850\n").unwrap();
        fs::write(xe_freq.join("power_profile"), "[base]    power_saving\n").unwrap();
        fs::write(xe_hwmon.join("name"), "xe\n").unwrap();
        fs::write(xe_hwmon.join("power1_cap"), "190000000\n").unwrap();
        fs::write(xe_hwmon.join("fan1_input"), "0\n").unwrap();
        fs::write(xe_hwmon.join("fan2_input"), "0\n").unwrap();
        fs::write(xe_hwmon.join("temp2_label"), "pkg\n").unwrap();
        fs::write(xe_hwmon.join("temp2_input"), "36000\n").unwrap();
        fs::write(xe_hwmon.join("temp3_label"), "vram\n").unwrap();
        fs::write(xe_hwmon.join("temp3_input"), "38000\n").unwrap();
        fs::write(xe_hwmon.join("temp4_label"), "mctrl\n").unwrap();
        fs::write(xe_hwmon.join("temp4_input"), "37000\n").unwrap();
        fs::write(xe_hwmon.join("temp5_label"), "pcie\n").unwrap();
        fs::write(xe_hwmon.join("temp5_input"), "40000\n").unwrap();
        fs::write(xe_hwmon.join("temp17_label"), "vram_ch_11\n").unwrap();
        fs::write(xe_hwmon.join("temp17_input"), "36000\n").unwrap();

        let xe_gpu = GpuDeviceInfo {
            card_name: "card0".into(),
            sysfs_card_path: tmp.join("card0"),
            sysfs_device_path: xe_dev,
            render_node: None,
            pci_bdf: "0000:0a:00.0".into(),
            vendor_id: "8086".into(),
            device_id: "e20b".into(),
            driver: "xe".into(),
            model_name: identify_gpu_model("8086", "e20b", "xe"),
            has_connected_display: true,
        };
        assert_eq!(xe_gpu.model_name, "Intel Arc B580");
        let (act, cur, max, profile) = read_gpu_clocks_and_profile(&xe_gpu);
        assert_eq!((act, cur, max), (0, 1200, 2850));
        assert_eq!(profile.as_deref(), Some("base"));
        let (pkg_c, vram_c) = read_gpu_hwmon_temps(&xe_hwmon);
        assert_eq!(pkg_c, Some(36.0));
        assert_eq!(vram_c, Some(38.0));
        assert_eq!(read_gpu_max_fan_rpm(&xe_hwmon), Some(0));

        // Exact captured Arrow Lake iGPU (`i915`, 0x8086:0x7d67) sysfs hierarchy
        let i915_card = tmp.join("card1");
        let i915_gt = i915_card.join("gt/gt0");
        fs::create_dir_all(&i915_gt).unwrap();
        fs::write(i915_gt.join("rps_act_freq_mhz"), "0\n").unwrap();
        fs::write(i915_gt.join("rps_cur_freq_mhz"), "550\n").unwrap();
        fs::write(i915_gt.join("rps_RP0_freq_mhz"), "2000\n").unwrap();
        let i915_gpu = GpuDeviceInfo {
            card_name: "card1".into(),
            sysfs_card_path: i915_card,
            sysfs_device_path: tmp.join("card1/device"),
            render_node: None,
            pci_bdf: "0000:00:02.0".into(),
            vendor_id: "8086".into(),
            device_id: "7d67".into(),
            driver: "i915".into(),
            model_name: identify_gpu_model("8086", "7d67", "i915"),
            has_connected_display: false,
        };
        assert_eq!(i915_gpu.model_name, "Intel Arrow Lake Graphics");
        assert_eq!(read_gpu_clocks_and_profile(&i915_gpu), (0, 550, 2000, None));

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn gpu_classifier_handles_amd_apu_non00_bus_large_uma_intel_xe_and_dgpu_variants() {
        let tmp = std::env::temp_dir().join(format!("niridesk-gpu-classify-{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);

        // 1. Modern AMD Ryzen APU on non-00 bus (`0000:c4:00.0`) behind `0000:00:08.1` with 8 GiB UMA
        //    and an unknown future PCI device ID (`9999`), paired with `0x1022` SoC siblings.
        let nbio_bridge = tmp.join("devices/pci0000:00/0000:00:08.1");
        let apu_dev = nbio_bridge.join("0000:c4:00.0");
        let psp_sib = nbio_bridge.join("0000:c4:00.2");
        fs::create_dir_all(&apu_dev).unwrap();
        fs::create_dir_all(&psp_sib).unwrap();
        fs::write(nbio_bridge.join("vendor"), "0x1022\n").unwrap();
        fs::write(nbio_bridge.join("class"), "0x060400\n").unwrap();
        fs::write(apu_dev.join("vendor"), "0x1002\n").unwrap();
        fs::write(apu_dev.join("device"), "0x9999\n").unwrap();
        fs::write(
            apu_dev.join("mem_info_vram_total"),
            format!("{}\n", 8_u64 * 1024 * 1024 * 1024),
        )
        .unwrap();
        fs::write(
            apu_dev.join("mem_info_gtt_total"),
            format!("{}\n", 16_u64 * 1024 * 1024 * 1024),
        )
        .unwrap();
        fs::write(psp_sib.join("vendor"), "0x1022\n").unwrap();

        let apu_info = GpuDeviceInfo {
            card_name: "card0".into(),
            sysfs_card_path: tmp.join("card0"),
            sysfs_device_path: apu_dev,
            render_node: None,
            pci_bdf: "0000:c4:00.0".into(),
            vendor_id: "1002".into(),
            device_id: "9999".into(),
            driver: "amdgpu".into(),
            model_name: "AMD Radeon (9999)".into(),
            has_connected_display: true,
        };
        assert_eq!(classify_gpu_kind(&apu_info), GpuKind::Integrated);

        // 2. AMD Radeon RX 7900 XTX dGPU (24 GiB VRAM <= 32 GiB GTT on 64 GiB RAM desktop)
        //    must STILL classify as Discrete thanks to Navi PCIe switch + `pcie_bw` / `vram_vendor`.
        let navi_sw = tmp.join("devices/pci0000:00/0000:00:01.1/0000:01:00.0/0000:02:00.0");
        let rx_dev = navi_sw.join("0000:0a:00.0");
        fs::create_dir_all(&rx_dev).unwrap();
        fs::write(navi_sw.join("vendor"), "0x1002\n").unwrap();
        fs::write(navi_sw.join("class"), "0x060400\n").unwrap();
        fs::write(
            rx_dev.join("mem_info_vram_total"),
            format!("{}\n", 24_u64 * 1024 * 1024 * 1024),
        )
        .unwrap();
        fs::write(
            rx_dev.join("mem_info_gtt_total"),
            format!("{}\n", 32_u64 * 1024 * 1024 * 1024),
        )
        .unwrap();
        fs::write(rx_dev.join("mem_info_vram_vendor"), "samsung\n").unwrap();
        fs::write(rx_dev.join("pcie_bw"), "0 0 512\n").unwrap();
        let rx_info = GpuDeviceInfo {
            card_name: "card1".into(),
            sysfs_card_path: tmp.join("card1"),
            sysfs_device_path: rx_dev,
            render_node: None,
            pci_bdf: "0000:0a:00.0".into(),
            vendor_id: "1002".into(),
            device_id: "744c".into(),
            driver: "amdgpu".into(),
            model_name: "AMD Radeon (744c)".into(),
            has_connected_display: false,
        };
        assert_eq!(classify_gpu_kind(&rx_info), GpuKind::Discrete);

        // 3. Intel Lunar Lake iGPU using `xe` on `0000:00:02.0` vs Intel Arc B580 dGPU using `xe` on `0000:03:00.0`
        let lnl_igpu = GpuDeviceInfo {
            card_name: "card0".into(),
            sysfs_card_path: tmp.join("missing0"),
            sysfs_device_path: tmp.join("missing0/device"),
            render_node: None,
            pci_bdf: "0000:00:02.0".into(),
            vendor_id: "8086".into(),
            device_id: "64a0".into(),
            driver: "xe".into(),
            model_name: "Intel Arc Xe (64a0)".into(),
            has_connected_display: true,
        };
        assert_eq!(classify_gpu_kind(&lnl_igpu), GpuKind::Integrated);

        let arc_dgpu = GpuDeviceInfo {
            pci_bdf: "0000:0a:00.0".into(),
            device_id: "e20b".into(),
            model_name: "Intel Arc B580".into(),
            ..lnl_igpu
        };
        assert_eq!(classify_gpu_kind(&arc_dgpu), GpuKind::Discrete);

        // 4. NVIDIA proprietary & nouveau dGPUs
        let nv_dgpu = GpuDeviceInfo {
            card_name: "card1".into(),
            sysfs_card_path: tmp.join("missing1"),
            sysfs_device_path: tmp.join("missing1/device"),
            render_node: None,
            pci_bdf: "0000:01:00.0".into(),
            vendor_id: "10de".into(),
            device_id: "2786".into(),
            driver: "nvidia".into(),
            model_name: "NVIDIA GPU (2786)".into(),
            has_connected_display: false,
        };
        assert_eq!(classify_gpu_kind(&nv_dgpu), GpuKind::Discrete);

        assert_eq!(
            format_dri_prime_pci_tag("0000:c4:00.0").as_deref(),
            Some("pci-0000_c4_00_0")
        );
        assert_eq!(format_dri_prime_pci_tag("card0"), None);

        let _ = fs::remove_dir_all(&tmp);
    }
}
