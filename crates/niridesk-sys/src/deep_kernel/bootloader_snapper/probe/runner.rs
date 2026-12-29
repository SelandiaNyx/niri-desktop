//! Passive inventory without bootctl, snapperd or a kernel command-line
//! read. A generated GRUB menu is useful evidence even when the firmware
//! cannot establish which loader was used. Only the separate selection
//! transaction can promote a systemd-boot menu to a writable state.

use super::{
    BootKernelStatus, BootProbePaths, BootloaderKind, GrubSelection,
    config_parse::parse_efi_loader_info,
    grub,
    kernel_scan::{scan_installed, scan_systemd_boot_entries},
    snapper_probe::scan_snapper_configs_dir,
};
use crate::deep_kernel::{
    BOOT_DIR, EFI_LOADER_INFO_PATH, MODULES_DIR, PROC_OSRELEASE_PATH, SNAPPER_CONFIGS_DIR,
    strip_bidi_and_control,
};
use crate::{cmd_env::resolve_polkit_target, fs_safe::read_string_bounded_strict};
use std::path::Path;

fn loader(info: &str) -> BootloaderKind {
    for (prefix, kind) in [
        ("systemd-boot ", BootloaderKind::SystemdBoot),
        ("GRUB ", BootloaderKind::Grub),
        ("GNU GRUB ", BootloaderKind::Grub),
    ] {
        if info.strip_prefix(prefix).is_some_and(|v| {
            v.starts_with(|c: char| c.is_ascii_digit())
                && v.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b".-_+".contains(&b))
        }) {
            return kind;
        }
    }
    BootloaderKind::Unknown
}

pub(super) fn inventory(
    paths: &BootProbePaths<'_>,
    snapper_bin_present: bool,
) -> (BootKernelStatus, Option<GrubSelection>) {
    let running_kernel = read_string_bounded_strict(paths.osrelease_path, 4096, true)
        .ok()
        .map(|s| strip_bidi_and_control(&s))
        .unwrap_or_default();
    let info = paths.efi_loader_info_path.and_then(parse_efi_loader_info);
    let bootloader = info
        .as_deref()
        .map(loader)
        .unwrap_or(BootloaderKind::Unknown);
    let mut records = Vec::new();
    let mut selection = None;
    let mut selector = None;
    if bootloader != BootloaderKind::SystemdBoot
        && let Some(menu) = grub::read(paths.boot_dir)
    {
        records = menu.entries;
        selection = Some(menu.selection);
        selector = menu.selector;
    }
    if bootloader != BootloaderKind::Grub {
        let bls = scan_systemd_boot_entries(paths.boot_dir);
        if !bls.is_empty() && selection.is_some() {
            // Two candidate menus without verified active firmware. The
            // generated GRUB choice cannot be labeled as a machine default.
            selection = Some(GrubSelection::Unknown);
            selector = None;
            for row in &mut records {
                row.is_default = false;
            }
        }
        records.extend(bls);
    }
    if records.is_empty() {
        records = scan_installed(paths.boot_dir, paths.modules_dir, &running_kernel);
    }
    let snapper_configs = scan_snapper_configs_dir(paths.snapper_configs_dir);
    (
        BootKernelStatus {
            bootloader,
            running_kernel,
            cmdline: String::new(),
            installed_kernels: records,
            grub_default_entry: selector,
            snapper_available: snapper_bin_present || !snapper_configs.is_empty(),
            snapper_configs,
        },
        selection,
    )
}

pub fn probe_boot_and_kernels_in(
    paths: &BootProbePaths<'_>,
    snapper_bin_present: bool,
) -> BootKernelStatus {
    inventory(paths, snapper_bin_present).0
}

pub(in crate::deep_kernel::bootloader_snapper) fn local_inventory()
-> (BootKernelStatus, Option<GrubSelection>) {
    let paths = BootProbePaths {
        boot_dir: Path::new(BOOT_DIR),
        etc_default_grub: Path::new(""),
        modules_dir: Path::new(MODULES_DIR),
        osrelease_path: Path::new(PROC_OSRELEASE_PATH),
        cmdline_path: Path::new(""),
        snapper_configs_dir: Path::new(SNAPPER_CONFIGS_DIR),
        efi_loader_info_path: Some(Path::new(EFI_LOADER_INFO_PATH)),
    };
    let installed = resolve_polkit_target("snapper")
        .is_some_and(|path| crate::polkit::trusted_executable(&path));
    let (mut status, reason) = inventory(&paths, installed);
    status.snapper_available = installed;
    (status, reason)
}

pub fn probe_boot_and_kernels() -> BootKernelStatus {
    local_inventory().0
}
