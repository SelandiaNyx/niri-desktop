//! Temp-dir unit tests for `.pacnew`/`.pacsave` scanning, containment enforcement, and config
//! backup archive safety.
//!
//! - **What this file owns**: Depth/permission/symlink bounds for `.pacnew`/`.pacsave` scans,
//!   backup preparation & Polkit arg containment, and stored backup archive listing/read/delete.
//! - **Safety boundaries**: Strictly temp-dir fixtures; zero real `/etc` mutations.

use std::ffi::OsStr;
use std::fs;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;

use super::super::*;
use super::unique_tmp_dir;
use crate::system_ops::SystemOpsError;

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
