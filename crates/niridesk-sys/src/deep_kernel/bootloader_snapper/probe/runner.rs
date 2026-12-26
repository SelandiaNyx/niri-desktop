//! Top-level read-only probe orchestrators combining bootloader detection, kernel inventory
//! scanning, and Snapper config discovery.
//!
//! # Responsibilities
//! - Provides `probe_boot_and_kernels_in` for deterministic isolated probing against explicit paths.
//! - Provides `probe_boot_and_kernels` for live Arch host probing with `snapper --jsonout` lookup.
//!
//! # Safety & Invariants
//! - Strictly read-only and non-privileged; degrades cleanly when `/boot`, `/proc/cmdline`, or
//!   `efivarfs` entries are unreadable or absent.

use std::path::Path;

use super::config_parse::{parse_efi_loader_info, parse_grub_var};
use super::kernel_scan::{scan_arch_vmlinuz_kernels, scan_systemd_boot_entries};
use super::snapper_probe::{probe_live_snapper_configs, scan_snapper_configs_dir};
use super::{BootKernelStatus, BootProbePaths, BootloaderKind, MAX_BOOT_CONFIG_BYTES};
use crate::deep_kernel::{
    BOOT_DIR, EFI_LOADER_INFO_PATH, ETC_DEFAULT_GRUB_PATH, MODULES_DIR, PROC_CMDLINE_PATH,
    PROC_OSRELEASE_PATH, SNAPPER_CONFIGS_DIR, read_trimmed_file, strip_bidi_and_control,
};
use crate::fs_safe::read_string_bounded_strict;
use crate::system_ops::ensure_command_available;

/// Match `read_string_bounded_strict(..., reject_symlinks = true)` so symlinks are not misclassified
/// as valid bootloader config files.
fn is_regular_non_symlink_file(path: &Path) -> bool {
    path.symlink_metadata()
        .is_ok_and(|m| m.file_type().is_file())
}

/// Testable bootloader, kernel inventory, and Snapper probe against explicit filesystem roots.
pub fn probe_boot_and_kernels_in(
    paths: &BootProbePaths<'_>,
    snapper_bin_present: bool,
) -> BootKernelStatus {
    let running_kernel = read_trimmed_file(paths.osrelease_path)
        .map(|s| strip_bidi_and_control(&s))
        .unwrap_or_default();
    let cmdline = read_trimmed_file(paths.cmdline_path)
        .map(|s| strip_bidi_and_control(&s))
        .unwrap_or_default();
    let grub_raw = read_string_bounded_strict(paths.etc_default_grub, MAX_BOOT_CONFIG_BYTES, true)
        .ok();
    let grub_default_entry = grub_raw
        .as_deref()
        .and_then(|raw| parse_grub_var(raw, "GRUB_DEFAULT"));

    let efi_loader = paths.efi_loader_info_path.and_then(parse_efi_loader_info);
    let has_systemd_boot_files =
        is_regular_non_symlink_file(&paths.boot_dir.join("loader/loader.conf"))
            || paths.boot_dir.join("loader/entries").is_dir()
            || efi_loader
                .as_deref()
                .is_some_and(|s| s.to_ascii_lowercase().contains("systemd-boot"));
    let has_grub_files = is_regular_non_symlink_file(&paths.boot_dir.join("grub/grub.cfg"))
        || efi_loader
            .as_deref()
            .is_some_and(|s| s.to_ascii_lowercase().contains("grub"))
        || is_regular_non_symlink_file(paths.etc_default_grub);

    let bootloader = if has_systemd_boot_files {
        BootloaderKind::SystemdBoot
    } else if has_grub_files {
        BootloaderKind::Grub
    } else {
        BootloaderKind::Unknown
    };

    let installed_kernels = if bootloader == BootloaderKind::SystemdBoot {
        let entries = scan_systemd_boot_entries(paths.boot_dir, &running_kernel);
        if entries.is_empty() {
            scan_arch_vmlinuz_kernels(
                paths.boot_dir,
                paths.modules_dir,
                &running_kernel,
                grub_default_entry.as_deref(),
            )
        } else {
            entries
        }
    } else {
        scan_arch_vmlinuz_kernels(
            paths.boot_dir,
            paths.modules_dir,
            &running_kernel,
            grub_default_entry.as_deref(),
        )
    };

    let snapper_configs = scan_snapper_configs_dir(paths.snapper_configs_dir);
    let snapper_available = snapper_bin_present || !snapper_configs.is_empty();

    BootKernelStatus {
        bootloader,
        running_kernel,
        cmdline,
        installed_kernels,
        grub_default_entry,
        snapper_available,
        snapper_configs,
    }
}

/// Probe live bootloader (`GRUB` / `systemd-boot`), running & installed kernels, and Snapper
/// configs with graceful degradation when `/boot` is `0700` root-only or `/proc/cmdline` is restricted.
pub fn probe_boot_and_kernels() -> BootKernelStatus {
    let paths = BootProbePaths {
        boot_dir: Path::new(BOOT_DIR),
        etc_default_grub: Path::new(ETC_DEFAULT_GRUB_PATH),
        modules_dir: Path::new(MODULES_DIR),
        osrelease_path: Path::new(PROC_OSRELEASE_PATH),
        cmdline_path: Path::new(PROC_CMDLINE_PATH),
        snapper_configs_dir: Path::new(SNAPPER_CONFIGS_DIR),
        efi_loader_info_path: Some(Path::new(EFI_LOADER_INFO_PATH)),
    };
    let mut status = probe_boot_and_kernels_in(&paths, ensure_command_available("snapper"));

    let (snapper_bin, live_configs) = probe_live_snapper_configs(Path::new(SNAPPER_CONFIGS_DIR));
    status.snapper_available = snapper_bin;
    if !live_configs.is_empty() {
        status.snapper_configs = live_configs;
    }
    status
}
