//! Stateful delta-based `HardwareMonitor` sampler aggregating CPU, RAPL/energy, memory,
//! disks, thermals, active multi-vendor GPUs (`fdinfo` + `nvidia-smi` fallback), and network.
//!
//! Device selection, runtime PM and hotplug are isolated in gpu_sampler.
use std::path::PathBuf;
use std::time::Instant;

use super::cpu::Counters;
use super::cpu_mem_net::{
    discover_cpu_package_temp_path, read_primary_ipv4, read_primary_net_bytes,
    sample_cpu_package_temp_c, sample_disk_statvfs, sample_memory, sample_nvme_and_dimm_thermals,
};
use super::frequency::FrequencyCache;
use super::gpu_sampler::GpuSampler;
use super::types::{
    CpuTelemetry, GpuDeviceInfo, HardwareError, NetBytesReading, NetworkTelemetry,
    SystemTelemetrySnapshot, millidegrees_to_celsius, read_i64_sysfs,
};

/// On-demand readings for the rail and Studio. No idle timer lives here.
pub struct HardwareMonitor {
    cpu: Counters,
    clocks: FrequencyCache,
    graphics: GpuSampler,
    prev_net: Option<NetBytesReading>,
    cpu_temp_path: Option<PathBuf>,
}

impl Default for HardwareMonitor {
    fn default() -> Self {
        Self::new()
    }
}

impl HardwareMonitor {
    pub fn new() -> Self {
        let mut monitor = Self {
            cpu: Counters::default(),
            clocks: FrequencyCache::default(),
            graphics: GpuSampler::default(),
            prev_net: None,
            cpu_temp_path: discover_cpu_package_temp_path(),
        };
        // Prime baseline counters (`t0`) so the very next `sample()` yields real deltas.
        monitor.prime_baselines();
        monitor
    }

    pub fn discovered_gpus(&self) -> &[GpuDeviceInfo] {
        self.graphics.gpus()
    }

    fn prime_baselines(&mut self) {
        if let Ok(counters) = Counters::read() {
            self.cpu = counters;
        }
        self.graphics.prime();
        let now = Instant::now();
        if let Some((iface, rx, tx)) = read_primary_net_bytes() {
            self.prev_net = Some(NetBytesReading {
                interface: iface,
                rx_bytes: rx,
                tx_bytes: tx,
                at: now,
            });
        }
    }

    /// Capture a system snapshot, including optional GPU telemetry.
    pub fn sample(&mut self) -> Result<SystemTelemetrySnapshot, HardwareError> {
        self.sample_with_sensors(true)
    }

    /// Studio has its own explicitly confirmed, per-drive sensor path.
    /// Opening a window or visiting the performance page must never wake
    /// a drive for a temperature that the dashboard does not even show.
    pub fn sample_for_studio(&mut self) -> Result<SystemTelemetrySnapshot, HardwareError> {
        self.sample_with_sensors(false)
    }

    fn sample_with_sensors(&mut self, sensors: bool) -> Result<SystemTelemetrySnapshot, HardwareError> {
        let cpu = self.sample_cpu()?;
        let memory = sample_memory()?;
        // The dashboard only shows root usage. The storage view separately
        // enumerates actual mounts. Sampling guessed paths here can block
        // on a user automount or force a sleeping data disk to spin up.
        let disks = sample_disk_statvfs("/").into_iter().collect();
        let nvme_temps = if sensors {
            sample_nvme_and_dimm_thermals()
        } else {
            Vec::new()
        };
        let gpus = self.graphics.sample();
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
        let (interface, rx_bytes_per_sec, tx_bytes_per_sec) = if let Some((iface, rx, tx)) = sampled
        {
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
        let (usage_percent, per_core_percent, changed) = self.cpu.advance(Counters::read()?);
        let clocks = self.clocks.sample(changed);
        let package_temp_c = self
            .cpu_temp_path
            .as_deref()
            .and_then(read_i64_sysfs)
            .and_then(millidegrees_to_celsius)
            .or_else(sample_cpu_package_temp_c);

        Ok(CpuTelemetry {
            usage_percent,
            per_core_percent,
            cur_freq_mhz: clocks.current_mhz,
            min_freq_mhz: clocks.min_mhz,
            max_freq_mhz: clocks.max_mhz,
            scaling_driver: clocks.driver.unwrap_or_default(),
            scaling_governor: clocks.governor.unwrap_or_default(),
            epp: clocks.epp,
            available_epp: clocks.preferences,
            package_temp_c,
        })
    }
}
