//! Targeted security and traversal unit tests for `bootloader_snapper`.

use std::env;
use std::fs;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use super::grub_patch::{format_grub_value, patch_grub_default_line};
use super::polkit_ops::{GRUB_DEFAULT_PKEXEC_SCRIPT, build_snapper_create_polkit_args};
use super::probe::{BootProbePaths, BootloaderKind, probe_boot_and_kernels_in};
use crate::system_ops::validate_ini_or_conf_text;

fn unique_tmp_dir(tag: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let p = env::temp_dir().join(format!(
        "niridesk-bl-{tag}-{}-{nanos}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&p);
    fs::create_dir_all(&p).unwrap();
    p
}

#[test]
fn format_grub_value_neutralizes_shell_expansion_and_controls() {
    let hostile = "Arch $(id) `reboot` $HOME \"q\" \\s\x07\r\n\u{202E}end";
    let formatted = format_grub_value(hostile);
    assert_eq!(
        formatted,
        "\"Arch \\$(id) \\`reboot\\` \\$HOME \\\"q\\\" \\\\send\""
    );
    let patched = patch_grub_default_line("# c\nGRUB_DEFAULT=0\n", hostile);
    assert!(patched.contains(&format!("GRUB_DEFAULT={formatted}\n")));
    validate_ini_or_conf_text(&patched).expect("patched grub config must remain valid");
}

#[test]
fn systemd_boot_scan_rejects_parent_dir_traversal_in_linux_path() {
    let tmp = unique_tmp_dir("traversal");
    let sd_boot = tmp.join("sd_boot");
    let modules = tmp.join("modules");
    let osrel = tmp.join("osrelease");
    let cmdline = tmp.join("cmdline");
    let snapper_cfgs = tmp.join("snapper_configs");
    fs::create_dir_all(sd_boot.join("loader/entries")).unwrap();
    fs::create_dir_all(&modules).unwrap();
    fs::create_dir_all(&snapper_cfgs).unwrap();
    fs::write(&osrel, "6.12.0-arch1-1\n").unwrap();
    fs::write(&cmdline, "quiet\n").unwrap();
    fs::write(sd_boot.join("loader/loader.conf"), "default bad.conf\n").unwrap();
    fs::write(
        sd_boot.join("loader/entries/bad.conf"),
        "title Escape Test\nlinux /../../etc/passwd\n",
    )
    .unwrap();

    let status = probe_boot_and_kernels_in(
        &BootProbePaths {
            boot_dir: &sd_boot,
            etc_default_grub: &tmp.join("no_grub"),
            modules_dir: &modules,
            osrelease_path: &osrel,
            cmdline_path: &cmdline,
            snapper_configs_dir: &snapper_cfgs,
            efi_loader_info_path: None,
        },
        false,
    );
    assert_eq!(status.bootloader, BootloaderKind::SystemdBoot);
    let bad = status
        .installed_kernels
        .iter()
        .find(|k| k.id == "bad.conf")
        .expect("bad.conf entry present");
    assert_eq!(bad.vmlinuz_path, sd_boot.join("vmlinuz-linux"));

    let _ = fs::remove_dir_all(&tmp);
}

#[test]
fn snapper_args_reject_bidi_and_grub_script_uses_mktemp_with_symlink_guards() {
    assert!(build_snapper_create_polkit_args("root", "pre\u{202E}fake").is_err());
    assert!(build_snapper_create_polkit_args("root", "\u{2066}isolate").is_err());
    let cfg_err = build_snapper_create_polkit_args("bad\u{202E}\x07cfg", "ok")
        .unwrap_err()
        .to_string();
    assert!(!cfg_err.contains('\u{202E}') && !cfg_err.contains('\x07'));
    assert!(GRUB_DEFAULT_PKEXEC_SCRIPT.starts_with("umask 077;"));
    assert!(GRUB_DEFAULT_PKEXEC_SCRIPT.contains("mktemp /boot/grub/grub.cfg.niridesk.XXXXXX"));
    assert!(GRUB_DEFAULT_PKEXEC_SCRIPT.contains("-L /etc/default/grub"));
    assert!(GRUB_DEFAULT_PKEXEC_SCRIPT.contains("-L /boot/grub/grub.cfg"));
    assert!(GRUB_DEFAULT_PKEXEC_SCRIPT.contains("[ ! -L \"$newcfg\" ]"));
}
