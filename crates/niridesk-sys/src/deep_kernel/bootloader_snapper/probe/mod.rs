//! Read-only boot inventory and isolated Snapper config discovery. A
//! generated menu, a kernel package and a verified loader identity have
//! distinct semantics. Never authorize writes using a display record.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

mod config_parse;
mod grub;
mod kernel_scan;
mod runner;
mod snapper_probe;

#[cfg(test)]
mod tests;

pub use grub::GrubSelection;
pub(super) use runner::local_inventory;
pub use runner::{probe_boot_and_kernels, probe_boot_and_kernels_in};

pub(super) const MAX_EFIVAR_BYTES: usize = 64 * 1024;
pub(super) const MAX_BOOT_CONFIG_BYTES: usize = 512 * 1024;

/// Detected Linux bootloader type.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BootloaderKind {
    Grub,
    SystemdBoot,
    Unknown,
}

/// Discovered installed Arch kernel or systemd-boot entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstalledKernelEntry {
    pub id: String,
    pub display_name: String,
    pub vmlinuz_path: PathBuf,
    pub is_running: bool,
    pub is_default: bool,
}

/// Bootloader, kernel inventory, and Snapper Btrfs configuration status.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BootKernelStatus {
    pub bootloader: BootloaderKind,
    pub running_kernel: String,
    /// Retained for serialization compatibility. No command line is collected.
    pub cmdline: String,
    pub installed_kernels: Vec<InstalledKernelEntry>,
    pub grub_default_entry: Option<String>,
    pub snapper_available: bool,
    pub snapper_configs: Vec<String>,
}

/// Explicit filesystem paths for isolated unit testing of [`probe_boot_and_kernels_in`].
#[derive(Debug, Clone, Copy)]
pub struct BootProbePaths<'a> {
    pub boot_dir: &'a Path,
    /// Kept for source compatibility. A generator input is never consulted.
    pub etc_default_grub: &'a Path,
    pub modules_dir: &'a Path,
    pub osrelease_path: &'a Path,
    /// Kept for source compatibility. This path is never opened.
    pub cmdline_path: &'a Path,
    pub snapper_configs_dir: &'a Path,
    pub efi_loader_info_path: Option<&'a Path>,
}
