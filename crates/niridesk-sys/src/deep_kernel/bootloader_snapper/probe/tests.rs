//! Focused unit tests for `bootloader_snapper::probe` parsers, kernel scanners, Snapper
//! config discovery, and top-level probe orchestration.
//!
//! # Responsibilities
//! - Verifies pure parsers (`parse_grub_var`, `parse_efi_loader_info`, `parse_systemd_boot_default`,
//!   `systemd_boot_entry_matches_default`, `resolve_boot_relative_path`).
//! - Verifies `systemd-boot` entry scanning, kernel flavor matching, `0700` `/boot` fallback via
//!   `/usr/lib/modules`, and sorting.
//! - Verifies Snapper config name filtering and `"root"`-first ordering in isolated RAII temp dirs.
//! - Covers exhaustive 17 Bidi / 65 C0+C1 controls / 18 non-control Unicode whitespace cases.

use std::env;
use std::fs;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use super::config_parse::{
    parse_efi_loader_info, parse_grub_var, parse_systemd_boot_default,
    resolve_boot_relative_path, systemd_boot_entry_matches_default,
};
use super::kernel_scan::{
    kernel_matches_running, scan_arch_vmlinuz_kernels, scan_systemd_boot_entries,
};
use super::snapper_probe::scan_snapper_configs_dir;
use super::{BootProbePaths, BootloaderKind, MAX_EFIVAR_BYTES, probe_boot_and_kernels_in};

const ALL_17_BIDI_CHARS: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}',
    '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
    '\u{FEFF}',
];

/// All 18 non-control Unicode whitespace code points excluding ASCII space (`U+0020`).
const ALL_18_NON_CONTROL_UNICODE_WS: [char; 18] = [
    '\u{00A0}', '\u{1680}', '\u{2000}', '\u{2001}', '\u{2002}', '\u{2003}', '\u{2004}', '\u{2005}',
    '\u{2006}', '\u{2007}', '\u{2008}', '\u{2009}', '\u{200A}', '\u{2028}', '\u{2029}', '\u{202F}',
    '\u{205F}', '\u{3000}',
];

static TEMP_SEQ: AtomicU64 = AtomicU64::new(0);

struct TempDir(PathBuf);

impl TempDir {
    fn new(tag: &str) -> Self {
        let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let path = env::temp_dir().join(format!(
            "niridesk-probe-{tag}-{}-{seq}-{nanos}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).unwrap();
        Self(path)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn all_65_c0_c1_controls() -> Vec<char> {
    let mut out = Vec::with_capacity(65);
    for b in 0x00u8..=0x1Fu8 {
        out.push(char::from(b));
    }
    out.push(char::from(0x7Fu8));
    for b in 0x80u8..=0x9Fu8 {
        out.push(char::from(b));
    }
    assert_eq!(out.len(), 65);
    out
}

fn write_efivar_utf16(path: &Path, text: &str) {
    let mut raw = vec![0x07, 0x00, 0x00, 0x00];
    for ch in text.encode_utf16() {
        raw.extend_from_slice(&ch.to_le_bytes());
    }
    fs::write(path, raw).unwrap();
}

#[test]
fn parse_grub_var_handles_quotes_comments_and_missing_keys() {
    let sample = "\
# header\r\n\
# GRUB_DEFAULT=\"ignored\"\r\n\
GRUB_DEFAULT_FOO=\"wrong\"\r\n\
GRUB_DEFAULT=\"0\" # inline comment\r\n\
GRUB_DEFAULT=\"second-ignored\"\r\n\
GRUB_DISTRIBUTOR='Arch Linux # literal'\r\n\
GRUB_CMDLINE_LINUX=\"root=UUID=1234 # keep \\\"q\\\" \\\\ \\$v \\`c\\` \\n\"\r\n\
GRUB_SINGLE_BS='a\\nb\\\\c'\r\n\
GRUB_MIDWORD=foo#bar\r\n\
GRUB_EMPTY=\r\n\
GRUB_EMPTY_D=\"\"\r\n\
GRUB_EMPTY_S=''\r\n\
  GRUB_TIMEOUT = 5\r\n\
";
    assert_eq!(parse_grub_var(sample, "GRUB_DEFAULT").as_deref(), Some("0"));
    assert_eq!(
        parse_grub_var(sample, "GRUB_DISTRIBUTOR").as_deref(),
        Some("Arch Linux # literal")
    );
    assert_eq!(
        parse_grub_var(sample, "GRUB_CMDLINE_LINUX").as_deref(),
        Some("root=UUID=1234 # keep \"q\" \\ $v `c` \\n")
    );
    assert_eq!(
        parse_grub_var(sample, "GRUB_SINGLE_BS").as_deref(),
        Some(r"a\nb\\c")
    );
    assert_eq!(parse_grub_var(sample, "GRUB_MIDWORD").as_deref(), Some("foo#bar"));
    assert_eq!(parse_grub_var(sample, "GRUB_EMPTY").as_deref(), Some(""));
    assert_eq!(parse_grub_var(sample, "GRUB_EMPTY_D").as_deref(), Some(""));
    assert_eq!(parse_grub_var(sample, "GRUB_EMPTY_S").as_deref(), Some(""));
    assert_eq!(parse_grub_var(sample, "GRUB_TIMEOUT").as_deref(), Some("5"));
    assert_eq!(parse_grub_var(sample, "GRUB_MISSING"), None);
}

#[test]
fn parse_grub_var_preserves_malformed_quotes_verbatim() {
    let sample = "\
UNCLOSED=\"hello\n\
TRAILING=\"hello\"world\n\
INNER_SINGLE='a'b'\n\
";
    assert_eq!(parse_grub_var(sample, "UNCLOSED").as_deref(), Some("\"hello"));
    assert_eq!(
        parse_grub_var(sample, "TRAILING").as_deref(),
        Some("\"hello\"world")
    );
    assert_eq!(
        parse_grub_var(sample, "INNER_SINGLE").as_deref(),
        Some("'a'b'")
    );
}

#[test]
fn parse_efi_loader_info_decodes_utf16le_and_rejects_malformed() {
    let tmp = TempDir::new("efivar");
    let valid = tmp.path().join("loader_info");
    let mut raw = vec![0x07, 0x00, 0x00, 0x00];
    for ch in "systemd-boot 257".encode_utf16() {
        raw.extend_from_slice(&ch.to_le_bytes());
    }
    raw.extend_from_slice(&[0x00, 0x00, 0x41, 0x00]); // trailing garbage after NUL
    fs::write(&valid, &raw).unwrap();
    assert_eq!(
        parse_efi_loader_info(&valid).as_deref(),
        Some("systemd-boot 257")
    );

    // Odd trailing byte is ignored cleanly by `as_chunks::<2>()`.
    let odd = tmp.path().join("odd");
    let mut odd_raw = vec![0x07, 0x00, 0x00, 0x00];
    for ch in "GRUB".encode_utf16() {
        odd_raw.extend_from_slice(&ch.to_le_bytes());
    }
    odd_raw.push(0xAA);
    fs::write(&odd, odd_raw).unwrap();
    assert_eq!(parse_efi_loader_info(&odd).as_deref(), Some("GRUB"));

    // Unpaired UTF-16 surrogate must be rejected.
    let surrogate = tmp.path().join("surrogate");
    let mut sur = vec![0x07, 0x00, 0x00, 0x00];
    sur.extend_from_slice(&0xD800u16.to_le_bytes());
    fs::write(&surrogate, sur).unwrap();
    assert_eq!(parse_efi_loader_info(&surrogate), None);

    // Truncated headers (0..=4 bytes).
    for len in 0..=4 {
        let p = tmp.path().join(format!("short_{len}"));
        fs::write(&p, vec![0x07; len]).unwrap();
        assert_eq!(parse_efi_loader_info(&p), None);
    }

    let ws_only = tmp.path().join("whitespace_only");
    write_efivar_utf16(&ws_only, "   ");
    assert_eq!(parse_efi_loader_info(&ws_only), None);

    // Oversized file exceeds MAX_EFIVAR_BYTES.
    let huge = tmp.path().join("huge");
    fs::write(&huge, vec![0x41; MAX_EFIVAR_BYTES + 1]).unwrap();
    assert_eq!(parse_efi_loader_info(&huge), None);

    assert_eq!(parse_efi_loader_info(&tmp.path().join("missing")), None);
    assert_eq!(parse_efi_loader_info(tmp.path()), None);
}

#[test]
fn parse_efi_loader_info_strips_17_bidi_65_controls_and_trims_18_unicode_ws() {
    let tmp = TempDir::new("efivar-unicode");

    let mut bidi_text = String::from("GRUB");
    for ch in ALL_17_BIDI_CHARS {
        bidi_text.push(ch);
    }
    bidi_text.push_str(" 2.12");
    let bidi_path = tmp.path().join("bidi");
    write_efivar_utf16(&bidi_path, &bidi_text);
    assert_eq!(parse_efi_loader_info(&bidi_path).as_deref(), Some("GRUB 2.12"));

    let mut ctrl_text = String::from("boot");
    for ch in all_65_c0_c1_controls() {
        if ch != '\0' {
            ctrl_text.push(ch);
        }
    }
    ctrl_text.push_str("ok");
    let ctrl_path = tmp.path().join("ctrl");
    write_efivar_utf16(&ctrl_path, &ctrl_text);
    assert_eq!(parse_efi_loader_info(&ctrl_path).as_deref(), Some("bootok"));

    // NUL terminates UTF-16 payload before trailing characters.
    let nul_path = tmp.path().join("nul_term");
    write_efivar_utf16(&nul_path, "ab\0cd");
    assert_eq!(parse_efi_loader_info(&nul_path).as_deref(), Some("ab"));

    let only_ws: String = ALL_18_NON_CONTROL_UNICODE_WS.into_iter().collect();
    let ws_path = tmp.path().join("unicode_ws_only");
    write_efivar_utf16(&ws_path, &only_ws);
    assert_eq!(parse_efi_loader_info(&ws_path), None);

    let padded = format!("{only_ws}systemd-boot{only_ws}");
    let padded_path = tmp.path().join("unicode_ws_pad");
    write_efivar_utf16(&padded_path, &padded);
    assert_eq!(
        parse_efi_loader_info(&padded_path).as_deref(),
        Some("systemd-boot")
    );
}

#[test]
fn systemd_boot_default_parsing_and_glob_matching() {
    let conf = "\
# loader config
# default ignored.conf
default-mode keep
timeout 3
  default\tarch-linux-*.conf extra # pick latest
";
    assert_eq!(
        parse_systemd_boot_default(conf).as_deref(),
        Some("arch-linux-*.conf")
    );
    assert_eq!(parse_systemd_boot_default("default\n"), None);
    assert_eq!(parse_systemd_boot_default("default   # comment\n"), None);
    assert_eq!(parse_systemd_boot_default("timeout 3\n"), None);

    assert!(systemd_boot_entry_matches_default(
        "arch-linux-zen.conf",
        Some("arch-linux-*")
    ));
    assert!(!systemd_boot_entry_matches_default(
        "windows.conf",
        Some("arch-linux-*")
    ));
    // Only trailing `*` is treated as prefix glob; mid-string `*` is literal.
    assert!(!systemd_boot_entry_matches_default(
        "arch-linux-zen.conf",
        Some("arch-*-zen.conf")
    ));
    assert!(systemd_boot_entry_matches_default(
        "anything.conf",
        Some("*")
    ));
    assert!(systemd_boot_entry_matches_default(
        "entry.conf",
        Some("entry.conf")
    ));
    assert!(!systemd_boot_entry_matches_default("", Some("entry.conf")));
    assert!(!systemd_boot_entry_matches_default("entry.conf", Some("")));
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
        resolve_boot_relative_path(boot, "///EFI/Linux/arch.efi"),
        PathBuf::from("/boot/EFI/Linux/arch.efi")
    );
    assert_eq!(
        resolve_boot_relative_path(boot, "./EFI/./Linux/arch.efi"),
        PathBuf::from("/boot/EFI/Linux/arch.efi")
    );
    for bad in [
        "/../../etc/passwd",
        "EFI/../../etc/passwd",
        "a/..",
        "..",
        ".",
        "/",
        "///",
        "",
        "vmlinuz\0evil",
        "\0",
        "ok\0",
    ] {
        assert_eq!(
            resolve_boot_relative_path(boot, bad),
            PathBuf::from("/boot/vmlinuz-linux"),
            "failed to reject {bad:?}"
        );
    }
}

#[test]
fn kernel_matches_running_handles_exact_and_flavor_suffixes() {
    assert!(kernel_matches_running(
        "6.12.1-zen1-1-zen",
        "custom-pkg",
        Some("6.12.1-zen1-1-zen")
    ));
    assert!(kernel_matches_running("6.12.1-zen1-1-zen", "linux-zen", Some("")));
    assert!(kernel_matches_running("6.6.60-1-lts", "linux-lts", None));
    assert!(kernel_matches_running("6.12.1-hardened1-1", "linux-hardened", None));
    assert!(kernel_matches_running("6.12.1-arch1-1", "linux", None));
    assert!(!kernel_matches_running("6.12.1-zen1-1-zen", "linux", None));
    assert!(!kernel_matches_running("6.12.1-arch1-lts", "linux", None));
    assert!(!kernel_matches_running("6.12.1-arch1-zen", "linux", None));
    assert!(!kernel_matches_running("6.12.1-arch1-hardened", "linux", None));
    assert!(!kernel_matches_running("6.12.1-arch1-1", "other", None));
    assert!(!kernel_matches_running("", "linux", Some("6.12.1-arch1-1")));
    assert!(!kernel_matches_running("", "linux", Some("")));
}

#[test]
fn scan_systemd_boot_entries_parses_sanitizes_and_skips_symlinks() {
    let tmp = TempDir::new("sdboot-entries");
    assert!(scan_systemd_boot_entries(tmp.path(), "6.12.1-zen1-1-zen").is_empty());

    let loader = tmp.path().join("loader");
    let entries_dir = loader.join("entries");
    fs::create_dir_all(&entries_dir).unwrap();
    fs::write(loader.join("loader.conf"), "default arch-zen-*\n").unwrap();

    fs::write(
        entries_dir.join("arch-zen-1.conf"),
        "# comment\ntitle\u{0020}Arch\u{202E}\x07 Zen\nversion 6.12.1-zen1-1-zen\nlinux /vmlinuz-linux-zen\n",
    )
    .unwrap();
    fs::write(
        entries_dir.join("arch-fallback.conf"),
        "title \u{200B}\x07\nversion \u{FEFF}6.6.60-1-lts\nlinux /../../etc/passwd\n",
    )
    .unwrap();
    fs::write(entries_dir.join("bare.conf"), "options rw\n").unwrap();
    fs::write(entries_dir.join("ignored.txt"), "title Skip\n").unwrap();
    fs::create_dir_all(entries_dir.join("dir.conf")).unwrap();

    // Symlinked entry must be ignored by `read_string_bounded_strict(..., reject_symlinks = true)`.
    let ext = tmp.path().join("external.conf");
    fs::write(&ext, "title Sym\nlinux /vmlinuz-linux\n").unwrap();
    let _ = symlink(&ext, entries_dir.join("symlink.conf"));

    let entries = scan_systemd_boot_entries(tmp.path(), "6.12.1-zen1-1-zen");
    assert_eq!(entries.len(), 3);

    assert_eq!(entries[0].id, "arch-fallback.conf");
    assert_eq!(entries[0].display_name, "linux (6.6.60-1-lts)");
    assert_eq!(entries[0].vmlinuz_path, tmp.path().join("vmlinuz-linux"));
    assert!(!entries[0].is_default);
    assert!(!entries[0].is_running);

    assert_eq!(entries[1].id, "arch-zen-1.conf");
    assert_eq!(entries[1].display_name, "Arch Zen (6.12.1-zen1-1-zen)");
    assert_eq!(entries[1].vmlinuz_path, tmp.path().join("vmlinuz-linux-zen"));
    assert!(entries[1].is_default);
    assert!(entries[1].is_running);

    assert_eq!(entries[2].id, "bare.conf");
    assert_eq!(entries[2].display_name, "bare.conf");
    assert_eq!(entries[2].vmlinuz_path, tmp.path().join("vmlinuz-linux"));
}

#[test]
fn scan_arch_vmlinuz_kernels_uses_modules_fallback_and_sorts_linux_first() {
    let tmp = TempDir::new("modules");
    let boot = tmp.path().join("boot");
    let modules = tmp.path().join("modules");
    fs::create_dir_all(&boot).unwrap();
    fs::create_dir_all(modules.join("6.12.0-zen1-1-zen")).unwrap();
    fs::create_dir_all(modules.join("6.12.0-arch1-1")).unwrap();
    fs::create_dir_all(modules.join("6.6.50-1-lts")).unwrap();
    fs::write(modules.join("6.12.0-zen1-1-zen/pkgbase"), "linux-zen\n").unwrap();
    fs::write(modules.join("6.12.0-arch1-1/pkgbase"), "linux\n").unwrap();
    fs::write(modules.join("not-a-dir"), "ignored").unwrap();
    fs::create_dir_all(boot.join("vmlinuz-dir-ignored")).unwrap();
    fs::write(boot.join("vmlinuz-"), "ignored").unwrap();

    let entries = scan_arch_vmlinuz_kernels(&boot, &modules, "6.12.0-zen1-1-zen", Some("0"));
    assert_eq!(entries.len(), 3);
    assert_eq!(entries[0].id, "vmlinuz-linux");
    assert!(entries[0].is_default);
    assert!(!entries[0].is_running);
    assert_eq!(entries[1].id, "vmlinuz-linux-lts");
    assert_eq!(entries[2].id, "vmlinuz-linux-zen");
    assert!(entries[2].is_running);
}

#[test]
fn scan_arch_vmlinuz_kernels_rejects_invalid_pkgbase_and_handles_boot_only() {
    let tmp = TempDir::new("pkgbase-invalid");
    let boot = tmp.path().join("boot");
    let modules = tmp.path().join("modules");
    fs::create_dir_all(&boot).unwrap();
    fs::create_dir_all(modules.join("6.12.0-zen1-1-zen")).unwrap();
    fs::create_dir_all(modules.join("6.12.0-hardened1-1")).unwrap();
    fs::write(modules.join("6.12.0-zen1-1-zen/pkgbase"), "../../etc/passwd\n").unwrap();
    fs::write(
        modules.join("6.12.0-hardened1-1/pkgbase"),
        format!("{}\n", "a".repeat(65)),
    )
    .unwrap();
    fs::write(boot.join("vmlinuz-custom"), "").unwrap();

    // 64-byte valid pkgbase is accepted.
    let valid_64 = "p".repeat(64);
    fs::create_dir_all(modules.join("6.12.0-custom")).unwrap();
    fs::write(modules.join("6.12.0-custom/pkgbase"), format!("{valid_64}\n")).unwrap();

    let entries =
        scan_arch_vmlinuz_kernels(&boot, &modules, "6.12.0-zen1-1-zen", Some("vmlinuz-custom"));
    assert!(entries.iter().any(|k| k.id == "vmlinuz-linux-zen"));
    assert!(entries.iter().any(|k| k.id == "vmlinuz-linux-hardened"));
    assert!(entries.iter().any(|k| k.id == format!("vmlinuz-{valid_64}")));
    assert!(
        entries
            .iter()
            .any(|k| k.id == "vmlinuz-custom" && k.is_default && k.display_name == "custom")
    );
    assert!(!entries.iter().any(|k| k.id.contains("etc")));
}

#[test]
fn scan_snapper_configs_dir_filters_invalid_and_puts_root_first() {
    let tmp = TempDir::new("snapper");
    assert!(scan_snapper_configs_dir(&tmp.path().join("missing")).is_empty());

    let max_valid = "c".repeat(64);
    let too_long = "x".repeat(65);
    for name in [
        "home",
        "root",
        ".hidden",
        "bad name",
        "-flag",
        "data",
        "my_cfg-1",
        &max_valid,
        &too_long,
    ] {
        fs::write(tmp.path().join(name), "").unwrap();
    }
    assert_eq!(
        scan_snapper_configs_dir(tmp.path()),
        vec![
            "root".to_string(),
            max_valid,
            "data".to_string(),
            "home".to_string(),
            "my_cfg-1".to_string(),
        ]
    );
}

#[test]
fn probe_boot_and_kernels_in_detects_grub_systemd_boot_and_unknown() {
    let tmp = TempDir::new("runner");
    let boot = tmp.path().join("boot");
    let modules = tmp.path().join("modules");
    let snapper = tmp.path().join("snapper");
    let osrel = tmp.path().join("osrelease");
    let cmdline = tmp.path().join("cmdline");
    let grub = tmp.path().join("grub");
    let efivar = tmp.path().join("efivar");
    fs::create_dir_all(&boot).unwrap();
    fs::create_dir_all(modules.join("6.12.0-zen1-1-zen")).unwrap();
    fs::create_dir_all(&snapper).unwrap();
    fs::write(modules.join("6.12.0-zen1-1-zen/pkgbase"), "linux-zen\n").unwrap();
    fs::write(&osrel, "6.12.0-zen1-1-zen\u{202E}\x07\n").unwrap();
    fs::write(&cmdline, "quiet rw\u{200B}\x1b\n").unwrap();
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

    // `efivarfs` mentioning `systemd-boot` takes precedence over GRUB and falls back to modules.
    write_efivar_utf16(&efivar, "systemd-boot 257");
    fs::write(snapper.join("root"), "").unwrap();
    let sd_status = probe_boot_and_kernels_in(
        &BootProbePaths {
            boot_dir: &boot,
            etc_default_grub: &grub,
            modules_dir: &modules,
            osrelease_path: &osrel,
            cmdline_path: &cmdline,
            snapper_configs_dir: &snapper,
            efi_loader_info_path: Some(&efivar),
        },
        false,
    );
    assert_eq!(sd_status.bootloader, BootloaderKind::SystemdBoot);
    assert!(sd_status.snapper_available);
    assert_eq!(sd_status.snapper_configs, vec!["root".to_string()]);
    assert!(
        sd_status
            .installed_kernels
            .iter()
            .any(|k| k.id == "vmlinuz-linux-zen")
    );

    // Symlinked etc_default_grub must NOT classify bootloader as GRUB.
    let sym_grub = tmp.path().join("sym_grub");
    let _ = symlink(&grub, &sym_grub);
    let sym_status = probe_boot_and_kernels_in(
        &BootProbePaths {
            boot_dir: &tmp.path().join("empty_boot"),
            etc_default_grub: &sym_grub,
            modules_dir: &tmp.path().join("missing_modules"),
            osrelease_path: &tmp.path().join("missing_osrel"),
            cmdline_path: &tmp.path().join("missing_cmdline"),
            snapper_configs_dir: &tmp.path().join("missing_snapper"),
            efi_loader_info_path: Some(&tmp.path().join("missing_efivar")),
        },
        true,
    );
    assert_eq!(sym_status.bootloader, BootloaderKind::Unknown);
    assert!(sym_status.snapper_available);
    assert!(sym_status.installed_kernels.is_empty());
}
