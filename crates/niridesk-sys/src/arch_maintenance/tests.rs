//! Temp-dir unit tests for `.pacnew`/`.pacsave` scanning, containment enforcement, kernel module
//! parsing & critical blocklist, and config backup archive safety.

use std::env;
use std::ffi::OsStr;
use std::fs;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use super::*;
use crate::system_ops::{SystemOpsError, write_staged_polkit_file};

fn unique_tmp_dir(tag: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let p = env::temp_dir().join(format!("niridesk-{tag}-{}-{nanos}", std::process::id()));
    let _ = fs::remove_dir_all(&p);
    fs::create_dir_all(&p).unwrap();
    p
}

#[test]
fn scans_pacnew_pacsave_respecting_depth_bounds_permissions_and_symlinks() {
    let tmp = unique_tmp_dir("pac-scan");
    let etc_dir = tmp.join("etc");
    let outside_dir = tmp.join("outside");
    fs::create_dir_all(&etc_dir).unwrap();
    fs::create_dir_all(&outside_dir).unwrap();

    // Depth 0: live + .pacnew with diff, plus identical .pacnew, plus orphan .pacsave
    fs::write(
        etc_dir.join("pacman.conf"),
        "[options]\nParallelDownloads = 5\n",
    )
    .unwrap();
    fs::write(
        etc_dir.join("pacman.conf.pacnew"),
        "[options]\nParallelDownloads = 5\nColor\n",
    )
    .unwrap();
    fs::write(etc_dir.join("same.conf"), "key = 1\n").unwrap();
    fs::write(etc_dir.join("same.conf.pacnew"), "key = 1\n").unwrap();
    fs::write(etc_dir.join("oldpkg.conf.pacsave"), "legacy = true\n").unwrap();

    // Depth 4 (still within max_depth=4): /etc/d1/d2/d3/d4/nested.conf.pacnew
    let d4 = etc_dir.join("d1/d2/d3/d4");
    fs::create_dir_all(&d4).unwrap();
    fs::write(d4.join("nested.conf"), "a = 1\n").unwrap();
    fs::write(d4.join("nested.conf.pacnew"), "a = 2\n").unwrap();

    // Depth 5 (beyond max_depth=4): must NOT be visited!
    let d5 = d4.join("d5");
    fs::create_dir_all(&d5).unwrap();
    fs::write(d5.join("too_deep.conf.pacnew"), "deep = 1\n").unwrap();

    // Symlink escape inside /etc pointing outside: must be skipped!
    fs::write(outside_dir.join("secret.conf.pacnew"), "secret\n").unwrap();
    std::os::unix::fs::symlink(&outside_dir, etc_dir.join("escape_dir")).unwrap();
    std::os::unix::fs::symlink(
        outside_dir.join("secret.conf.pacnew"),
        etc_dir.join("escape_file.conf.pacnew"),
    )
    .unwrap();

    // Unreadable file (0000) -> flagged `requires_root_read` cleanly without failing
    let root_only_file = etc_dir.join("secret_app.conf.pacnew");
    fs::write(&root_only_file, "hidden\n").unwrap();
    fs::set_permissions(&root_only_file, fs::Permissions::from_mode(0o000)).unwrap();

    // Permission-denied root-only subdir -> silently skipped without failing
    let locked_dir = etc_dir.join("locked_subdir");
    fs::create_dir_all(&locked_dir).unwrap();
    fs::write(locked_dir.join("inner.conf.pacnew"), "x\n").unwrap();
    fs::set_permissions(&locked_dir, fs::Permissions::from_mode(0o000)).unwrap();

    let report = scan_pac_files_in(&etc_dir);

    // Restore permissions before assertions/cleanup so cleanup never leaks temp files
    let _ = fs::set_permissions(&locked_dir, fs::Permissions::from_mode(0o755));
    let _ = fs::set_permissions(&root_only_file, fs::Permissions::from_mode(0o644));

    assert!(!report.truncated_by_limit);
    let rels: Vec<&str> = report
        .entries
        .iter()
        .map(|e| e.relative_pac_path.as_str())
        .collect();

    assert!(rels.contains(&"pacman.conf.pacnew"));
    assert!(rels.contains(&"same.conf.pacnew"));
    assert!(rels.contains(&"oldpkg.conf.pacsave"));
    assert!(rels.contains(&"d1/d2/d3/d4/nested.conf.pacnew"));
    assert!(!rels.iter().any(|r| r.contains("too_deep")));
    assert!(!rels.iter().any(|r| r.contains("escape")));

    let pac = report
        .entries
        .iter()
        .find(|e| e.relative_pac_path == "pacman.conf.pacnew")
        .unwrap();
    assert_eq!(pac.kind, PacFileKind::Pacnew);
    assert!(pac.live_exists);
    assert!(!pac.identical);
    assert!(pac.diff_text.as_deref().unwrap().contains("+Color"));

    let same = report
        .entries
        .iter()
        .find(|e| e.relative_pac_path == "same.conf.pacnew")
        .unwrap();
    assert!(same.identical);

    let pacsave = report
        .entries
        .iter()
        .find(|e| e.relative_pac_path == "oldpkg.conf.pacsave")
        .unwrap();
    assert_eq!(pacsave.kind, PacFileKind::Pacsave);
    assert!(!pacsave.live_exists);
    assert!(pacsave.diff_text.as_deref().unwrap().contains("+legacy = true"));

    // If running as non-root, verify root-only subdir & file behavior explicitly
    // (UID 0 with CAP_DAC_OVERRIDE legitimately bypasses `0o000` permissions).
    // SAFETY: `libc::geteuid()` has no preconditions, never fails, and only reads process euid.
    if unsafe { libc::geteuid() } != 0 {
        assert!(!rels.iter().any(|r| r.contains("inner")));
        assert!(report.skipped_unreadable_dirs >= 1);
        let secret = report
            .entries
            .iter()
            .find(|e| e.relative_pac_path == "secret_app.conf.pacnew")
            .unwrap();
        assert!(secret.requires_root_read);
        assert!(secret.diff_text.is_none());
    }

    // Bounded entry count limits runaway directories cleanly
    let limited = scan_pac_files_in_with_limits(&etc_dir, 4, 2);
    assert!(limited.truncated_by_limit);
    assert!(limited.scanned_entries <= 2);

    let _ = fs::remove_dir_all(&tmp);
}

#[test]
fn pacnew_validation_backups_and_polkit_args_enforce_containment() {
    let tmp = unique_tmp_dir("pac-resolve");
    let etc_dir = tmp.join("etc");
    let bak_dir = tmp.join("backups");
    let outside = tmp.join("outside");
    fs::create_dir_all(&etc_dir).unwrap();
    fs::create_dir_all(&bak_dir).unwrap();
    fs::create_dir_all(&outside).unwrap();

    let live = etc_dir.join("mkinitcpio.conf");
    let pacnew = etc_dir.join("mkinitcpio.conf.pacnew");
    let pacsave = etc_dir.join("obsolete.conf.pacsave");
    fs::write(&live, "HOOKS=(base udev)\n").unwrap();
    fs::write(&pacnew, "HOOKS=(base systemd)\n").unwrap();
    fs::write(&pacsave, "old=1\n").unwrap();

    // Prepare apply creates backups for BOTH live and .pacnew and builds valid pkexec args
    let (apply_baks, apply_args) = prepare_pacnew_apply_in(&etc_dir, &bak_dir, &pacnew).unwrap();
    assert_eq!(apply_baks.len(), 2);
    assert!(apply_baks.iter().all(|b| b.backup_path.is_file()));
    assert_eq!(
        apply_args.last().map(String::as_str),
        Some(live.to_str().unwrap())
    );

    // Prepare remove creates backup for .pacsave and builds direct `rm -f -- <path>`
    let (rm_bak, rm_args) = prepare_pac_remove_in(&etc_dir, &bak_dir, &pacsave).unwrap();
    assert!(rm_bak.backup_path.is_file());
    assert_eq!(rm_args[0], "rm");
    assert_eq!(rm_args[3], pacsave.to_string_lossy());

    // Reject paths outside /etc, `..` traversal, symlinks, non-pac files, and shadow/sudoers
    let outside_pac = outside.join("foo.conf.pacnew");
    fs::write(&outside_pac, "x\n").unwrap();
    assert!(matches!(
        validate_etc_pac_path(&etc_dir, &outside_pac, None),
        Err(SystemOpsError::PermissionDenied(_))
    ));

    let traversal = etc_dir.join("../outside/foo.conf.pacnew");
    assert!(matches!(
        validate_etc_pac_path(&etc_dir, &traversal, None),
        Err(SystemOpsError::PermissionDenied(_))
    ));

    let symlink_pac = etc_dir.join("sym.conf.pacnew");
    std::os::unix::fs::symlink(&outside_pac, &symlink_pac).unwrap();
    assert!(matches!(
        validate_etc_pac_path(&etc_dir, &symlink_pac, None),
        Err(SystemOpsError::PermissionDenied(_))
    ));

    let shadow_pac = etc_dir.join("shadow.pacnew");
    fs::write(&shadow_pac, "root::0:0:::::\n").unwrap();
    assert!(matches!(
        build_apply_pacnew_polkit_args(&etc_dir, &shadow_pac),
        Err(SystemOpsError::PermissionDenied(_))
    ));

    // `.pacsave` cannot be invoked with `apply_pacnew`
    assert!(matches!(
        build_apply_pacnew_polkit_args(&etc_dir, &pacsave),
        Err(SystemOpsError::Validation(_))
    ));

    // Verify stored config backup reader & deleter containment
    let listed = list_all_config_backups_in(&bak_dir, 20);
    assert_eq!(listed.len(), 3);
    let content = read_stored_config_backup_in(&bak_dir, &listed[0].backup_path).unwrap();
    assert!(!content.is_empty());
    assert!(read_stored_config_backup_in(&bak_dir, &outside_pac).is_err());
    delete_stored_config_backup_in(&bak_dir, &rm_bak.backup_path).unwrap();
    assert!(!rm_bak.backup_path.exists());

    // Symlinked spec dir and depth-2 nested `.bak` inside `backups_root` must be rejected.
    let nested_dir = bak_dir.join("spec_a/nested");
    fs::create_dir_all(&nested_dir).unwrap();
    let nested_bak = nested_dir.join("123.bak");
    fs::write(&nested_bak, "nested\n").unwrap();
    assert!(matches!(
        read_stored_config_backup_in(&bak_dir, &nested_bak),
        Err(SystemOpsError::PermissionDenied(_))
    ));
    let real_spec_dir = bak_dir.join("spec_a");
    let sym_spec_dir = bak_dir.join("sym_spec");
    std::os::unix::fs::symlink(&real_spec_dir, &sym_spec_dir).unwrap();
    let real_bak = real_spec_dir.join("456.bak");
    fs::write(&real_bak, "real\n").unwrap();
    assert!(matches!(
        delete_stored_config_backup_in(&bak_dir, &sym_spec_dir.join("456.bak")),
        Err(SystemOpsError::PermissionDenied(_))
    ));

    // Bidi/control chars in backup filenames are stripped from display metadata only.
    let bidi_spec = bak_dir.join("spec\u{202E}id");
    fs::create_dir_all(&bidi_spec).unwrap();
    let bidi_bak = bidi_spec.join("999\t\u{2066}.bak");
    fs::write(&bidi_bak, "bidi\n").unwrap();
    let after_bidi = list_all_config_backups_in(&bak_dir, 50);
    let bidi_item = after_bidi
        .iter()
        .find(|i| i.backup_path == bidi_bak)
        .unwrap();
    assert_eq!(bidi_item.spec_id, "specid");
    assert_eq!(bidi_item.backup_id, "999 .bak");

    let _ = fs::remove_dir_all(&tmp);
}

#[test]
fn parses_proc_modules_and_validates_dropins_with_safety_blocklist() {
    let sample_proc = "\
sch_ingress 20480 1 - Live 0x0000000000000000
inet_diag 20480 2 tcp_diag,udp_diag, Live 0x0000000000000000
nvme_core 245760 2 nvme, Loading 0x0000000000000000
bad_mod 16384 0 - Unloading 0x0000000000000000
";
    let mods = parse_proc_modules(sample_proc);
    assert_eq!(mods.len(), 4);
    assert_eq!(mods[0].name, "sch_ingress");
    assert_eq!(mods[0].memory_bytes, 20480);
    assert_eq!(mods[0].refcount, 1);
    assert!(mods[0].holders.is_empty());
    assert_eq!(mods[0].state, KernelModuleState::Live);

    assert_eq!(mods[1].holders, vec!["tcp_diag", "udp_diag"]);
    assert_eq!(mods[2].state, KernelModuleState::Loading);
    assert_eq!(mods[3].state, KernelModuleState::Unloading);

    // Strict `^[a-zA-Z0-9_][a-zA-Z0-9_-]{0,63}$` validation (leading `-` rejected).
    assert!(validate_kernel_module_name("tcp_bbr").is_ok());
    assert!(validate_kernel_module_name("snd-hda-intel").is_ok());
    assert!(validate_kernel_module_name("_custom_mod").is_ok());
    assert!(validate_kernel_module_name("").is_err());
    assert!(validate_kernel_module_name("-").is_err());
    assert!(validate_kernel_module_name("-all").is_err());
    assert!(validate_kernel_module_name("--remove").is_err());
    assert!(validate_kernel_module_name(&"a".repeat(65)).is_err());
    assert!(validate_kernel_module_name("bad module").is_err());
    assert!(validate_kernel_module_name("bad;rm").is_err());
    assert!(validate_kernel_module_name("foo/bar").is_err());
    assert!(validate_kernel_module_name("\u{202E}pcspkr").is_err());

    // Bidi/control chars are sanitized in `/proc/modules` parsing and error messages.
    let dirty_proc = "foo\u{202E} 4096 1 dep\u{2066},dep2, Live\x1b 0x0\n";
    let dirty_mods = parse_proc_modules(dirty_proc);
    assert_eq!(dirty_mods.len(), 1);
    assert_eq!(dirty_mods[0].name, "foo");
    assert_eq!(dirty_mods[0].holders, vec!["dep", "dep2"]);
    assert_eq!(dirty_mods[0].state, KernelModuleState::Unknown("Live".into()));
    let bad_err = validate_kernel_module_name("bad\u{202E}mod;x").unwrap_err();
    assert!(!bad_err.to_string().contains('\u{202E}'));

    // Module drop-in rendering enforces `MAX_CONFIGURED_MODULES`.
    let too_many: Vec<String> = (0..=kernel_modules::MAX_CONFIGURED_MODULES)
        .map(|i| format!("mod_{i}"))
        .collect();
    assert!(render_modules_load_conf(&too_many).is_err());
    assert!(render_modprobe_blacklist_conf(&too_many).is_err());

    // Safety blocklist rejects critical boot/storage/input modules (including `-` vs `_`)
    for critical in [
        "ext4",
        "btrfs",
        "xfs",
        "vfat",
        "nvme",
        "nvme_core",
        "nvme-core",
        "ahci",
        "sd_mod",
        "sd-mod",
        "dm_mod",
        "usbcore",
        "xhci_hcd",
        "hid",
        "usbhid",
        "evdev",
        "atkbd",
    ] {
        assert!(
            is_critical_protected_module(critical),
            "{critical} must be protected"
        );
        assert!(matches!(
            validate_blacklist_module_name(critical),
            Err(SystemOpsError::PermissionDenied(_))
        ));
    }
    assert!(validate_blacklist_module_name("pcspkr").is_ok());

    // Drop-in rendering and round-trip parsing
    let autoload_rendered =
        render_modules_load_conf(&["ntsync".into(), "tcp_bbr".into(), "ntsync".into()]).unwrap();
    assert_eq!(
        parse_modules_load_conf(&autoload_rendered),
        vec!["ntsync", "tcp_bbr"]
    );

    let blacklist_rendered =
        render_modprobe_blacklist_conf(&["pcspkr".into(), "iTCO_wdt".into()]).unwrap();
    assert!(blacklist_rendered.contains("blacklist pcspkr\n"));
    assert!(blacklist_rendered.contains("blacklist iTCO_wdt\n"));
    assert_eq!(
        parse_modprobe_blacklist_conf(&blacklist_rendered),
        vec!["pcspkr", "iTCO_wdt"]
    );

    // Critical module inside render_modprobe_blacklist_conf fails cleanly
    assert!(matches!(
        render_modprobe_blacklist_conf(&["pcspkr".into(), "nvme_core".into()]),
        Err(SystemOpsError::PermissionDenied(_))
    ));

    // Probe from temp fixtures + Polkit arg builders
    let tmp = unique_tmp_dir("kmod-probe");
    let proc_f = tmp.join("modules");
    let load_f = tmp.join("99-niridesk-studio.conf");
    let bl_f = tmp.join("99-niridesk-blacklist.conf");
    fs::write(&proc_f, sample_proc).unwrap();
    fs::write(&load_f, &autoload_rendered).unwrap();
    fs::write(&bl_f, &blacklist_rendered).unwrap();

    let snap = probe_kernel_modules_in(&proc_f, &load_f, &bl_f);
    assert_eq!(snap.loaded.len(), 4);
    assert_eq!(snap.autoload_configured, vec!["ntsync", "tcp_bbr"]);
    assert_eq!(snap.blacklisted_configured, vec!["pcspkr", "iTCO_wdt"]);

    let staged = write_staged_polkit_file(blacklist_rendered.as_bytes()).unwrap();
    let ml_args = build_modules_load_polkit_args(&staged.file_path).unwrap();
    assert_eq!(ml_args[0], "install");
    assert_eq!(ml_args[3], MODULES_LOAD_STUDIO_PATH);
    let bl_args = build_modprobe_blacklist_polkit_args(&staged.file_path).unwrap();
    assert_eq!(bl_args[0], "install");
    assert_eq!(bl_args[3], MODPROBE_BLACKLIST_STUDIO_PATH);

    let _ = fs::remove_dir_all(&tmp);
}

#[test]
fn proc_modules_parser_handles_malformed_bounds_and_bidi() {
    assert!(parse_proc_modules("").is_empty());
    assert!(parse_proc_modules("   \n\t\n").is_empty());

    let many_holders = (0..66)
        .map(|i| format!("h{i}"))
        .collect::<Vec<_>>()
        .join(",")
        + ",";
    let long_name = "m".repeat(80);
    let long_state = "S".repeat(40);
    let raw = format!(
        "\
short_mod 4096 0 -
bad_mem notnum 0 - Live 0x0
\u{202E}\u{200B} 4096 0 - Live 0x0
mod_rc 4096 badrc - Live 0x0
mod_neg 8192 -1 dep1,-,dep2, Live 0x0
{long_name} 16384 66 {many_holders} {long_state} 0x0
"
    );

    let mods = parse_proc_modules(&raw);
    assert_eq!(mods.len(), 3);

    assert_eq!(mods[0].name, "mod_rc");
    assert_eq!(mods[0].memory_bytes, 4096);
    assert_eq!(mods[0].refcount, 0);
    assert!(mods[0].holders.is_empty());
    assert_eq!(mods[0].state, KernelModuleState::Live);

    assert_eq!(mods[1].name, "mod_neg");
    assert_eq!(mods[1].refcount, -1);
    assert_eq!(mods[1].holders, vec!["dep1", "dep2"]);

    assert_eq!(mods[2].name.len(), 64);
    assert_eq!(mods[2].holders.len(), 64);
    assert_eq!(mods[2].holders[0], "h0");
    assert_eq!(mods[2].holders[63], "h63");
    assert_eq!(
        mods[2].state,
        KernelModuleState::Unknown("S".repeat(32))
    );

    // Total parsed entries are capped at 4096 (`MAX_PARSED_MODULES`).
    let bulk: String = (0..4_100_usize)
        .map(|i| format!("mod_{i} 4096 0 - Live 0x0\n"))
        .collect();
    assert_eq!(parse_proc_modules(&bulk).len(), 4_096);
}

#[test]
fn kernel_module_validators_blocklist_dropins_and_polkit_staging() {
    // `.trim()` semantics, length boundary (64 ok / 65 err), single-char and trailing `-`.
    assert_eq!(validate_kernel_module_name("  tcp_bbr  ").unwrap(), "tcp_bbr");
    assert_eq!(validate_kernel_module_name("foo\t").unwrap(), "foo");
    assert_eq!(validate_kernel_module_name("a").unwrap(), "a");
    assert_eq!(validate_kernel_module_name("0").unwrap(), "0");
    assert_eq!(validate_kernel_module_name("_").unwrap(), "_");
    assert_eq!(validate_kernel_module_name("mod-").unwrap(), "mod-");
    assert!(validate_kernel_module_name(&"a".repeat(64)).is_ok());
    assert!(matches!(
        validate_kernel_module_name(&"a".repeat(65)),
        Err(SystemOpsError::Validation(_))
    ));
    for bad in [
        "   \t\n",
        "  -mod  ",
        "foo.bar",
        "foo\\bar",
        "foo\nbar",
        "café",
        "foo\"bar",
        "pcspkr\u{200B}",
    ] {
        assert!(
            matches!(
                validate_kernel_module_name(bad),
                Err(SystemOpsError::Validation(_))
            ),
            "expected Validation for {bad:?}"
        );
    }

    // Every entry in `CRITICAL_PROTECTED_MODULES` is guarded case-insensitively and across `-`/`_`.
    for &critical in CRITICAL_PROTECTED_MODULES {
        let hyphen_upper = format!("  {}  ", critical.to_ascii_uppercase().replace('_', "-"));
        assert!(is_critical_protected_module(critical));
        assert!(is_critical_protected_module(&hyphen_upper));
        assert!(matches!(
            validate_blacklist_module_name(&hyphen_upper),
            Err(SystemOpsError::PermissionDenied(_))
        ));
    }

    // Invalid names fail Validation before the blocklist check; near-misses stay allowed.
    assert!(matches!(
        validate_blacklist_module_name("-nvme"),
        Err(SystemOpsError::Validation(_))
    ));
    for allowed in ["ext4_extra", "my_nvme", "hid_generic", "usbhid_custom"] {
        assert!(!is_critical_protected_module(allowed));
        assert!(validate_blacklist_module_name(allowed).is_ok());
    }

    // `modules-load.d` supports `#` and `;` inline comments and normalizes dedup keys.
    let ml_raw = "\
# full comment
; semi comment
  ntsync ; inline comment
foo-bar
FOO_BAR
-bad
two words
mod_a # tail
";
    assert_eq!(
        parse_modules_load_conf(ml_raw),
        vec!["ntsync", "foo-bar", "mod_a"]
    );

    // `modprobe.d` recognizes only lowercase `blacklist <mod>` with `#` comments (not `;`).
    let bl_raw = "\
# comment
; semi comment
install foo /bin/true
options foo a=1
softdep foo pre: bar
alias foo bar
BLACKLIST foo
blacklist
blacklist foo bar
blacklist -flag
blacklist foo;bar
blacklist pcspkr # no beep
blacklist snd-hda-intel
blacklist SND_HDA_INTEL
";
    assert_eq!(
        parse_modprobe_blacklist_conf(bl_raw),
        vec!["pcspkr", "snd-hda-intel"]
    );

    // Empty slices render comment-only headers; exact `MAX_CONFIGURED_MODULES` unique + dup passes.
    let empty_ml = render_modules_load_conf(&[]).unwrap();
    assert!(empty_ml.contains("# Managed by NiriDesk Studio"));
    assert!(parse_modules_load_conf(&empty_ml).is_empty());

    let empty_bl = render_modprobe_blacklist_conf(&[]).unwrap();
    assert!(empty_bl.contains("# Managed by NiriDesk Studio"));
    assert!(parse_modprobe_blacklist_conf(&empty_bl).is_empty());

    let mut exact_max: Vec<String> = (0..kernel_modules::MAX_CONFIGURED_MODULES)
        .map(|i| format!("mod_{i}"))
        .collect();
    exact_max.push("MOD-0".into());
    let rendered_max_ml = render_modules_load_conf(&exact_max).unwrap();
    assert_eq!(
        parse_modules_load_conf(&rendered_max_ml).len(),
        kernel_modules::MAX_CONFIGURED_MODULES
    );
    let rendered_max_bl = render_modprobe_blacklist_conf(&exact_max).unwrap();
    assert_eq!(
        parse_modprobe_blacklist_conf(&rendered_max_bl).len(),
        kernel_modules::MAX_CONFIGURED_MODULES
    );

    // Case-insensitive / hyphenated critical module is blocked inside render too.
    assert!(matches!(
        render_modprobe_blacklist_conf(&["pcspkr".into(), "  NVME-CORE ".into()]),
        Err(SystemOpsError::PermissionDenied(_))
    ));
    let dedup_bl = render_modprobe_blacklist_conf(&["foo-bar".into(), "FOO_BAR".into()]).unwrap();
    assert_eq!(parse_modprobe_blacklist_conf(&dedup_bl), vec!["foo-bar"]);

    // Missing probe files degrade cleanly to empty snapshot.
    let tmp = unique_tmp_dir("kmod-edge");
    let missing_snap = probe_kernel_modules_in(
        &tmp.join("no_modules"),
        &tmp.join("no_load.conf"),
        &tmp.join("no_bl.conf"),
    );
    assert_eq!(missing_snap, KernelModulesSnapshot::default());

    // Polkit arg builders reject loose permissions, symlinks, and missing staged files.
    let loose = tmp.join("loose.conf");
    fs::write(&loose, "ntsync\n").unwrap();
    fs::set_permissions(&loose, fs::Permissions::from_mode(0o644)).unwrap();
    assert!(matches!(
        build_modules_load_polkit_args(&loose),
        Err(SystemOpsError::PermissionDenied(_))
    ));
    assert!(matches!(
        build_modprobe_blacklist_polkit_args(&loose),
        Err(SystemOpsError::PermissionDenied(_))
    ));

    let valid_staged = write_staged_polkit_file(b"ntsync\n").unwrap();
    let sym_staged = tmp.join("sym_staged.conf");
    std::os::unix::fs::symlink(&valid_staged.file_path, &sym_staged).unwrap();
    assert!(matches!(
        build_modules_load_polkit_args(&sym_staged),
        Err(SystemOpsError::PermissionDenied(_))
    ));
    assert!(matches!(
        build_modprobe_blacklist_polkit_args(&tmp.join("missing.conf")),
        Err(SystemOpsError::Io(_))
    ));

    let _ = fs::remove_dir_all(&tmp);
}

#[test]
fn config_backups_sorting_cleanup_containment_and_pac_prepare_edges() {
    let tmp = unique_tmp_dir("bak-edge");
    let bak_root = tmp.join("backups");
    let etc_dir = tmp.join("etc");
    fs::create_dir_all(&etc_dir).unwrap();

    // Missing backup root returns empty list and PermissionDenied on read/delete.
    assert!(list_all_config_backups_in(&bak_root, 10).is_empty());
    assert!(matches!(
        read_stored_config_backup_in(&bak_root, &bak_root.join("spec/1.bak")),
        Err(SystemOpsError::PermissionDenied(_))
    ));

    // Create spec dirs and test filtering + sort order (`ts DESC, spec ASC, backup_id DESC`).
    let spec_a = bak_root.join("spec_a");
    let spec_b = bak_root.join("spec_b");
    fs::create_dir_all(spec_a.join("nested")).unwrap();
    fs::create_dir_all(&spec_b).unwrap();
    fs::create_dir_all(spec_a.join("999.bak")).unwrap();

    fs::write(bak_root.join("top_level.bak"), "skip").unwrap();
    fs::write(spec_a.join("notes.txt"), "skip").unwrap();
    fs::write(spec_a.join("100.bak.tmp"), "skip").unwrap();
    fs::write(spec_a.join("nested/500.bak"), "skip").unwrap();
    fs::write(spec_b.join("200.bak"), "b200").unwrap();
    fs::write(spec_a.join("200.bak"), "a200").unwrap();
    fs::write(spec_a.join("100.bak"), "a100").unwrap();
    fs::write(spec_a.join("manual.bak"), "manual").unwrap();
    fs::write(spec_a.join("alpha.bak"), "alpha").unwrap();

    let sym_bak = spec_a.join("300.bak");
    std::os::unix::fs::symlink(spec_a.join("200.bak"), &sym_bak).unwrap();

    let listed = list_all_config_backups_in(&bak_root, 20);
    let ordered: Vec<(String, String, u64)> = listed
        .iter()
        .map(|i| (i.spec_id.clone(), i.backup_id.clone(), i.created_at_ms))
        .collect();
    assert_eq!(
        ordered,
        vec![
            ("spec_a".to_string(), "200.bak".to_string(), 200),
            ("spec_b".to_string(), "200.bak".to_string(), 200),
            ("spec_a".to_string(), "100.bak".to_string(), 100),
            ("spec_a".to_string(), "manual.bak".to_string(), 0),
            ("spec_a".to_string(), "alpha.bak".to_string(), 0),
        ]
    );
    assert!(list_all_config_backups_in(&bak_root, 0).is_empty());
    assert_eq!(list_all_config_backups_in(&bak_root, 2).len(), 2);

    // Containment refusals on read/delete.
    let nul_bak = PathBuf::from(OsStr::from_bytes(b"/tmp/spec/1\x002.bak"));
    let bad_cases = [
        PathBuf::from("spec_a/100.bak"),
        nul_bak,
        spec_a.join("100.bak/"),
        spec_a.join("../spec_b/200.bak"),
        spec_a.join("notes.txt"),
        bak_root.join("top_level.bak"),
        sym_bak.clone(),
        spec_a.join("999.bak"),
    ];
    for bad in &bad_cases {
        assert!(
            matches!(
                read_stored_config_backup_in(&bak_root, bad),
                Err(SystemOpsError::PermissionDenied(_))
            ),
            "expected PermissionDenied reading {}",
            bad.display()
        );
        assert!(
            matches!(
                delete_stored_config_backup_in(&bak_root, bad),
                Err(SystemOpsError::PermissionDenied(_))
            ),
            "expected PermissionDenied deleting {}",
            bad.display()
        );
    }

    // Invalid UTF-8 and oversized (> 1 MiB) backups return Validation error on read.
    let bin_bak = spec_a.join("700.bak");
    fs::write(&bin_bak, [0xff_u8, 0xfe, 0x00]).unwrap();
    assert!(matches!(
        read_stored_config_backup_in(&bak_root, &bin_bak),
        Err(SystemOpsError::Validation(_))
    ));
    let huge_bak = spec_a.join("800.bak");
    fs::write(&huge_bak, vec![b'z'; 1024 * 1024 + 1]).unwrap();
    assert!(matches!(
        read_stored_config_backup_in(&bak_root, &huge_bak),
        Err(SystemOpsError::Validation(_))
    ));

    // Cleanup removes target file while leaving spec dir intact; second delete returns Io error.
    let target = spec_b.join("200.bak");
    delete_stored_config_backup_in(&bak_root, &target).unwrap();
    assert!(!target.exists());
    assert!(spec_b.is_dir());
    assert!(matches!(
        delete_stored_config_backup_in(&bak_root, &target),
        Err(SystemOpsError::Io(_))
    ));

    // `prepare_pacnew_apply_in` without existing live file creates only 1 backup (`.pacnew`).
    let prep_bak = tmp.join("prep_backups");
    fs::create_dir_all(&prep_bak).unwrap();
    let fresh_pac = etc_dir.join("brand_new.conf.pacnew");
    fs::write(&fresh_pac, "new=1\n").unwrap();
    let (fresh_baks, _) = prepare_pacnew_apply_in(&etc_dir, &prep_bak, &fresh_pac).unwrap();
    assert_eq!(fresh_baks.len(), 1);
    assert!(fresh_baks[0].spec_id.ends_with(".pacnew"));

    // Removing a `.pacnew` tags backup role `.pacnew` (vs `.pacsave` for `.pacsave`).
    let (rm_pacnew_bak, rm_pacnew_args) =
        prepare_pac_remove_in(&etc_dir, &prep_bak, &fresh_pac).unwrap();
    assert!(rm_pacnew_bak.spec_id.ends_with(".pacnew"));
    assert_eq!(rm_pacnew_args[0], "rm");
    assert_eq!(rm_pacnew_args[2], "--");

    // Failed protected apply leaves `backups_root` untouched (no stray backup created).
    let before_count = list_all_config_backups_in(&prep_bak, 50).len();
    let shadow_pac = etc_dir.join("shadow.pacnew");
    fs::write(&shadow_pac, "root::0:0:::::\n").unwrap();
    assert!(matches!(
        prepare_pacnew_apply_in(&etc_dir, &prep_bak, &shadow_pac),
        Err(SystemOpsError::PermissionDenied(_))
    ));
    assert_eq!(list_all_config_backups_in(&prep_bak, 50).len(), before_count);

    let _ = fs::remove_dir_all(&tmp);
}
