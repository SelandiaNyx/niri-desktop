//! Stateful delta-based `HardwareMonitor` sampler aggregating CPU, RAPL/energy, memory,
//! disks, thermals, active multi-vendor GPUs (`fdinfo` + `nvidia-smi` fallback), and network.
//!
//! Safety invariant: skips `runtime_status == "suspended"` GPUs so sleeping dGPUs are never woken.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::Instant;

use super::cpu_mem_net::{
    compute_cpu_delta_pct, discover_cpu_freq_paths, discover_cpu_package_temp_path,
    is_distinct_mount, read_primary_ipv4, read_primary_net_bytes, read_proc_stat_ticks,
    sample_average_cpu_freq_from_paths, sample_cpu_package_temp_c, sample_disk_statvfs,
    sample_memory, sample_nvme_and_dimm_thermals,
};
use super::gpu_discover::{discover_gpus, is_device_runtime_suspended};
use super::gpu_telemetry::{
    compute_fdinfo_engine_utilization, find_first_hwmon, query_nvidia_smi_fallback,
    query_xe_vram_ioctl, read_gpu_clocks_and_profile, read_gpu_hwmon_temps, read_gpu_max_fan_rpm,
    scan_drm_fdinfo_by_pdev,
};
use super::types::{
    CpuTelemetry, CpuTicks, DrmFdinfoSnapshot, EnergyReading, GpuDeviceInfo, GpuEngineUtilization,
    GpuTelemetry, HardwareError, NetBytesReading, NetworkTelemetry, SystemTelemetrySnapshot,
    millidegrees_to_celsius, read_i64_sysfs, read_trimmed_sysfs, read_u64_sysfs,
    sanitize_display_name,
};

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
                .map(|khz| u32::try_from(khz / 1000).unwrap_or(u32::MAX))
                .unwrap_or(0);
        let cpu_max_freq_mhz =
            read_u64_sysfs(Path::new("/sys/devices/system/cpu/cpu0/cpufreq/cpuinfo_max_freq"))
                .map(|khz| u32::try_from(khz / 1000).unwrap_or(u32::MAX))
                .unwrap_or(0);
        let cpu_scaling_driver =
            read_trimmed_sysfs(Path::new("/sys/devices/system/cpu/cpu0/cpufreq/scaling_driver"))
                .map(|s| sanitize_display_name(&s))
                .unwrap_or_default();
        let cpu_available_epp = read_trimmed_sysfs(Path::new(
            "/sys/devices/system/cpu/cpu0/cpufreq/energy_performance_available_preferences",
        ))
        .map(|s| {
            s.split_whitespace()
                .map(sanitize_display_name)
                .filter(|t| !t.is_empty())
                .collect()
        })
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
        // Skip runtime-suspended (D3cold) GPUs so opening DRM fdinfo never wakes a sleeping dGPU.
        let active_gpus: Vec<GpuDeviceInfo> = self
            .gpus
            .iter()
            .filter(|g| !is_device_runtime_suspended(&g.sysfs_device_path))
            .cloned()
            .collect();
        let all_fdinfo = if active_gpus.is_empty() {
            HashMap::new()
        } else {
            scan_drm_fdinfo_by_pdev(&active_gpus)
        };
        let now = Instant::now();
        for gpu in &active_gpus {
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
                let mut stamped = snap.clone();
                stamped.sample_at = Some(now);
                self.prev_gpu_fdinfo.insert(gpu.pci_bdf.clone(), stamped);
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
            .map(|khz| u32::try_from(khz / 1000).unwrap_or(u32::MAX))
            .unwrap_or(0)
        });
        let scaling_governor = read_trimmed_sysfs(Path::new(
            "/sys/devices/system/cpu/cpu0/cpufreq/scaling_governor",
        ))
        .map(|s| sanitize_display_name(&s))
        .unwrap_or_default();
        let epp = read_trimmed_sysfs(Path::new(
            "/sys/devices/system/cpu/cpu0/cpufreq/energy_performance_preference",
        ))
        .map(|s| sanitize_display_name(&s))
        .filter(|s| !s.is_empty());

        let package_temp_c = self
            .cpu_temp_path
            .as_deref()
            .and_then(read_i64_sysfs)
            .and_then(millidegrees_to_celsius)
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
                self.prev_gpu_energy.remove(&gpu.pci_bdf);
                self.prev_gpu_fdinfo.remove(&gpu.pci_bdf);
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
                    .filter(|w| w.is_finite() && *w > 0.0)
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
