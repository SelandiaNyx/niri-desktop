//! Deep Linux Kernel, CPU/GPU Silicon, Bootloader & Snapper Control (`deep_kernel`).
//!
//! Coordinates four focused submodules:
//! - `scx_sched`: live `sched_ext` (`scx`) BPF scheduler probing & Polkit hot-switching.
//! - `cpu_power`: CPU governor, EPP, frequency, and turbo/boost probing & Polkit control.
//! - `pcie_rebar`: PCIe link speed/width, VRAM/ReBAR, Vulkan ICD & VA-API driver inspection.
//! - `bootloader_snapper`: `GRUB`/`systemd-boot` default kernel switching & Snapper snapshots.
//!
//! Safety invariant: strict allowlists on scheduler slugs, CPU tokens, kernel IDs, and Snapper
//! configs; shell helpers pass values solely via positional `$1` arguments after backing up `/etc`.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::Output;
use std::time::Duration;

use crate::cmd_env::{SessionEnvScope, sanitized_std_command};

use crate::db::state_root_dir;
use crate::system_ops::{SystemOpsError, create_config_backup_bytes};

mod bootloader_snapper;
mod cpu_power;
mod pcie_rebar;
mod scx_sched;

#[cfg(test)]
mod tests;

pub use bootloader_snapper::{
    BootKernelStatus, BootProbePaths, BootloaderKind, InstalledKernelEntry,
    build_snapper_create_polkit_args, create_snapper_snapshot_via_polkit, patch_grub_default_line,
    probe_boot_and_kernels, probe_boot_and_kernels_in, set_default_kernel_via_polkit,
};
pub use cpu_power::{
    CpuSiliconStatus, build_cpu_epp_polkit_args, build_cpu_epp_polkit_args_for_status,
    build_cpu_governor_polkit_args, build_cpu_turbo_polkit_args_for, probe_cpu_silicon,
    probe_cpu_silicon_in, set_cpu_epp_via_polkit, set_cpu_governor_via_polkit,
    set_cpu_turbo_via_polkit, validate_cpu_policy_token,
};
pub use pcie_rebar::{
    GpuHardwareDepthInfo, parse_pci_resource_rebar, probe_gpu_hardware_depth,
    probe_gpu_hardware_depth_from, scan_vaapi_drivers_in, scan_vulkan_icds_in,
};
pub use scx_sched::{
    ScxRuntimeStatus, ScxSchedulerChoice, build_scx_switch_polkit_args, parse_scx_active_choice,
    probe_scx_runtime, probe_scx_runtime_in, render_etc_default_scx, render_scx_loader_toml,
    switch_scx_scheduler_via_polkit, wait_for_scx_transition_in,
};

pub(super) const SCX_ROOT_DIR: &str = "/sys/kernel/sched_ext";
pub(super) const ETC_DEFAULT_SCX_PATH: &str = "/etc/default/scx";
pub(super) const ETC_SCX_LOADER_CONFIG_PATH: &str = "/etc/scx_loader/config.toml";
pub(super) const CPU_SYSFS_ROOT: &str = "/sys/devices/system/cpu";
pub(super) const PCI_SYSFS_ROOT: &str = "/sys/bus/pci/devices";
pub(super) const VULKAN_ICD_DIR: &str = "/usr/share/vulkan/icd.d";
pub(super) const DRI_LIB_DIR: &str = "/usr/lib/dri";
pub(super) const BOOT_DIR: &str = "/boot";
pub(super) const ETC_DEFAULT_GRUB_PATH: &str = "/etc/default/grub";
pub(super) const MODULES_DIR: &str = "/usr/lib/modules";
pub(super) const PROC_OSRELEASE_PATH: &str = "/proc/sys/kernel/osrelease";
pub(super) const PROC_CMDLINE_PATH: &str = "/proc/cmdline";
pub(super) const SNAPPER_CONFIGS_DIR: &str = "/etc/snapper/configs";
pub(super) const EFI_LOADER_INFO_PATH: &str =
    "/sys/firmware/efi/efivars/LoaderInfo-4a67b082-0a4c-41cf-b6c7-440b29bb8c4f";

pub(super) const SUBPROCESS_PROBE_TIMEOUT: Duration = Duration::from_secs(3);
pub(super) const REBAR_BAR_THRESHOLD_BYTES: u64 = 256 * 1024 * 1024;
pub(super) const IORESOURCE_MEM: u64 = 0x0000_0200;

/// Byte ceiling for sysfs/procfs attributes (Linux sysfs reports `st_size == PAGE_SIZE` = 4096).
const MAX_SYSFS_TRIMMED_BYTES: usize = 16 * 1024;

pub(crate) fn read_trimmed_file(path: &Path) -> Option<String> {
    // Do not set `O_NOFOLLOW`: `/sys` and `/proc` paths routinely traverse kernel symlinks.
    let raw = crate::fs_safe::read_string_bounded_strict(path, MAX_SYSFS_TRIMMED_BYTES, false)
        .ok()?;
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    }
}

pub(crate) fn read_u64_file(path: &Path) -> Option<u64> {
    read_trimmed_file(path)?.parse::<u64>().ok()
}

pub(super) fn is_executable_file(path: &Path) -> bool {
    fs::metadata(path).is_ok_and(|m| m.is_file() && (m.permissions().mode() & 0o111) != 0)
}

pub(crate) fn run_command_timeout(
    program: &str,
    args: &[&str],
    timeout: Duration,
) -> Result<Output, SystemOpsError> {
    let mut cmd = sanitized_std_command(program, SessionEnvScope::Minimal)
        .map_err(|err| SystemOpsError::CommandFailed(err.to_string()))?;
    cmd.args(args);
    crate::polkit::run_command_output_bounded_sync(
        cmd,
        timeout,
        crate::polkit::DEFAULT_MAX_OUTPUT_BYTES,
        program,
    )
    .map_err(|err| SystemOpsError::CommandFailed(err.to_string()))
}

pub(crate) fn run_pkexec_sync(args: &[String]) -> Result<String, SystemOpsError> {
    let out = crate::polkit::run_pkexec_strict_sync(
        args,
        Duration::from_secs(90),
        "privileged kernel/system operation",
    )
    .map_err(|err| match err {
        crate::polkit::PkexecError::NotFound => SystemOpsError::CommandFailed(
            "pkexec is not installed for privileged kernel/system operations".into(),
        ),
        crate::polkit::PkexecError::Dismissed => {
            SystemOpsError::PermissionDenied("Polkit authentication cancelled".into())
        }
        crate::polkit::PkexecError::AuthOrExecFailed(msg) => {
            SystemOpsError::PermissionDenied(msg)
        }
        other => SystemOpsError::CommandFailed(other.to_string()),
    })?;
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

pub(crate) fn is_bidi_or_control(ch: char) -> bool {
    ch.is_control()
        || matches!(
            ch,
            '\u{061C}'
                | '\u{200B}'..='\u{200F}'
                | '\u{202A}'..='\u{202E}'
                | '\u{2060}'
                | '\u{2066}'..='\u{2069}'
                | '\u{FEFF}'
        )
}

/// Strip control and canonical 17-char Unicode Bidi/invisible format chars, trimming whitespace.
pub(crate) fn strip_bidi_and_control(raw: &str) -> String {
    raw.chars()
        .filter(|&c| !is_bidi_or_control(c))
        .collect::<String>()
        .trim()
        .to_string()
}

/// Sanitize untrusted input before embedding it in validation or error messages.
pub(crate) fn sanitize_error_token(raw: &str, max_chars: usize) -> String {
    raw.chars()
        .filter(|&c| !is_bidi_or_control(c))
        .take(max_chars)
        .collect()
}

pub(crate) fn backup_etc_file_if_readable(
    target: &Path,
    spec_id: &str,
) -> Result<(), SystemOpsError> {
    if let Ok(bytes) = crate::fs_safe::read_bytes_bounded_strict(target, 256 * 1024, true) {
        let backups_root = state_root_dir().join("config-backups");
        let _ = create_config_backup_bytes(&backups_root, spec_id, &bytes)?;
    }
    Ok(())
}
