//! Focused unit tests for `bootloader_snapper::probe` parsers, kernel scanners, Snapper
//! config discovery, and top-level probe orchestration.
//!
//! # Responsibilities
//! - Verifies pure parsers (`parse_grub_var`, `parse_efi_loader_info`, `parse_systemd_boot_default`,
//!   `systemd_boot_entry_matches_default`, `resolve_boot_relative_path`).
//! - Verifies kernel flavor matching, `0700` `/boot` fallback via `/usr/lib/modules`, and sorting.
//! - Verifies Snapper config name filtering and `"root"`-first ordering in isolated temp dirs.

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use super::config_parse::{
    parse_efi_loader_info, parse_grub_var, parse_systemd_boot_default,
    resolve_boot_relative_path, systemd_boot_entry_matches_default,
};
use super::kernel_scan::{kernel_matches_running, scan_arch_vmlinuz_kernels};
use super::snapper_probe::scan_snapper_configs_dir;
use super::{BootProbePaths, BootloaderKind, probe_boot_and_kernels_in};

fn unique_tmp_dir(tag: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let p = env::temp_dir().join(format!(
        "niridesk-probe-{tag}-{}-{nanos}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&p);
    fs::create_dir_all(&p).unwrap();
    p
}

#[test]
fn parse_grub_var_handles_quotes_comments_and_missing_keys() {
    let sample = "\
# header
GRUB_DEFAULT=\"0\" # inline comment
GRUB_DISTRIBUTOR='Arch Linux'
  GRUB_TIMEOUT = 5
";
    assert_eq!(parse_grub_var(sample, "GRUB_DEFAULT").as_deref(), Some("0"));
    assert_eq!(
        parse_grub_var(sample, "GRUB_DISTRIBUTOR").as_deref(),
        Some("Arch Linux")
    );
    assert_eq!(parse_grub_var(sample, "GRUB_TIMEOUT").as_deref(), Some("5"));
    assert_eq!(parse_grub_var(sample, "GRUB_MISSING"), None);
}

#[test]
fn parse_efi_loader_info_decodes_utf16le_with_attr_header() {
    let tmp = unique_tmp_dir("efivar");
    let valid = tmp.join("loader_info");
    let mut raw = vec![0x07, 0x00, 0x00, 0x00];
    for ch in "systemd-boot 257".encode_utf16() {
        raw.extend_from_slice(&ch.to_le_bytes());
    }
    raw.extend_from_slice(&[0x00, 0x00, 0x41, 0x00]);
    fs::write(&valid, &raw).unwrap();
    assert_eq!(
        parse_efi_loader_info(&valid).as_deref(),
        Some("systemd-boot 257")
    );

    let header_only = tmp.join("header_only");
    fs::write(&header_only, [0x07, 0x00, 0x00, 0x00]).unwrap();
    assert_eq!(parse_efi_loader_info(&header_only), None);

    let whitespace_only = tmp.join("whitespace_only");
    let mut ws = vec![0x07, 0x00, 0x00, 0x00];
    for ch in "   ".encode_utf16() {
        ws.extend_from_slice(&ch.to_le_bytes());
    }
    fs::write(&whitespace_only, &ws).unwrap();
    assert_eq!(parse_efi_loader_info(&whitespace_only), None);

    assert_eq!(parse_efi_loader_info(&tmp.join("missing")), None);
    let _ = fs::remove_dir_all(&tmp);
}

#[test]
fn systemd_boot_default_parsing_and_glob_matching() {
    let conf = "# loader config\ntimeout 3\ndefault arch-linux-*.conf # pick latest\n";
    assert_eq!(
        parse_systemd_boot_default(conf).as_deref(),
        Some("arch-linux-*.conf")
    );
    assert_eq!(parse_systemd_boot_default("timeout 3\n"), None);

    assert!(systemd_boot_entry_matches_default(
        "arch-linux-zen.conf",
        Some("arch-linux-*")
    ));
    assert!(!systemd_boot_entry_matches_default(
        "windows.conf",
        Some("arch-linux-*")
    ));
    assert!(systemd_boot_entry_matches_default(
        "entry.conf",
        Some("entry.conf")
    ));
    assert!(!systemd_boot_entry_matches_default("entry.conf", None));
}

#[test]
fn resolve_boot_relative_path_guards_traversal_and_nul() {
    let boot = Path::new("/boot");
    assert_eq!(
        resolve_boot_relative_path(boot, "/vmlinuz-linux-zen"),
        PathBuf::from("/boot/vmlinuz-linux-zen")
    );
    assert_eq!(
        resolve_boot_relative_path(boot, "./EFI/Linux/arch.efi"),
        PathBuf::from("/boot/EFI/Linux/arch.efi")
    );
    assert_eq!(
        resolve_boot_relative_path(boot, "/../../etc/passwd"),
        PathBuf::from("/boot/vmlinuz-linux")
    );
    assert_eq!(
        resolve_boot_relative_path(boot, "vmlinuz\0evil"),
        PathBuf::from("/boot/vmlinuz-linux")
    );
    assert_eq!(
        resolve_boot_relative_path(boot, "/"),
        PathBuf::from("/boot/vmlinuz-linux")
    );
    assert_eq!(
        resolve_boot_relative_path(boot, ""),
        PathBuf::from("/boot/vmlinuz-linux")
    );
}

#[test]
fn kernel_matches_running_handles_exact_and_flavor_suffixes() {
    assert!(kernel_matches_running(
        "6.12.1-zen1-1-zen",
        "linux-zen",
        Some("6.12.1-zen1-1-zen")
    ));
    assert!(kernel_matches_running("6.12.1-zen1-1-zen", "linux-zen", None));
    assert!(kernel_matches_running("6.6.60-1-lts", "linux-lts", None));
    assert!(kernel_matches_running("6.12.1-arch1-1", "linux", None));
    assert!(!kernel_matches_running("6.12.1-zen1-1-zen", "linux", None));
    assert!(!kernel_matches_running("6.12.1-arch1-lts", "linux", None));
    assert!(!kernel_matches_running("", "linux", Some("6.12.1-arch1-1")));
}

#[test]
fn scan_arch_vmlinuz_kernels_uses_modules_fallback_and_sorts_linux_first() {
    let tmp = unique_tmp_dir("modules");
    let boot = tmp.join("boot");
    let modules = tmp.join("modules");
    fs::create_dir_all(&boot).unwrap();
    fs::create_dir_all(modules.join("6.12.0-zen1-1-zen")).unwrap();
    fs::create_dir_all(modules.join("6.12.0-arch1-1")).unwrap();
    fs::create_dir_all(modules.join("6.6.50-1-lts")).unwrap();
    fs::write(modules.join("6.12.0-zen1-1-zen/pkgbase"), "linux-zen\n").unwrap();
    fs::write(modules.join("6.12.0-arch1-1/pkgbase"), "linux\n").unwrap();

    let entries = scan_arch_vmlinuz_kernels(&boot, &modules, "6.12.0-zen1-1-zen", Some("0"));
    assert_eq!(entries.len(), 3);
    assert_eq!(entries[0].id, "vmlinuz-linux");
    assert!(entries[0].is_default);
    assert!(!entries[0].is_running);
    assert_eq!(entries[1].id, "vmlinuz-linux-lts");
    assert_eq!(entries[2].id, "vmlinuz-linux-zen");
    assert!(entries[2].is_running);

    let _ = fs::remove_dir_all(&tmp);
}

#[test]
fn scan_arch_vmlinuz_kernels_rejects_traversal_pkgbase() {
    let tmp = unique_tmp_dir("pkgbase-traversal");
    let boot = tmp.join("boot");
    let modules = tmp.join("modules");
    fs::create_dir_all(&boot).unwrap();
    fs::create_dir_all(modules.join("6.12.0-zen1-1-zen")).unwrap();
    fs::write(modules.join("6.12.0-zen1-1-zen/pkgbase"), "../../etc/passwd\n").unwrap();

    let entries = scan_arch_vmlinuz_kernels(&boot, &modules, "6.12.0-zen1-1-zen", None);
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].id, "vmlinuz-linux-zen");
    assert_eq!(entries[0].vmlinuz_path, boot.join("vmlinuz-linux-zen"));

    let _ = fs::remove_dir_all(&tmp);
}

#[test]
fn scan_snapper_configs_dir_filters_invalid_and_puts_root_first() {
    let tmp = unique_tmp_dir("snapper");
    for name in ["home", "root", ".hidden", "bad name", "-flag", "data"] {
        fs::write(tmp.join(name), "").unwrap();
    }
    assert_eq!(
        scan_snapper_configs_dir(&tmp),
        vec!["root".to_string(), "data".to_string(), "home".to_string()]
    );
    let _ = fs::remove_dir_all(&tmp);
}

#[test]
fn probe_boot_and_kernels_in_detects_grub_and_unknown() {
    let tmp = unique_tmp_dir("runner");
    let boot = tmp.join("boot");
    let modules = tmp.join("modules");
    let snapper = tmp.join("snapper");
    let osrel = tmp.join("osrelease");
    let cmdline = tmp.join("cmdline");
    let grub = tmp.join("grub");
    fs::create_dir_all(&boot).unwrap();
    fs::create_dir_all(modules.join("6.12.0-zen1-1-zen")).unwrap();
    fs::create_dir_all(&snapper).unwrap();
    fs::write(modules.join("6.12.0-zen1-1-zen/pkgbase"), "linux-zen\n").unwrap();
    fs::write(&osrel, "6.12.0-zen1-1-zen\n").unwrap();
    fs::write(&cmdline, "quiet rw\n").unwrap();
    fs::write(
        &grub,
        "GRUB_DEFAULT=\"Advanced options for Arch Linux>Arch Linux, with Linux linux-zen\"\n",
    )
    .unwrap();

    let grub_status = probe_boot_and_kernels_in(
        &BootProbePaths {
            boot_dir: &boot,
            etc_default_grub: &grub,
            modules_dir: &modules,
            osrelease_path: &osrel,
            cmdline_path: &cmdline,
            snapper_configs_dir: &snapper,
            efi_loader_info_path: None,
        },
        false,
    );
    assert_eq!(grub_status.bootloader, BootloaderKind::Grub);
    assert_eq!(grub_status.running_kernel, "6.12.0-zen1-1-zen");
    assert_eq!(grub_status.cmdline, "quiet rw");
    assert!(!grub_status.snapper_available);
    assert!(
        grub_status
            .installed_kernels
            .iter()
            .any(|k| k.id == "vmlinuz-linux-zen" && k.is_default && k.is_running)
    );

    let unknown_status = probe_boot_and_kernels_in(
        &BootProbePaths {
            boot_dir: &tmp.join("missing_boot"),
            etc_default_grub: &tmp.join("missing_grub"),
            modules_dir: &tmp.join("missing_modules"),
            osrelease_path: &tmp.join("missing_osrel"),
            cmdline_path: &tmp.join("missing_cmdline"),
            snapper_configs_dir: &tmp.join("missing_snapper"),
            efi_loader_info_path: None,
        },
        true,
    );
    assert_eq!(unknown_status.bootloader, BootloaderKind::Unknown);
    assert!(unknown_status.snapper_available);
    assert!(unknown_status.installed_kernels.is_empty());

    let _ = fs::remove_dir_all(&tmp);
}
