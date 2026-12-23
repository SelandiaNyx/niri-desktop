//! Dynamic hardware telemetry engine: CPU/RAPL/memory/ZRAM/disk/NVMe/network and multi-vendor
//! GPU discovery & utilization (Intel `xe` VRAM ioctl + `i915`, AMD `amdgpu`, NVIDIA `nvidia-smi`,
//! `nouveau`).
//!
//! Safety invariant: zero hardcoded PCI slot addresses; skips `runtime_status == "suspended"` GPUs
//! so sleeping discrete GPUs are never woken.

mod cpu_mem_net;
mod gpu_discover;
mod gpu_telemetry;
mod monitor;
mod types;

#[cfg(test)]
mod tests;

pub use cpu_mem_net::{parse_meminfo_str, sample_disk_statvfs, sample_memory};
pub(crate) use cpu_mem_net::sample_nvme_thermals_only;
pub use gpu_discover::{
    classify_gpu_kind, discover_gpus, format_dri_prime_pci_tag, is_device_runtime_suspended,
    is_discrete_gpu, parse_pci_bdf,
};
pub use gpu_telemetry::{
    DRM_IOCTL_XE_DEVICE_QUERY, DRM_XE_DEVICE_QUERY_MEM_REGIONS, DRM_XE_MEM_REGION_CLASS_SYSMEM,
    DRM_XE_MEM_REGION_CLASS_VRAM, query_xe_vram_ioctl,
};
pub use monitor::HardwareMonitor;
pub use types::{
    CpuTelemetry, DiskTelemetry, GpuDeviceInfo, GpuEngineUtilization, GpuKind, GpuTelemetry,
    HardwareError, MemoryTelemetry, NetworkTelemetry, SystemTelemetrySnapshot, ThermalSensor,
};
