//! Offline kernel module inspection and policy tests. Identities are
//! never recovered by stripping controls. The shared configuration crate
//! checks write and undo syntax. No host /etc, procfs or privilege calls.

use super::super::*;
use crate::system_ops::SystemOpsError;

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
    assert_eq!(mods[0].refcount, Some(1));
    assert!(mods[0].holders.is_empty());
    assert_eq!(mods[0].state, KernelModuleState::Live);

    assert_eq!(mods[1].holders, vec!["tcp_diag", "udp_diag"]);
    assert_eq!(mods[2].state, KernelModuleState::Loading);
    assert_eq!(mods[3].state, KernelModuleState::Unloading);

    // Strict `^[a-zA-Z0-9_][a-zA-Z0-9_-]{0,54}$` validation (leading `-` rejected).
    assert!(validate_kernel_module_name("tcp_bbr").is_ok());
    assert!(validate_kernel_module_name("snd-hda-intel").is_ok());
    assert!(validate_kernel_module_name("_custom_mod").is_ok());
    assert!(validate_kernel_module_name("").is_err());
    assert!(validate_kernel_module_name("-").is_err());
    assert!(validate_kernel_module_name("-all").is_err());
    assert!(validate_kernel_module_name("--remove").is_err());
    assert!(validate_kernel_module_name(&"a".repeat(56)).is_err());
    assert!(validate_kernel_module_name("bad module").is_err());
    assert!(validate_kernel_module_name("bad;rm").is_err());
    assert!(validate_kernel_module_name("foo/bar").is_err());
    assert!(validate_kernel_module_name("\u{202E}pcspkr").is_err());

    // Bidi/control chars must never form a new target in `/proc/modules` parsing and error messages.
    let dirty_proc = "foo\u{202E} 4096 1 dep\u{2066},dep2, Live\x1b 0x0\n";
    let dirty_mods = parse_proc_modules(dirty_proc);
    assert!(dirty_mods.is_empty());
    let bad_err = validate_kernel_module_name("bad\u{202E}mod;x").unwrap_err();
    assert!(!bad_err.to_string().contains('\u{202E}'));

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

    let load = "# own entry\nntsync\n";
    let changed = ModulePolicy::Load.patch(load, "tcp_bbr", true).unwrap();
    assert_eq!(changed, format!("{load}tcp_bbr\n"));
    let block = "blacklist pcspkr\n";
    assert!(
        ModulePolicy::Blacklist
            .patch(block, "nvme_core", true)
            .is_err()
    );
    assert!(
        ModulePolicy::Blacklist
            .patch(block, "iTCO_wdt", true)
            .is_ok()
    );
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
    let long_name = "m".repeat(55);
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
    assert_eq!(mods[0].refcount, None);
    assert!(mods[0].holders.is_empty());
    assert_eq!(mods[0].state, KernelModuleState::Live);

    assert_eq!(mods[1].name, "mod_neg");
    assert_eq!(mods[1].refcount, Some(-1));
    assert_eq!(mods[1].holders, vec!["dep1", "dep2"]);

    assert_eq!(mods[2].name.len(), 55);
    assert_eq!(mods[2].holders.len(), 64);
    assert_eq!(mods[2].holders[0], "h0");
    assert_eq!(mods[2].holders[63], "h63");
    assert_eq!(mods[2].state, KernelModuleState::Unknown("S".repeat(32)));

    // Total parsed entries are capped at 4096 (`MAX_PARSED_MODULES`).
    let bulk: String = (0..4_100_usize)
        .map(|i| format!("mod_{i} 4096 0 - Live 0x0\n"))
        .collect();
    assert_eq!(parse_proc_modules(&bulk).len(), 4_096);
}

#[test]
fn kernel_module_validators_guard_exact_and_alias_targets() {
    // Horizontal space padding, x86_64 length boundary, single-char and trailing `-`.
    assert_eq!(
        validate_kernel_module_name("  tcp_bbr  ").unwrap(),
        "tcp_bbr"
    );
    assert_eq!(validate_kernel_module_name("foo\t").unwrap(), "foo");
    assert_eq!(validate_kernel_module_name("a").unwrap(), "a");
    assert_eq!(validate_kernel_module_name("0").unwrap(), "0");
    assert_eq!(validate_kernel_module_name("_").unwrap(), "_");
    assert_eq!(validate_kernel_module_name("mod-").unwrap(), "mod-");
    assert!(validate_kernel_module_name(&"a".repeat(55)).is_ok());
    assert!(matches!(
        validate_kernel_module_name(&"a".repeat(56)),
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
    for allowed in ["ext4_extra", "my_nvme", "hid_generic_test", "usbhid_custom"] {
        assert!(!is_critical_protected_module(allowed));
        assert!(validate_blacklist_module_name(allowed).is_ok());
    }

    // The removed install argv path has no fallback. The same policy as
    // the privileged manager handles handwritten text and undo.
    for bad in [
        "install bad /bin/true",
        "options snd k=v",
        "blacklist NVME-CORE",
        "softdep foo pre: bar",
    ] {
        assert!(ModulePolicy::Blacklist.patch(bad, "pcspkr", true).is_err());
    }
    assert!(
        ModulePolicy::Load
            .entries("ntsync # invalid inline comment")
            .is_err()
    );
    assert!(
        ModulePolicy::Blacklist
            .entries("blacklist pcspkr # quiet")
            .is_ok()
    );
}
