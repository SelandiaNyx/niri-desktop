//! Unit tests for `kernel_tunables`.

use std::env;
use std::fs;
use std::time::{SystemTime, UNIX_EPOCH};

use super::polkit_apply::{SYSCTL_APPLY_PKEXEC_SCRIPT, THP_APPLY_PKEXEC_SCRIPT};
use super::*;
use crate::system_ops::{validate_ini_or_conf_text, write_staged_polkit_file};

fn unique_tmp_dir(tag: &str) -> std::path::PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let p = env::temp_dir().join(format!("niridesk-{tag}-{}-{nanos}", std::process::id()));
    let _ = fs::remove_dir_all(&p);
    fs::create_dir_all(&p).unwrap();
    p
}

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
fn patch_pacman_conf_preserves_comments_repos_and_handles_all_cases() {
    let sample = "\
# /etc/pacman.conf
[options]
# Keep my comments intact
HoldPkg     = pacman glibc
#Color
ILoveCandy
#ParallelDownloads = 5
SigLevel    = Required DatabaseOptional

[core]
Include = /etc/pacman.d/mirrorlist

[custom-local]
SigLevel = Optional TrustAll
Server = file:///srv/repo
";
    let enabled = patch_pacman_conf_options(sample, 10, true);
    assert!(enabled.contains("# Keep my comments intact\n"));
    assert!(enabled.contains("ILoveCandy\n"));
    assert!(enabled.contains("\nColor\n"));
    assert!(enabled.contains("\nParallelDownloads = 10\n"));
    assert!(enabled.contains("[custom-local]\nSigLevel = Optional TrustAll\n"));
    let (pd, col) = parse_pacman_conf_options(&enabled);
    assert_eq!(pd, Some(10));
    assert!(col);

    let disabled = patch_pacman_conf_options(&enabled, 5, false);
    assert!(disabled.contains("\n#Color\n"));
    assert!(disabled.contains("\nParallelDownloads = 5\n"));
    let (pd2, col2) = parse_pacman_conf_options(&disabled);
    assert_eq!(pd2, Some(5));
    assert!(!col2);

    let minimal = "[options]\nHoldPkg = pacman glibc\n\n[extra]\nInclude = /etc/pacman.d/mirrorlist\n";
    let added = patch_pacman_conf_options(minimal, 8, true);
    let (pd3, col3) = parse_pacman_conf_options(&added);
    assert_eq!(pd3, Some(8));
    assert!(col3);
    let opts_pos = added.find("ParallelDownloads = 8").unwrap();
    let extra_pos = added.find("[extra]").unwrap();
    assert!(opts_pos < extra_pos);

    let staged = write_staged_polkit_file(b"test\n").unwrap();
    let thp_args = build_thp_polkit_args(&staged.file_path).unwrap();
    assert!(thp_args.iter().any(|a| a.contains("systemd-tmpfiles --create")));
    assert_eq!(thp_args.last().map(String::as_str), Some(THP_TMPFILES_PATH));

    let sysctl_args = build_sysctl_polkit_args(&staged.file_path).unwrap();
    assert!(sysctl_args.iter().any(|a| a.contains("sysctl --load")));
    assert_eq!(sysctl_args.last().map(String::as_str), Some(SYSCTL_STUDIO_PATH));

    let pac_args = build_pacman_polkit_args(&staged.file_path).unwrap();
    assert_eq!(pac_args[0], "install");
    assert_eq!(pac_args[1], "-Dm0644");
    assert_eq!(pac_args[3], PACMAN_CONF_PATH);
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
fn polkit_scripts_guard_against_symlinks_and_set_private_umask() {
    for script in [THP_APPLY_PKEXEC_SCRIPT, SYSCTL_APPLY_PKEXEC_SCRIPT] {
        assert!(script.starts_with("umask 077;"), "missing umask 077: {script}");
        assert!(script.contains("[ -L \"$2\" ]"), "missing symlink guard: {script}");
        assert!(script.contains("trap cleanup EXIT"), "missing EXIT trap: {script}");
        assert!(
            script.contains("if [ -n \"$orig\" ]; then rm -f -- \"$orig\"; fi;"),
            "missing empty-orig guard: {script}"
        );
    }
}
