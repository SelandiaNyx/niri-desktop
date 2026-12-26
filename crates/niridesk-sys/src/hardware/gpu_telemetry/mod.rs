//! GPU telemetry backends: Intel `xe` `DRM_IOCTL_XE_DEVICE_QUERY` VRAM ioctl,
//! `amdgpu`/`xe`/`i915` clocks & power profiles, bounded `nvidia-smi` fallback, hwmon sensors,
//! and `/proc/<pid>/fdinfo` DRM engine utilization scanner.
//!
//! Safety invariants:
//! - Callers must guard telemetry reads with `is_device_runtime_suspended` (`runtime_status != "suspended"`)
//!   so sleeping discrete GPUs (D3cold) are never woken by sysfs or ioctl access.
//! - Sysfs and procfs files must not be opened with `O_NOFOLLOW` because `/sys/*` and `/proc/*`
//!   rely on kernel-managed symlink traversals.
//! - External `nvidia-smi` fallback is strictly bounded in runtime and output size via
//!   `crate::polkit::run_command_output_bounded_sync`.

mod clocks_hwmon;
mod fdinfo;
mod nvidia_smi;
mod xe_ioctl;

#[cfg(test)]
mod tests;

pub(super) use clocks_hwmon::{
    find_first_hwmon, read_gpu_clocks_and_profile, read_gpu_hwmon_temps, read_gpu_max_fan_rpm,
};
#[cfg(test)]
pub(super) use clocks_hwmon::{parse_amdgpu_pp_dpm_sclk, parse_xe_power_profile};
pub(super) use fdinfo::{compute_fdinfo_engine_utilization, scan_drm_fdinfo_by_pdev};
#[cfg(test)]
pub(super) use fdinfo::parse_single_drm_fdinfo;
pub(super) use nvidia_smi::query_nvidia_smi_fallback;
#[cfg(test)]
pub(super) use nvidia_smi::parse_nvidia_smi_csv_line;
#[allow(unused_imports)]
pub(super) use nvidia_smi::NvidiaSmiSample;
#[cfg(test)]
pub(super) use xe_ioctl::parse_xe_mem_regions;
#[allow(unused_imports)]
pub(super) use xe_ioctl::{DrmXeDeviceQuery, DrmXeMemRegion};
pub use xe_ioctl::{
    DRM_IOCTL_XE_DEVICE_QUERY, DRM_XE_DEVICE_QUERY_MEM_REGIONS, DRM_XE_MEM_REGION_CLASS_SYSMEM,
    DRM_XE_MEM_REGION_CLASS_VRAM, query_xe_vram_ioctl,
};
