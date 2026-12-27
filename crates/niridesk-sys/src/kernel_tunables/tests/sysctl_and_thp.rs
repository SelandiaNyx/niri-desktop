//! Unit tests for `kernel_tunables` covering THP/VM probing, range validation,
//! Bidi/control sanitization, and sysctl/tmpfiles rendering.

use std::fs;

use super::super::*;
use super::{ALL_17_BIDI, assert_err_contains, unique_tmp_dir};
use crate::system_ops::validate_ini_or_conf_text;

#[test]
fn probes_thp_vm_and_pacman_options_gracefully() {
    let tmp = unique_tmp_dir("kt-probe");
    let thp = tmp.join("thp");
    let vm = tmp.join("vm");
    fs::create_dir_all(&thp).unwrap();
    fs::create_dir_all(&vm).unwrap();
    fs::write(thp.join("enabled"), "always [madvise] never\n").unwrap();
    fs::write(thp.join("defrag"), "always defer [defer+madvise] madvise never\n").unwrap();
    fs::write(vm.join("swappiness"), "60\n").unwrap();
    fs::write(vm.join("max_map_count"), "1048576\n").unwrap();
    fs::write(vm.join("vfs_cache_pressure"), "50\n").unwrap();

    let pac = tmp.join("pacman.conf");
    fs::write(
        &pac,
        "# Arch pacman\n[options]\n#Color\nParallelDownloads = 8\n\n[core]\nInclude = /etc/pacman.d/mirrorlist\n",
    )
    .unwrap();

    let snap = probe_kernel_tunables_at(&thp, &vm, &pac);
    assert_eq!(snap.thp_enabled, "madvise");
    assert_eq!(snap.thp_defrag, "defer+madvise");
    assert_eq!(snap.vm_swappiness, Some(60));
    assert_eq!(snap.vm_max_map_count, Some(1_048_576));
    assert_eq!(snap.vm_vfs_cache_pressure, Some(50));
    assert_eq!(snap.pacman_parallel_downloads, Some(8));
    assert!(!snap.pacman_color_enabled);

    let missing = probe_kernel_tunables_at(
        &tmp.join("missing1"),
        &tmp.join("missing2"),
        &tmp.join("missing3"),
    );
    assert_eq!(missing.thp_enabled, "unavailable");
    assert_eq!(missing.thp_defrag, "unavailable");
    assert_eq!(missing.vm_swappiness, None);
    assert_eq!(missing.pacman_parallel_downloads, None);
    assert!(!missing.pacman_color_enabled);

    let _ = fs::remove_dir_all(&tmp);
}

#[test]
fn thp_and_sysctl_render_and_validate_safe_ranges() {
    let madvise_conf = render_thp_tmpfiles_conf("madvise").unwrap();
    assert!(madvise_conf.contains("w- /sys/kernel/mm/transparent_hugepage/enabled - - - - madvise"));
    assert!(madvise_conf.contains("w- /sys/kernel/mm/transparent_hugepage/defrag - - - - defer+madvise"));

    let always_conf = render_thp_tmpfiles_conf("always").unwrap();
    assert!(always_conf.contains("w- /sys/kernel/mm/transparent_hugepage/enabled - - - - always"));
    let never_conf = render_thp_tmpfiles_conf("never").unwrap();
    assert!(never_conf.contains("w- /sys/kernel/mm/transparent_hugepage/enabled - - - - never"));
    assert!(render_thp_tmpfiles_conf("bogus").is_err());

    assert!(validate_vm_tunables(0, 1_048_576, 50).is_ok());
    assert!(validate_vm_tunables(60, 1_048_576, 50).is_ok());
    assert!(validate_vm_tunables(180, 1_048_576, 50).is_ok());
    assert!(validate_vm_tunables(200, 1_048_576, 50).is_ok());
    assert!(validate_vm_tunables(201, 1_048_576, 50).is_err());
    assert!(validate_vm_tunables(60, 1000, 50).is_err());
    assert!(validate_vm_tunables(60, 2_147_483_643, 50).is_err());
    assert!(validate_vm_tunables(60, 1_048_576, 9).is_err());
    assert!(validate_vm_tunables(60, 1_048_576, 201).is_err());

    let sysctl = render_sysctl_studio_conf(60, 1_048_576, 50);
    assert!(sysctl.contains("vm.swappiness = 60\n"));
    assert!(sysctl.contains("vm.max_map_count = 1048576\n"));
    assert!(sysctl.contains("vm.vfs_cache_pressure = 50\n"));
    validate_ini_or_conf_text(&sysctl).unwrap();
}

#[test]
fn parse_thp_active_token_rejects_control_bidi_and_oversized_tokens() {
    assert_eq!(parse_thp_active_token("always [defer+madvise] never"), "defer+madvise");
    assert_eq!(parse_thp_active_token("[bad\u{202E}token]"), "unavailable");
    assert_eq!(parse_thp_active_token("[bad\x07tok]"), "unavailable");
    assert_eq!(parse_thp_active_token(&format!("[{}]", "a".repeat(33))), "unavailable");
    assert_eq!(parse_thp_active_token("[madvise;rm]"), "unavailable");
    assert!(validate_thp_mode("bad\u{202E}mode").unwrap_err().to_string().contains("badmode"));
}

#[test]
fn parse_thp_active_token_handles_boundaries_whitespace_and_all_bidi() {
    let max_ok = "a".repeat(32);
    assert_eq!(parse_thp_active_token(&format!("[{max_ok}]")), max_ok);
    assert_eq!(
        parse_thp_active_token(&format!("[{}]", "a".repeat(33))),
        "unavailable"
    );
    assert_eq!(parse_thp_active_token("[A_z-0+9]"), "A_z-0+9");
    assert_eq!(
        parse_thp_active_token("  always\t[madvise]\r\nnever\u{00A0}"),
        "madvise"
    );
    // First valid bracketed token wins; malformed/empty preceding tokens are skipped.
    assert_eq!(parse_thp_active_token("[always] [madvise]"), "always");
    assert_eq!(parse_thp_active_token("[] [bad!tok] [never]"), "never");

    for invalid in [
        "",
        "   \t\r\n  ",
        "always madvise never",
        "[]",
        "[madvise",
        "madvise]",
        "[[madvise]]",
        "[mad vise]",
        "[a.b]",
        "[a:b]",
        "[../x]",
        "[a=b]",
        "[a\"b]",
        "[a'b]",
        "[a$b]",
        "[a`b]",
        "[a|b]",
        "[madviseé]",
        "[你好]",
    ] {
        assert_eq!(
            parse_thp_active_token(invalid),
            "unavailable",
            "expected unavailable for {invalid:?}"
        );
    }

    for ch in ALL_17_BIDI {
        let wrapped = format!("[mad{ch}vise]");
        assert_eq!(
            parse_thp_active_token(&wrapped),
            "unavailable",
            "bidi char {ch:?} must be rejected"
        );
    }
    for ctrl in ['\x00', '\x07', '\x0B', '\x0C', '\x1B', '\x7F', '\u{0085}', '\u{009F}'] {
        let wrapped = format!("[a{ctrl}b]");
        assert_eq!(
            parse_thp_active_token(&wrapped),
            "unavailable",
            "control char {ctrl:?} must be rejected"
        );
    }
}

#[test]
fn validate_and_render_thp_mode_sanitizes_bidi_controls_and_rejects_injections() {
    assert_eq!(validate_thp_mode("  madvise\r\n").ok(), Some("madvise"));
    assert_eq!(validate_thp_mode("\talways ").ok(), Some("always"));
    assert_eq!(validate_thp_mode("\nnever\t").ok(), Some("never"));

    for bad in [
        "",
        "   \r\n",
        "Madvise",
        "ALWAYS",
        "Never",
        "madvise\nw- /etc/passwd",
        "always; id",
        "never && reboot",
        "madvise\x00always",
        "madvise\u{202E}",
        "../madvise",
    ] {
        assert_err_contains(validate_thp_mode(bad), "invalid THP mode");
        assert_err_contains(render_thp_tmpfiles_conf(bad), "invalid THP mode");
    }

    for (mode, expected_defrag) in [
        ("madvise", "defer+madvise"),
        ("always", "madvise"),
        ("never", "never"),
    ] {
        let rendered_res = render_thp_tmpfiles_conf(mode);
        assert!(rendered_res.is_ok(), "failed to render THP mode {mode}");
        if let Ok(rendered) = rendered_res {
            assert!(rendered.ends_with('\n'));
            assert!(rendered.contains(&format!(
                "w- /sys/kernel/mm/transparent_hugepage/enabled - - - - {mode}\n"
            )));
            assert!(rendered.contains(&format!(
                "w- /sys/kernel/mm/transparent_hugepage/defrag - - - - {expected_defrag}\n"
            )));
            assert!(validate_ini_or_conf_text(&rendered).is_ok());
        }
    }

    for ch in ALL_17_BIDI {
        let raw = format!("x{ch}y");
        let res = validate_thp_mode(&raw);
        assert!(res.is_err());
        if let Err(err) = res {
            let msg = err.to_string();
            assert!(msg.contains("'xy'"), "missing stripped token for {ch:?}: {msg}");
            assert!(!msg.contains(ch), "bidi char {ch:?} leaked into {msg:?}");
        }
    }

    let ctrl_res = validate_thp_mode("bad\x1b[31m\n\r\t\x00\x07mode");
    assert!(ctrl_res.is_err());
    if let Err(err) = ctrl_res {
        let msg = err.to_string();
        assert!(msg.contains("'bad[31mmode'"), "unexpected sanitized msg: {msg}");
        for forbidden in ['\x1b', '\n', '\r', '\t', '\x00', '\x07'] {
            assert!(!msg.contains(forbidden), "control {forbidden:?} leaked");
        }
    }

    // Error display truncates at 32 Unicode scalar values AFTER stripping Bidi/controls.
    let bidi_prefix = "\u{202E}".repeat(5);
    let ascii_32 = "a".repeat(32);
    let padded_err = validate_thp_mode(&format!("{bidi_prefix}{ascii_32}Z"));
    assert_err_contains(padded_err, &format!("'{ascii_32}'"));
    let cjk_32 = "中".repeat(32);
    let cjk_res = validate_thp_mode(&"中".repeat(40));
    assert!(cjk_res.is_err());
    if let Err(err) = cjk_res {
        let msg = err.to_string();
        assert!(msg.contains(&format!("'{cjk_32}'")), "bad CJK cap: {msg}");
        assert!(!msg.contains(&"中".repeat(33)), "exceeded 32 scalar cap");
    }
}

#[test]
fn validate_sysctl_and_pacman_whitelists_enforce_exact_bounds() {
    assert!(validate_vm_tunables(0, 65_530, 10).is_ok());
    assert!(validate_vm_tunables(200, 2_147_483_642, 200).is_ok());

    assert_err_contains(validate_vm_tunables(201, 65_530, 10), "vm.swappiness");
    assert_err_contains(validate_vm_tunables(u32::MAX, 65_530, 10), "vm.swappiness");
    assert_err_contains(validate_vm_tunables(60, 0, 50), "vm.max_map_count");
    assert_err_contains(validate_vm_tunables(60, 65_529, 50), "vm.max_map_count");
    assert_err_contains(
        validate_vm_tunables(60, 2_147_483_643, 50),
        "vm.max_map_count",
    );
    assert_err_contains(validate_vm_tunables(60, u64::MAX, 50), "vm.max_map_count");
    assert_err_contains(
        validate_vm_tunables(60, 65_530, 0),
        "vm.vfs_cache_pressure",
    );
    assert_err_contains(
        validate_vm_tunables(60, 65_530, 9),
        "vm.vfs_cache_pressure",
    );
    assert_err_contains(
        validate_vm_tunables(60, 65_530, 201),
        "vm.vfs_cache_pressure",
    );
    assert_err_contains(
        validate_vm_tunables(60, 65_530, u32::MAX),
        "vm.vfs_cache_pressure",
    );

    let low_conf = render_sysctl_studio_conf(0, 65_530, 10);
    assert_eq!(
        low_conf,
        "# Managed by NiriDesk Studio · Virtual Memory & Gaming Mapping Tunables\n\
         vm.swappiness = 0\n\
         vm.max_map_count = 65530\n\
         vm.vfs_cache_pressure = 10\n"
    );
    assert!(validate_ini_or_conf_text(&low_conf).is_ok());

    let high_conf = render_sysctl_studio_conf(200, 2_147_483_642, 200);
    assert!(high_conf.contains("vm.swappiness = 200\n"));
    assert!(high_conf.contains("vm.max_map_count = 2147483642\n"));
    assert!(high_conf.contains("vm.vfs_cache_pressure = 200\n"));
    assert!(validate_ini_or_conf_text(&high_conf).is_ok());

    for ok_pd in [1, 5, 16, 32] {
        assert!(validate_pacman_parallel_downloads(ok_pd).is_ok());
    }
    for bad_pd in [0, 33, u32::MAX] {
        let res = validate_pacman_parallel_downloads(bad_pd);
        assert_err_contains(res, "ParallelDownloads");
        assert_err_contains(validate_pacman_parallel_downloads(bad_pd), "1..=32");
    }
}

#[test]
fn probe_kernel_tunables_degrades_on_invalid_utf8_oversized_and_bad_values() {
    let tmp = unique_tmp_dir("kt-degrade");
    let thp = tmp.join("thp");
    let vm = tmp.join("vm");
    assert!(fs::create_dir_all(&thp).is_ok());
    assert!(fs::create_dir_all(&vm).is_ok());

    assert!(fs::write(thp.join("enabled"), [0xFF_u8, 0xFE_u8]).is_ok());
    assert!(fs::write(thp.join("defrag"), "[madvise\u{202E}bad]\n").is_ok());
    assert!(fs::write(vm.join("swappiness"), "abc\n").is_ok());
    assert!(fs::write(vm.join("max_map_count"), "99999999999999999999999\n").is_ok());
    assert!(fs::write(vm.join("vfs_cache_pressure"), "-5\n").is_ok());
    let pac = tmp.join("pacman.conf");
    assert!(fs::write(&pac, [0x80_u8, 0x81_u8]).is_ok());

    let bad = probe_kernel_tunables_at(&thp, &vm, &pac);
    assert_eq!(bad.thp_enabled, "unavailable");
    assert_eq!(bad.thp_defrag, "unavailable");
    assert_eq!(bad.vm_swappiness, None);
    assert_eq!(bad.vm_max_map_count, None);
    assert_eq!(bad.vm_vfs_cache_pressure, None);
    assert_eq!(bad.pacman_parallel_downloads, None);
    assert!(!bad.pacman_color_enabled);

    // Oversized sysfs (> 4096 bytes) and pacman.conf (> 512 KiB) fail closed to defaults.
    let big_thp = format!("[madvise]{}", " ".repeat(4090));
    let big_pac = format!("[options]\nColor\nParallelDownloads = 8\n# {}\n", "x".repeat(512 * 1024));
    assert!(fs::write(thp.join("enabled"), big_thp).is_ok());
    assert!(fs::write(&pac, big_pac).is_ok());
    assert!(fs::write(vm.join("swappiness"), "180\r\n").is_ok());

    let capped = probe_kernel_tunables_at(&thp, &vm, &pac);
    assert_eq!(capped.thp_enabled, "unavailable");
    assert_eq!(capped.vm_swappiness, Some(180));
    assert_eq!(capped.pacman_parallel_downloads, None);
    assert!(!capped.pacman_color_enabled);

    let _ = fs::remove_dir_all(&tmp);
}
