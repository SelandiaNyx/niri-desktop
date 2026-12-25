//! Read-only Arch bootloader (`GRUB` / `systemd-boot`), kernel inventory, and Snapper config
//! discovery using bounded `fs_safe` reads and traversal-safe `systemd-boot` entry paths.
//!
//! # Responsibilities
//! - `config_parse`: GRUB variable extraction, `efivarfs` `LoaderInfo` decoding, `systemd-boot`
//!   default pattern matching, and traversal-safe boot-relative path resolution.
//! - `kernel_scan`: `systemd-boot` entry enumeration and `/boot` + `/usr/lib/modules` fallback
//!   kernel inventory scanning.
//! - `snapper_probe`: non-privileged Snapper config discovery via `snapper --jsonout` or
//!   `/etc/snapper/configs`.
//! - `runner`: top-level `probe_boot_and_kernels` and testable `probe_boot_and_kernels_in`
//!   orchestration.
//!
//! # Non-Responsibilities
//! - Does NOT mutate bootloader configs, invoke Polkit (`polkit_ops.rs`), or patch GRUB lines
//!   (`grub_patch.rs`).
//!
//! # Safety & Invariants
//! - Rejects `..`, root/prefix, and NUL components when resolving `systemd-boot` `linux` paths.
//! - Gracefully degrades when `/boot` is `0700` root-only or optional tools are absent.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

mod config_parse;
mod kernel_scan;
mod runner;
mod snapper_probe;

#[cfg(test)]
mod tests;

pub(super) use config_parse::parse_grub_var;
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
    pub etc_default_grub: &'a Path,
    pub modules_dir: &'a Path,
    pub osrelease_path: &'a Path,
    pub cmdline_path: &'a Path,
    pub snapper_configs_dir: &'a Path,
    pub efi_loader_info_path: Option<&'a Path>,
}
