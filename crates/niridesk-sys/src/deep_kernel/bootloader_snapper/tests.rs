//! Pure-Rust security, boundary, symlink, and traversal tests for `bootloader_snapper`.
//!
//! - **What this file owns**:
//!   - Compile-time (`const _: ()`) bounds checks on config/efivar size limits and Bidi table.
//!   - Shell-injection neutralization, all-17-Bidi/C0/C1 stripping, and lossless key patching
//!     for `grub_patch`.
//!   - Allowlist rejections (including invalid kernel IDs via `set_default_kernel_via_polkit`
//!     before any host probe), Snapper char-length/byte-cap/control/Bidi checks, and Polkit script
//!     hardening invariants for `polkit_ops`.
//!   - Isolated RAII temp-dir tests for traversal, Bidi/control sanitization, symlinks,
//!     oversized files, malformed `efivarfs` payloads, and precedence rules in `probe`.
//! - **Does NOT own**: Live `pkexec` mutations, host `/boot` reads, or production code changes.
//! - **Isolation**: Zero hardcoded host paths, zero `env::set_var`, RAII temp dir cleanup on drop.

use std::env;
use std::fs;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use super::grub_patch::{format_grub_value, patch_grub_default_line, patch_grub_key_line};
use super::polkit_ops::{
    GRUB_DEFAULT_PKEXEC_SCRIPT, build_snapper_create_polkit_args, is_valid_snapper_config_name,
    set_default_kernel_via_polkit,
};
use super::probe::{
    BootProbePaths, BootloaderKind, MAX_BOOT_CONFIG_BYTES, MAX_EFIVAR_BYTES, parse_grub_var,
    probe_boot_and_kernels_in,
};
use crate::deep_kernel::is_bidi_or_control;
use crate::system_ops::{SystemOpsError, validate_ini_or_conf_text};

type GrubPatchCase = (&'static str, &'static str, &'static str);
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
    assert!(GRUB_DEFAULT_PKEXEC_SCRIPT.len() > 64);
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
    let mut raw = vec![0x07, 0x00, 0x00, 0x00];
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
fn format_grub_value_neutralizes_shell_expansion_all_17_bidi_and_controls() {
    let mut hostile = String::from("Arch $(id) `reboot` $HOME \"q\" \\s");
    hostile.extend(ALL_17_BIDI_CHARS);
    for ch in ('\u{0000}'..='\u{001F}')
        .chain(std::iter::once('\u{007F}'))
        .chain('\u{0080}'..='\u{009F}')
    {
        hostile.push(ch);
    }
    hostile.push_str("end");

    let formatted = format_grub_value(&hostile);
    assert_eq!(
        formatted,
        "\"Arch \\$(id) \\`reboot\\` \\$HOME \\\"q\\\" \\\\send\""
    );
    let patched = patch_grub_default_line("# c\nGRUB_DEFAULT=0\n", &hostile);
    assert!(patched.contains(&format!("GRUB_DEFAULT={formatted}\n")));
    validate_ini_or_conf_text(&patched).expect("patched grub config must remain valid");

    // Safe bare tokens remain unquoted; empty/invisible-only becomes empty quotes; CJK is quoted.
    assert_eq!(format_grub_value("0"), "0");
    assert_eq!(format_grub_value("arch_zen-1"), "arch_zen-1");
    assert_eq!(format_grub_value(""), "\"\"");
    assert_eq!(format_grub_value("\u{202E}\x00\r\n"), "\"\"");
    assert_eq!(format_grub_value("\\\""), "\"\\\\\\\"\"");
    assert_eq!(format_grub_value("高级选项 $(id)"), "\"高级选项 \\$(id)\"");
}

#[test]
fn patch_grub_default_line_handles_duplicates_comments_prefixes_and_newlines() {
    const CASES: [GrubPatchCase; 6] = [
        ("", "0", "GRUB_DEFAULT=0\n"),
        (
            "GRUB_TIMEOUT=5",
            "0",
            "GRUB_TIMEOUT=5\nGRUB_DEFAULT=0\n",
        ),
        (
            "GRUB_DEFAULT_CUSTOM=keep\nGRUB_DEFAULT=1\n",
            "arch-zen",
            "GRUB_DEFAULT_CUSTOM=keep\nGRUB_DEFAULT=arch-zen\n",
        ),
        (
            "# header\n  # GRUB_DEFAULT=saved\nGRUB_CMDLINE_LINUX_DEFAULT=\"quiet\"\n",
            "0",
            "# header\nGRUB_DEFAULT=0\nGRUB_CMDLINE_LINUX_DEFAULT=\"quiet\"\n",
        ),
        (
            "GRUB_DEFAULT=0\n  GRUB_DEFAULT=1\n#GRUB_DEFAULT=2\n",
            "linux-lts",
            "GRUB_DEFAULT=linux-lts\n#GRUB_DEFAULT=1\n#GRUB_DEFAULT=2\n",
        ),
        (
            "GRUB_TIMEOUT=3\r\nGRUB_DEFAULT=0\r\n",
            "0",
            "GRUB_TIMEOUT=3\nGRUB_DEFAULT=0\n",
        ),
    ];
    for (existing, val, want) in CASES {
        assert_eq!(
            patch_grub_default_line(existing, val),
            want,
            "existing={existing:?} val={val:?}"
        );
    }

    let saved = patch_grub_key_line("GRUB_SAVEDEFAULT=true\n", "GRUB_SAVEDEFAULT", "false");
    assert_eq!(saved, "GRUB_SAVEDEFAULT=false\n");
    validate_ini_or_conf_text(&saved).expect("patched GRUB_SAVEDEFAULT must remain valid");
}

#[test]
fn parse_grub_var_round_trips_quoted_hash_and_shell_escapes() {
    let simple = patch_grub_default_line("", "Arch Linux");
    assert_eq!(
        parse_grub_var(&simple, "GRUB_DEFAULT").as_deref(),
        Some("Arch Linux")
    );

    let with_hash = format!("{} # trailing comment\n", patch_grub_default_line("", "Arch #1").trim_end());
    assert_eq!(
        parse_grub_var(&with_hash, "GRUB_DEFAULT").as_deref(),
        Some("Arch #1")
    );

    let escaped_cases = [
        "Arch $x",
        "Arch $(id) `reboot` $HOME \"q\" \\s",
        "Arch #1 \"quoted\" \\\\ `$USER`",
        "trailing\\",
        "\\\"only-escapes\\\"",
        "",
    ];
    for val in escaped_cases {
        let line = format!("{} # comment\n", patch_grub_default_line("", val).trim_end());
        assert_eq!(
            parse_grub_var(&line, "GRUB_DEFAULT").as_deref(),
            Some(val),
            "round-trip mismatch for {val:?} via {line:?}"
        );
    }

    // Single quotes preserve `#` and backslashes strictly literally.
    assert_eq!(
        parse_grub_var("GRUB_DEFAULT='Arch #1 \\$x \\\"q\\\"' # comment\n", "GRUB_DEFAULT")
            .as_deref(),
        Some("Arch #1 \\$x \\\"q\\\"")
    );
    // Double-quoted backslash before non-special char stays literal; escaped quote stays inside.
    assert_eq!(
        parse_grub_var("GRUB_DEFAULT=\"a\\nb #1\" # c\n", "GRUB_DEFAULT").as_deref(),
        Some("a\\nb #1")
    );
    assert_eq!(
        parse_grub_var("GRUB_DEFAULT=\"a\\\\\" # c\n", "GRUB_DEFAULT").as_deref(),
        Some("a\\")
    );
    // Unquoted `#` inside a word is literal; escaped `\#` is literal.
    assert_eq!(
        parse_grub_var("GRUB_DEFAULT=Arch#1 # comment\n", "GRUB_DEFAULT").as_deref(),
        Some("Arch#1")
    );
    // Mismatched/compound quotes are not naively stripped.
    assert_eq!(
        parse_grub_var("GRUB_DEFAULT=\"a\" \"b\"\n", "GRUB_DEFAULT").as_deref(),
        Some("\"a\" \"b\"")
    );
    assert_eq!(
        parse_grub_var("GRUB_DEFAULT='a' 'b'\n", "GRUB_DEFAULT").as_deref(),
        Some("'a' 'b'")
    );
}

#[test]
fn set_default_kernel_rejects_invalid_ids_before_any_host_probe() {
    let long_id = "k".repeat(129);
    let mut bad_ids: Vec<String> = vec![
        String::new(),
        "   ".into(),
        "-flag".into(),
        "--set-default".into(),
        long_id,
        "a/b".into(),
        "../vmlinuz".into(),
        "a;id".into(),
        "linux 中文".into(),
        "a\x00b".into(),
        "a\x07b".into(),
        "a\nb".into(),
        "a\rb".into(),
        "a\tb".into(),
        "a\x1bb".into(),
        "a\x7fb".into(),
        "a\u{0085}b".into(),
    ];
    for ch in ALL_17_BIDI_CHARS {
        bad_ids.push(format!("linux{ch}zen"));
    }

    for bad in &bad_ids {
        let err = set_default_kernel_via_polkit(bad)
            .expect_err("invalid kernel id must fail validation immediately");
        match err {
            SystemOpsError::Validation(msg) => {
                assert!(
                    msg.chars().all(|c| !is_bidi_or_control(c)),
                    "validation message leaked control/bidi for {bad:?}: {msg:?}"
                );
            }
            other => panic!("expected Validation error for {bad:?}, got {other:?}"),
        }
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
        "", "-x", &cfg_65, ".", "..", ".root", "root.", "a..b", "../root", "a/../b",
        "-c.root", "a/b", "a\\b", "a b", "a,b", "a\tb", "a\0b", "配置", "a\u{202E}b", "a\x07b",
    ] {
        assert!(
            !is_valid_snapper_config_name(bad_cfg),
            "should reject snapper config {bad_cfg:?}"
        );
    }

    // Never normalize a distinct config name into the selected target.
    assert!(build_snapper_create_polkit_args("  root  ", "pre-update").is_err());
    let argv = build_snapper_create_polkit_args("root", "  pre-update  ")
        .expect("valid snapper args");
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

    let reject_pairs: [SnapperRejectPair; 3] = [
        ("root", ""),
        ("root", "   "),
        ("bad\u{202E}\x07cfg", "ok"),
    ];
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
fn grub_default_pkexec_script_enforces_hardening_guards() {
    assert!(GRUB_DEFAULT_PKEXEC_SCRIPT.starts_with("umask 077;"));
    for required in [
        "trap cleanup EXIT;",
        "rm -f -- \"$orig\"",
        "rm -f -- \"$newcfg\"",
        "if [ -L /etc/default/grub ] || [ -L /boot/grub/grub.cfg ]; then",
        "orig=$(mktemp);",
        "mktemp /boot/grub/grub.cfg.niridesk.XXXXXX",
        "[ -s \"$newcfg\" ] && [ ! -L \"$newcfg\" ]",
        "mv -f \"$newcfg\" /boot/grub/grub.cfg",
        "install -Dm0644 \"$orig\" /etc/default/grub",
    ] {
        assert!(
            GRUB_DEFAULT_PKEXEC_SCRIPT.contains(required),
            "missing script guard: {required}"
        );
    }
}

#[test]
fn systemd_boot_scan_rejects_traversal_symlinks_oversized_and_sanitizes_bidi() {
    let tmp = TempDir::new("sd-hardening");
    let fx = ProbeFixture::new(&tmp);
    let entries_dir = fx.boot_dir.join("loader/entries");
    fs::create_dir_all(&entries_dir).expect("create loader entries");

    let mut hostile_cmdline = String::from("quiet\u{202E}");
    hostile_cmdline.extend(ALL_17_BIDI_CHARS);
    hostile_cmdline.push_str("\x07\x1b rw");
    fs::write(&fx.cmdline_path, &hostile_cmdline).expect("write cmdline");
    let mut hostile_osrelease = String::from("6.12.0");
    hostile_osrelease.extend(ALL_17_BIDI_CHARS);
    hostile_osrelease.push_str("\x07\x1b-arch1-1");
    fs::write(&fx.osrelease_path, &hostile_osrelease).expect("write osrelease");

    let real_loader_conf = tmp.path().join("real_loader.conf");
    fs::write(&real_loader_conf, "default bad-abs.conf\n").expect("write real loader.conf");
    symlink(&real_loader_conf, fx.boot_dir.join("loader/loader.conf"))
        .expect("symlink loader.conf");

    let mut hostile_title = String::from("Arch");
    hostile_title.extend(ALL_17_BIDI_CHARS);
    hostile_title.push_str("\x07\x1b Title");
    let mut hostile_ver = String::from("6.12.0");
    hostile_ver.extend(ALL_17_BIDI_CHARS);
    hostile_ver.push_str("\x07-arch1-1");

    fs::write(
        entries_dir.join("bad-abs.conf"),
        format!("title {hostile_title}\nversion {hostile_ver}\nlinux /../../etc/passwd\n"),
    )
    .expect("write bad-abs.conf");
    fs::write(
        entries_dir.join("bad-rel.conf"),
        "title Rel Escape\nlinux relative/../../etc/shadow\n",
    )
    .expect("write bad-rel.conf");
    fs::write(
        entries_dir.join("bad-root.conf"),
        "title Root Only\nlinux /\n",
    )
    .expect("write bad-root.conf");

    // Non-.conf file and directory named `dir.conf/` must be ignored.
    fs::write(entries_dir.join("ignored.txt"), "title Ignored\n").expect("write ignored.txt");
    fs::create_dir_all(entries_dir.join("dir.conf")).expect("create dir.conf");

    // Symlinked entry `.conf` and oversized entry `.conf` must both be skipped.
    let real_entry = tmp.path().join("real_sym_entry.conf");
    fs::write(&real_entry, "title Sym Entry\nlinux /vmlinuz-linux-zen\n").expect("write real");
    symlink(&real_entry, entries_dir.join("symlink.conf")).expect("symlink entry");

    let oversized = format!("title Huge\n# {}\n", "A".repeat(MAX_BOOT_CONFIG_BYTES));
    fs::write(entries_dir.join("oversized.conf"), oversized).expect("write oversized entry");

    let status = probe_boot_and_kernels_in(&fx.paths(), false);
    assert_eq!(status.bootloader, BootloaderKind::SystemdBoot);
    assert!(
        status.running_kernel.chars().all(|c| !is_bidi_or_control(c)),
        "running_kernel leaked bidi/control: {:?}",
        status.running_kernel
    );
    assert_eq!(status.running_kernel, "6.12.0-arch1-1");
    assert!(
        status.cmdline.chars().all(|c| !is_bidi_or_control(c)),
        "cmdline leaked bidi/control: {:?}",
        status.cmdline
    );
    assert_eq!(status.cmdline, "quiet rw");

    let ids: Vec<&str> = status.installed_kernels.iter().map(|k| k.id.as_str()).collect();
    assert_eq!(ids, vec!["bad-abs.conf", "bad-rel.conf", "bad-root.conf"]);
    for entry in &status.installed_kernels {
        assert_eq!(entry.vmlinuz_path, fx.boot_dir.join("vmlinuz-linux"));
        // Symlinked loader.conf was rejected by `read_string_bounded_strict(..., true)`.
        assert!(!entry.is_default, "symlinked loader.conf must not mark default");
    }
    assert_eq!(
        status.installed_kernels[0].display_name,
        "Arch Title (6.12.0-arch1-1)"
    );
}

#[test]
fn probe_handles_symlink_and_oversized_grub_malformed_efivar_and_snapper_filters() {
    let tmp = TempDir::new("grub-efivar");
    let mut fx = ProbeFixture::new(&tmp);

    // Symlinked etc_default_grub, grub/grub.cfg, and loader/loader.conf must not be treated as
    // valid regular bootloader configs.
    let real_grub = tmp.path().join("real_grub");
    fs::write(&real_grub, "GRUB_DEFAULT=\"linux-zen\"\n").expect("write real_grub");
    symlink(&real_grub, &fx.etc_default_grub).expect("symlink grub");
    let sym_status = probe_boot_and_kernels_in(&fx.paths(), false);
    assert_eq!(sym_status.bootloader, BootloaderKind::Unknown);
    assert_eq!(sym_status.grub_default_entry, None);

    let grub_cfg_dir = fx.boot_dir.join("grub");
    fs::create_dir_all(&grub_cfg_dir).expect("create boot/grub");
    symlink(&real_grub, grub_cfg_dir.join("grub.cfg")).expect("symlink grub.cfg");
    assert_eq!(
        probe_boot_and_kernels_in(&fx.paths(), false).bootloader,
        BootloaderKind::Unknown
    );
    fs::remove_file(grub_cfg_dir.join("grub.cfg")).expect("remove grub.cfg symlink");

    let loader_dir = fx.boot_dir.join("loader");
    fs::create_dir_all(&loader_dir).expect("create boot/loader");
    symlink(&real_grub, loader_dir.join("loader.conf")).expect("symlink loader.conf");
    assert_eq!(
        probe_boot_and_kernels_in(&fx.paths(), false).bootloader,
        BootloaderKind::Unknown
    );
    fs::remove_file(loader_dir.join("loader.conf")).expect("remove loader.conf symlink");

    // Oversized etc_default_grub (> MAX_BOOT_CONFIG_BYTES): config read rejected -> None.
    fs::remove_file(&fx.etc_default_grub).expect("remove symlink");
    let huge_grub = format!(
        "GRUB_DEFAULT=0\n# {}\n",
        "B".repeat(MAX_BOOT_CONFIG_BYTES)
    );
    fs::write(&fx.etc_default_grub, huge_grub).expect("write oversized grub");
    let huge_status = probe_boot_and_kernels_in(&fx.paths(), false);
    assert_eq!(huge_status.bootloader, BootloaderKind::Grub);
    assert_eq!(huge_status.grub_default_entry, None);

    // Malformed / oversized efivarfs LoaderInfo payloads with no grub/systemd-boot files.
    fs::remove_file(&fx.etc_default_grub).expect("remove oversized grub");
    let efi_path = tmp.path().join("LoaderInfo");
    fx.efi_loader_info_path = Some(efi_path.clone());

    let mut bidi_efi = String::from("systemd-boot");
    bidi_efi.extend(ALL_17_BIDI_CHARS);
    bidi_efi.push_str("\x07 257");
    fs::write(&efi_path, encode_efivar_utf16le(&bidi_efi)).expect("write bidi efi");
    assert_eq!(
        probe_boot_and_kernels_in(&fx.paths(), false).bootloader,
        BootloaderKind::SystemdBoot
    );

    let malformed_efivars: Vec<Vec<u8>> = vec![
        vec![0x07, 0x00, 0x00],                              // shorter than 4-byte attr header
        vec![0x07, 0x00, 0x00, 0x00],                        // attr header only
        vec![0x07, 0x00, 0x00, 0x00, 0x00, 0xD8, 0x00, 0x00], // invalid lone UTF-16 surrogate
        vec![0x07; MAX_EFIVAR_BYTES + 1],                    // oversized efivar
    ];
    for payload in malformed_efivars {
        fs::write(&efi_path, &payload).expect("write malformed efi");
        assert_eq!(
            probe_boot_and_kernels_in(&fx.paths(), false).bootloader,
            BootloaderKind::Unknown,
            "malformed efivar len={} must degrade to Unknown",
            payload.len()
        );
    }

    // Odd trailing byte after valid UTF-16LE "GRUB" is ignored by `as_chunks::<2>()`.
    let mut odd_grub = encode_efivar_utf16le("GRUB");
    odd_grub.push(0xAA);
    fs::write(&efi_path, odd_grub).expect("write odd grub efi");
    assert_eq!(
        probe_boot_and_kernels_in(&fx.paths(), false).bootloader,
        BootloaderKind::Grub
    );

    // Snapper config filter: keeps valid 64-char ASCII and puts "root" first; drops invalid names.
    let valid_64 = "z".repeat(64);
    let invalid_65 = "z".repeat(65);
    for name in ["home", "root", &valid_64, &invalid_65, ".hidden", "bad\u{202E}n", "bad\x07n", "中文"] {
        fs::write(fx.snapper_configs_dir.join(name), "").expect("write snapper cfg");
    }
    // Empty `loader/entries` with `SystemdBoot` falls back to `modules_dir` scan and precedence.
    fs::create_dir_all(fx.boot_dir.join("loader/entries")).expect("create empty entries");
    fs::create_dir_all(fx.modules_dir.join("6.12.0-arch1-1")).expect("create modules kver");
    fs::write(fx.modules_dir.join("6.12.0-arch1-1/pkgbase"), "linux\n").expect("write pkgbase");
    fs::write(&fx.etc_default_grub, "GRUB_DEFAULT=0\n").expect("write grub");

    let combined = probe_boot_and_kernels_in(&fx.paths(), false);
    assert_eq!(combined.bootloader, BootloaderKind::SystemdBoot);
    assert_eq!(combined.installed_kernels.len(), 1);
    assert_eq!(combined.installed_kernels[0].id, "vmlinuz-linux");
    assert!(combined.snapper_available);
    assert_eq!(
        combined.snapper_configs,
        vec!["root".to_string(), "home".to_string(), valid_64]
    );
}
