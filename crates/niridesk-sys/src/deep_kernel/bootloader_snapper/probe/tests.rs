//! Isolated menu parser, display, path and fallback inventory fixtures.
//! No host firmware, services, configuration or boot secrets are read.

use std::env;
use std::fs;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use super::config_parse::{parse_efi_loader_info, parse_grub_var, resolve_boot_relative_path};
use super::kernel_scan::{scan_installed, scan_systemd_boot_entries};
use super::snapper_probe::scan_snapper_configs_dir;
use super::{MAX_BOOT_CONFIG_BYTES, MAX_EFIVAR_BYTES};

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
    let mut raw = vec![0x06, 0x00, 0x00, 0x00];
    for ch in text.encode_utf16() {
        raw.extend_from_slice(&ch.to_le_bytes());
    }
    raw.extend_from_slice(&[0, 0]);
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
    assert_eq!(
        parse_grub_var(sample, "GRUB_MIDWORD").as_deref(),
        Some("foo#bar")
    );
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
    assert_eq!(
        parse_grub_var(sample, "UNCLOSED").as_deref(),
        Some("\"hello")
    );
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
fn scan_snapper_configs_dir_filters_invalid_and_puts_root_first() {
    let tmp = TempDir::new("snapper");
    assert!(scan_snapper_configs_dir(&tmp.path().join("missing")).is_empty());

    let max_valid = "c".repeat(64);
    let too_long = "x".repeat(65);
    for name in [
        "home", "root", ".hidden", "bad name", "-flag", "data", "my_cfg-1", &max_valid, &too_long,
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
fn loader_info_rejects_trailing_garbage_symlinks_and_disguised_controls() {
    let tmp = TempDir::new("info");
    let path = tmp.path().join("efi");
    write_efivar_utf16(&path, "systemd-boot 257");
    assert_eq!(
        parse_efi_loader_info(&path).as_deref(),
        Some("systemd-boot 257")
    );
    let wrapped = tmp.path().join("alias");
    symlink(&path, &wrapped).unwrap();
    assert!(parse_efi_loader_info(&wrapped).is_none());
    for c in ALL_17_BIDI_CHARS
        .into_iter()
        .chain(all_65_c0_c1_controls())
        .chain(ALL_18_NON_CONTROL_UNICODE_WS)
    {
        write_efivar_utf16(&path, &format!("system{c}d-boot 257"));
        assert_eq!(parse_efi_loader_info(&path), None);
    }
    for raw in [
        vec![6, 0, 0, 0],
        vec![6, 0, 0, 0, b'a', 0],
        vec![6, 0, 0, 0, b'a', 0, 0],
        vec![6, 0, 0, 0, 0, 0, 1, 0],
        vec![0; MAX_EFIVAR_BYTES + 1],
    ] {
        fs::write(&path, raw).unwrap();
        assert!(parse_efi_loader_info(&path).is_none());
    }
}

#[test]
fn malformed_bls_paths_never_fall_back_to_an_unrelated_image() {
    let tmp = TempDir::new("bls");
    let dir = tmp.path().join("loader/entries");
    fs::create_dir_all(&dir).unwrap();
    let source = tmp.path().join("other");
    fs::write(&source, "title Fake\nlinux /vmlinuz\n").unwrap();
    symlink(&source, dir.join("symlink.conf")).unwrap();
    fs::write(
        dir.join("giant.conf"),
        "A".repeat(MAX_BOOT_CONFIG_BYTES + 1),
    )
    .unwrap();
    fs::write(dir.join("bare.conf"), "options rw\n").unwrap();
    for (i, path) in [
        "//evil",
        "../outside",
        "/a/../wrong",
        "/./a",
        "/empty/",
        "/a\\b",
        "relative",
        "",
        "/a\0x",
    ]
    .into_iter()
    .enumerate()
    {
        assert!(resolve_boot_relative_path(tmp.path(), path).is_none());
        fs::write(
            dir.join(format!("bad-{i}.conf")),
            format!("title Invalid\nlinux {path}\n"),
        )
        .unwrap();
    }
    fs::write(
        dir.join("good.conf"),
        "title Arch\u{200b}\u{7} Zen\nversion 6.1\nlinux /vmlinuz-zen\noptions secret=hidden\n",
    )
    .unwrap();
    let rows = scan_systemd_boot_entries(tmp.path());
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].display_name, "Arch Zen (6.1)");
    assert_eq!(rows[0].vmlinuz_path, tmp.path().join("vmlinuz-zen"));
    assert!(!rows[0].is_default && !rows[0].is_running);
    assert!(!format!("{rows:?}").contains("hidden"));
}

#[test]
fn installed_versions_are_distinct_and_only_exact_release_matches() {
    let tmp = TempDir::new("modules");
    let boot = tmp.path().join("boot");
    let mods = tmp.path().join("modules");
    for version in ["6.1.1-arch1", "6.1.2-arch1"] {
        fs::create_dir_all(mods.join(version)).unwrap();
        fs::write(mods.join(version).join("pkgbase"), "custom-kernel\n").unwrap();
    }
    let empty = scan_installed(&boot, &mods, "6.1.3-arch1");
    assert_eq!(empty.len(), 2);
    assert!(empty.iter().all(|entry| !entry.is_default
        && !entry.is_running
        && entry.vmlinuz_path.as_os_str().is_empty()));
    fs::create_dir(&boot).unwrap();
    fs::write(boot.join("vmlinuz-example"), "image").unwrap();
    symlink(boot.join("vmlinuz-example"), boot.join("vmlinuz-link")).unwrap();
    fs::create_dir(mods.join("malformed")).unwrap();
    fs::write(mods.join("malformed/pkgbase"), "../../evil\n").unwrap();
    let installed = scan_installed(&boot, &mods, "6.1.2-arch1");
    assert_eq!(installed.len(), 3);
    assert_eq!(
        installed.iter().find(|v| v.is_running).unwrap().id,
        "6.1.2-arch1"
    );
    assert!(!installed.iter().any(|v| v.is_default));
}
