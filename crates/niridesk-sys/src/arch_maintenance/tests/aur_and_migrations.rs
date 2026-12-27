//! Temp-dir unit tests for kernel module parsing, drop-in rendering, safety blocklists, and
//! Polkit staging validation in `niridesk_sys::arch_maintenance`.
//!
//! - **What this file owns**: `/proc/modules` parsing bounds/bidi sanitization, module name and
//!   critical blocklist validators, `modules-load.d`/`modprobe.d` drop-in rendering, and Polkit
//!   staged-file arg builders.
//! - **Safety boundaries**: Strictly temp-dir fixtures; zero real `/etc` or kernel mutations.

use std::fs;
use std::os::unix::fs::PermissionsExt;

use super::super::*;
use super::unique_tmp_dir;
use crate::system_ops::{SystemOpsError, write_staged_polkit_file};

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
