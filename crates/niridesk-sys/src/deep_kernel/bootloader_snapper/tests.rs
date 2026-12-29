//! Synthetic menu and kernel inventories plus the independent Snapper
//! argument contract. No real boot, command line or service is probed.

use std::env;
use std::fs;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use super::polkit_ops::{build_snapper_create_polkit_args, is_valid_snapper_config_name};
use super::probe::{
    BootProbePaths, BootloaderKind, MAX_BOOT_CONFIG_BYTES, MAX_EFIVAR_BYTES,
    probe_boot_and_kernels_in,
};
use crate::deep_kernel::is_bidi_or_control;
type SnapperRejectPair = (&'static str, &'static str);

/// Canonical 17 Unicode Bidi override/isolate/mark and invisible format code points.
const ALL_17_BIDI_CHARS: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}',
    '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
    '\u{FEFF}',
];

static TEMP_SEQ: AtomicU64 = AtomicU64::new(0);

const _: () = {
    assert!(MAX_EFIVAR_BYTES == 64 * 1024);
    assert!(MAX_BOOT_CONFIG_BYTES == 512 * 1024);
    assert!(MAX_EFIVAR_BYTES < MAX_BOOT_CONFIG_BYTES);
    assert!(ALL_17_BIDI_CHARS.len() == 17);
};

/// RAII temporary directory removed automatically on drop (including test panics).
struct TempDir(PathBuf);

impl TempDir {
    fn new(tag: &str) -> Self {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let path = env::temp_dir().join(format!(
            "niridesk-bl-{tag}-{}-{nanos}-{seq}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).expect("create temp test dir");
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

struct ProbeFixture {
    boot_dir: PathBuf,
    etc_default_grub: PathBuf,
    modules_dir: PathBuf,
    osrelease_path: PathBuf,
    cmdline_path: PathBuf,
    snapper_configs_dir: PathBuf,
    efi_loader_info_path: Option<PathBuf>,
}

impl ProbeFixture {
    fn new(tmp: &TempDir) -> Self {
        let base = tmp.path();
        let boot_dir = base.join("boot");
        let modules_dir = base.join("modules");
        let snapper_configs_dir = base.join("snapper_configs");
        let osrelease_path = base.join("osrelease");
        let cmdline_path = base.join("cmdline");
        fs::create_dir_all(&boot_dir).expect("create boot dir");
        fs::create_dir_all(&modules_dir).expect("create modules dir");
        fs::create_dir_all(&snapper_configs_dir).expect("create snapper dir");
        fs::write(&osrelease_path, "6.12.0-arch1-1\n").expect("write osrelease");
        fs::write(&cmdline_path, "quiet\n").expect("write cmdline");
        Self {
            boot_dir,
            etc_default_grub: base.join("grub"),
            modules_dir,
            osrelease_path,
            cmdline_path,
            snapper_configs_dir,
            efi_loader_info_path: None,
        }
    }

    fn paths(&self) -> BootProbePaths<'_> {
        BootProbePaths {
            boot_dir: &self.boot_dir,
            etc_default_grub: &self.etc_default_grub,
            modules_dir: &self.modules_dir,
            osrelease_path: &self.osrelease_path,
            cmdline_path: &self.cmdline_path,
            snapper_configs_dir: &self.snapper_configs_dir,
            efi_loader_info_path: self.efi_loader_info_path.as_deref(),
        }
    }
}

fn encode_efivar_utf16le(text: &str) -> Vec<u8> {
    let mut raw = vec![0x06, 0x00, 0x00, 0x00];
    for unit in text.encode_utf16() {
        raw.extend_from_slice(&unit.to_le_bytes());
    }
    raw.extend_from_slice(&[0x00, 0x00]);
    raw
}

#[test]
fn const_invariants_and_canonical_bidi_table_match_predicate() {
    const {
        assert!(MAX_EFIVAR_BYTES == 65_536);
        assert!(MAX_BOOT_CONFIG_BYTES == 524_288);
    }
    for pair in ALL_17_BIDI_CHARS.windows(2) {
        assert!(pair[0] < pair[1], "bidi table must be strictly sorted");
    }
    for ch in ALL_17_BIDI_CHARS {
        assert!(is_bidi_or_control(ch), "missing bidi char {ch:?}");
    }
    for ch in ('\u{0000}'..='\u{001F}')
        .chain(std::iter::once('\u{007F}'))
        .chain('\u{0080}'..='\u{009F}')
    {
        assert!(is_bidi_or_control(ch), "missing control char {ch:?}");
    }
}

#[test]
fn snapper_allowlist_and_polkit_args_enforce_bidi_control_and_byte_boundaries() {
    let cfg_64 = "a".repeat(64);
    let cfg_65 = "a".repeat(65);
    assert!(is_valid_snapper_config_name("root"));
    assert!(is_valid_snapper_config_name("home_1-a"));
    assert!(is_valid_snapper_config_name(&cfg_64));
    for cfg in ["a.b", "arch.vol", "os.root_2.vol3"] {
        assert!(is_valid_snapper_config_name(cfg));
        let args = build_snapper_create_polkit_args(cfg, "pre-update").unwrap();
        assert_eq!(&args[1..4], ["-c", cfg, "create"]);
    }
    for bad_cfg in [
        "",
        "-x",
        &cfg_65,
        ".",
        "..",
        ".root",
        "root.",
        "a..b",
        "../root",
        "a/../b",
        "-c.root",
        "a/b",
        "a\\b",
        "a b",
        "a,b",
        "a\tb",
        "a\0b",
        "配置",
        "a\u{202E}b",
        "a\x07b",
    ] {
        assert!(
            !is_valid_snapper_config_name(bad_cfg),
            "should reject snapper config {bad_cfg:?}"
        );
    }

    // Never normalize a distinct config name into the selected target.
    assert!(build_snapper_create_polkit_args("  root  ", "pre-update").is_err());
    let argv =
        build_snapper_create_polkit_args("root", "  pre-update  ").expect("valid snapper args");
    assert_eq!(
        argv,
        vec![
            "snapper",
            "-c",
            "root",
            "create",
            "--print-number",
            "--description",
            "pre-update",
        ]
    );

    // Character-count boundary (`1..=200` Unicode scalar values, with 800-byte argv sanity cap).
    let desc_200_ascii = "x".repeat(200);
    let desc_201_ascii = "x".repeat(201);
    assert!(build_snapper_create_polkit_args("root", &desc_200_ascii).is_ok());
    assert!(build_snapper_create_polkit_args("root", &desc_201_ascii).is_err());
    let desc_67_cjk = "备".repeat(67); // 67 chars, 201 UTF-8 bytes
    let desc_200_cjk = "备".repeat(200); // 200 chars, 600 UTF-8 bytes
    let desc_201_cjk = "备".repeat(201); // 201 chars, 603 UTF-8 bytes
    assert!(build_snapper_create_polkit_args("root", &desc_67_cjk).is_ok());
    assert!(build_snapper_create_polkit_args("root", &desc_200_cjk).is_ok());
    assert!(build_snapper_create_polkit_args("root", &desc_201_cjk).is_err());
    let desc_200_emoji = "🐧".repeat(200); // 200 chars, 800 UTF-8 bytes
    let desc_201_emoji = "🐧".repeat(201); // 201 chars, 804 UTF-8 bytes
    assert!(build_snapper_create_polkit_args("root", &desc_200_emoji).is_ok());
    assert!(build_snapper_create_polkit_args("root", &desc_201_emoji).is_err());

    let reject_pairs: [SnapperRejectPair; 3] =
        [("root", ""), ("root", "   "), ("bad\u{202E}\x07cfg", "ok")];
    for (cfg, desc) in reject_pairs {
        let err = build_snapper_create_polkit_args(cfg, desc)
            .expect_err("invalid snapper pair must fail")
            .to_string();
        assert!(err.chars().all(|c| !is_bidi_or_control(c)));
    }

    for ch in ALL_17_BIDI_CHARS {
        let desc = format!("pre{ch}snap");
        assert!(
            build_snapper_create_polkit_args("root", &desc).is_err(),
            "bidi char {ch:?} must be rejected in description"
        );
        let cfg = format!("cfg{ch}name");
        let cfg_err = build_snapper_create_polkit_args(&cfg, "ok")
            .expect_err("bidi char must be rejected in config")
            .to_string();
        assert!(!cfg_err.contains(ch));
    }

    for ch in ('\u{0000}'..='\u{001F}')
        .chain(std::iter::once('\u{007F}'))
        .chain('\u{0080}'..='\u{009F}')
    {
        let desc = format!("snap{ch}desc");
        assert!(
            build_snapper_create_polkit_args("root", &desc).is_err(),
            "control char {ch:?} must be rejected in description"
        );
    }
}

#[test]
fn menu_evidence_never_comes_from_a_generator_input_or_stale_bls_directory() {
    let tmp = TempDir::new("generated");
    let mut fx = ProbeFixture::new(&tmp);
    fs::write(
        &fx.etc_default_grub,
        "GRUB_DEFAULT=0\nGRUB_SAVEDEFAULT=true\n",
    )
    .unwrap();
    fs::write(&fx.cmdline_path, "private-token=never-display").unwrap();
    fs::create_dir_all(fx.boot_dir.join("loader/entries")).unwrap();
    let status = probe_boot_and_kernels_in(&fx.paths(), false);
    assert_eq!(status.bootloader, BootloaderKind::Unknown);
    assert!(status.installed_kernels.is_empty());
    assert!(status.cmdline.is_empty() && status.grub_default_entry.is_none());
    fs::create_dir_all(fx.boot_dir.join("grub")).unwrap();
    let file = fx.boot_dir.join("grub/grub.cfg");
    fs::write(&file,"set default=second\nmenuentry 'Linux' --id first {\nlinux /vmlinuz-a\n}\nmenuentry 'Linux' --id second {\nlinux /vmlinuz-b\n}\n").unwrap();
    let status = probe_boot_and_kernels_in(&fx.paths(), false);
    assert_eq!(status.installed_kernels.len(), 2);
    assert!(!status.installed_kernels[0].is_default && status.installed_kernels[1].is_default);
    assert_eq!(status.grub_default_entry.as_deref(), Some("second"));
    let efi = tmp.path().join("LoaderInfo");
    fx.efi_loader_info_path = Some(efi.clone());
    fs::write(&efi, encode_efivar_utf16le("GRUB 2.12")).unwrap();
    fs::write(
        fx.boot_dir.join("loader/entries/example.conf"),
        "title Another\nlinux /vmlinuz\n",
    )
    .unwrap();
    let grub = probe_boot_and_kernels_in(&fx.paths(), false);
    assert_eq!(grub.bootloader, BootloaderKind::Grub);
    assert_eq!(grub.installed_kernels.len(), 2);
    fs::write(&efi, encode_efivar_utf16le("systemd-boot 258")).unwrap();
    let bls = probe_boot_and_kernels_in(&fx.paths(), false);
    assert_eq!(bls.bootloader, BootloaderKind::SystemdBoot);
    assert_eq!(bls.installed_kernels.len(), 1);
    assert!(!bls.installed_kernels[0].is_default);
    fs::write(&efi, encode_efivar_utf16le("not-systemd-boot 258")).unwrap();
    let ambiguous = probe_boot_and_kernels_in(&fx.paths(), false);
    assert_eq!(ambiguous.bootloader, BootloaderKind::Unknown);
    assert_eq!(ambiguous.installed_kernels.len(), 3);
    assert!(!ambiguous.installed_kernels.iter().any(|k| k.is_default));
}

#[test]
fn hostile_links_and_oversize_files_do_not_invent_a_menu_or_affect_snapper() {
    let tmp = TempDir::new("hostile");
    let fx = ProbeFixture::new(&tmp);
    fs::write(fx.snapper_configs_dir.join("root"), "SUBVOLUME=/").unwrap();
    let fake = tmp.path().join("fake");
    fs::write(&fake, "set default=0\nmenuentry 'Fake' {\nlinux /path\n}\n").unwrap();
    fs::create_dir(fx.boot_dir.join("grub")).unwrap();
    symlink(&fake, fx.boot_dir.join("grub/grub.cfg")).unwrap();
    symlink(tmp.path(), fx.boot_dir.join("loader")).unwrap();
    let menu = probe_boot_and_kernels_in(&fx.paths(), false);
    assert!(menu.installed_kernels.is_empty());
    assert!(menu.snapper_available);
    assert_eq!(menu.snapper_configs, ["root"]);
    fs::remove_file(fx.boot_dir.join("grub/grub.cfg")).unwrap();
    fs::write(
        fx.boot_dir.join("grub/grub.cfg"),
        "x".repeat(4 * 1024 * 1024 + 1),
    )
    .unwrap();
    assert!(
        probe_boot_and_kernels_in(&fx.paths(), false)
            .installed_kernels
            .is_empty()
    );
}
