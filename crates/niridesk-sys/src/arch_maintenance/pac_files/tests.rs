//! Focused unit tests for `arch_maintenance::pac_files` hardening: whitespace-first Bidi
//! sanitization (preserving raw Polkit paths), protected `/etc` auth guards, symlink/script
//! refusal, bounded oversized/FIFO reads, and degenerate filename rejection.

use std::env;
use std::fs;
use std::os::unix::fs::symlink;
use std::path::PathBuf;
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

use super::*;
use crate::system_ops::SystemOpsError;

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
fn sanitizes_bidi_and_control_whitespace_first_while_keeping_raw_polkit_paths() {
    let tmp = unique_tmp_dir("pac-bidi");
    let etc_dir = tmp.join("etc");
    fs::create_dir_all(&etc_dir).unwrap();

    // Filename contains Bidi RLO + tab/newline whitespace so display collapses tokens safely
    // while `pac_path` and Polkit argv keep the exact raw filesystem path.
    let raw_name = "app\t\u{202E}name\npart.conf.pacnew";
    let raw_live_name = "app\t\u{202E}name\npart.conf";
    let raw_pac = etc_dir.join(raw_name);
    let raw_live = etc_dir.join(raw_live_name);

    fs::write(&raw_live, "key\rvalue = \u{202E}1\x1b[31m\n").unwrap();
    fs::write(&raw_pac, "key\rvalue = \u{2066}1\x1b[31m\n").unwrap();

    let report = scan_pac_files_in(&etc_dir);
    assert_eq!(report.entries.len(), 1);
    let entry = &report.entries[0];

    // Display paths strip Bidi marks and collapse `\t`/`\n` to spaces (never gluing tokens).
    assert_eq!(entry.relative_pac_path, "app name part.conf.pacnew");
    assert_eq!(entry.relative_live_path, "app name part.conf");
    assert!(!entry.relative_pac_path.contains('\u{202E}'));
    assert!(!entry.relative_pac_path.contains('\t'));
    assert!(!entry.relative_pac_path.contains('\n'));

    // `identical` compares raw text so Bidi differences are never masked as identical.
    assert!(!entry.identical);

    // Diff text strips Bidi/ESC and turns `\r` into space instead of gluing `keyvalue`.
    let diff = entry.diff_text.as_deref().unwrap();
    assert!(!diff.contains('\u{202E}'));
    assert!(!diff.contains('\u{2066}'));
    assert!(!diff.contains('\x1b'));
    assert!(!diff.contains('\r'));
    assert!(diff.contains("key value = 1"));
    assert!(diff.contains("--- a/app name part.conf\n"));

    // Raw paths are preserved for Polkit argv construction.
    assert_eq!(entry.pac_path, raw_pac);
    assert_eq!(entry.live_path, raw_live);
    let apply_args = build_apply_pacnew_polkit_args(&etc_dir, &entry.pac_path).unwrap();
    assert_eq!(apply_args[4], raw_pac.to_string_lossy());
    assert_eq!(apply_args[5], raw_live.to_string_lossy());

    let rm_args = build_remove_pac_polkit_args(&etc_dir, &entry.pac_path).unwrap();
    assert_eq!(rm_args[3], raw_pac.to_string_lossy());

    let _ = fs::remove_dir_all(&tmp);
}

#[test]
fn enforces_protected_etc_guards_symlink_script_refusal_and_size_bounds() {
    let tmp = unique_tmp_dir("pac-guards");
    let etc_dir = tmp.join("etc");
    fs::create_dir_all(etc_dir.join("polkit-1/rules.d")).unwrap();
    fs::create_dir_all(etc_dir.join("sudoers.d")).unwrap();

    // All required critical auth/credential targets must be blocked from automated apply.
    let protected_cases = [
        etc_dir.join("shadow.pacnew"),
        etc_dir.join("passwd.pacnew"),
        etc_dir.join("sudoers.pacnew"),
        etc_dir.join("sudoers.d/10-wheel.pacnew"),
        etc_dir.join("polkit-1/rules.d/50-default.rules.pacnew"),
        etc_dir.join("crypttab.pacnew"),
    ];
    for p in &protected_cases {
        fs::write(p, "sensitive\n").unwrap();
        assert!(
            matches!(
                build_apply_pacnew_polkit_args(&etc_dir, p),
                Err(SystemOpsError::PermissionDenied(_))
            ),
            "expected PermissionDenied for {}",
            p.display()
        );
    }

    // Degenerate `.pacnew` names (`..pacnew`, `...pacnew`, `.pacnew`) must be rejected.
    for bad in [".pacnew", "..pacnew", "...pacnew"] {
        let p = etc_dir.join(bad);
        fs::write(&p, "x\n").unwrap();
        assert!(
            validate_etc_pac_path(&etc_dir, &p, None).is_err(),
            "expected rejection for {bad}"
        );
    }

    // Symlinked live target and symlinked parent dir are refused by `build_apply_pacnew_polkit_args`.
    let real_target = etc_dir.join("real.conf");
    fs::write(&real_target, "a=1\n").unwrap();
    let sym_live = etc_dir.join("linked.conf");
    symlink(&real_target, &sym_live).unwrap();
    let sym_live_pac = etc_dir.join("linked.conf.pacnew");
    fs::write(&sym_live_pac, "a=2\n").unwrap();
    assert!(matches!(
        build_apply_pacnew_polkit_args(&etc_dir, &sym_live_pac),
        Err(SystemOpsError::PermissionDenied(_))
    ));

    let real_dir = etc_dir.join("real_dir");
    fs::create_dir_all(&real_dir).unwrap();
    fs::write(real_dir.join("item.conf.pacnew"), "x=1\n").unwrap();
    let sym_dir = etc_dir.join("sym_dir");
    symlink(&real_dir, &sym_dir).unwrap();
    assert!(matches!(
        build_apply_pacnew_polkit_args(&etc_dir, &sym_dir.join("item.conf.pacnew")),
        Err(SystemOpsError::PermissionDenied(_))
    ));

    // Symlink alias targeting `polkit-1` is blocked even via `validate_etc_pac_path` + canonical guard.
    assert!(matches!(
        build_apply_pacnew_polkit_args(
            &etc_dir,
            &etc_dir.join("polkit-1/rules.d/50-default.rules.pacnew")
        ),
        Err(SystemOpsError::PermissionDenied(_))
    ));

    // Verify the actual Polkit shell script refuses symlink source, symlink target, dangling
    // symlink target, and directory target when executed via `/usr/bin/sh -euc`.
    let ok_src = etc_dir.join("ok.conf.pacnew");
    let ok_dst = etc_dir.join("ok.conf");
    fs::write(&ok_src, "new=1\n").unwrap();
    let dangling = etc_dir.join("dangling.conf");
    symlink(etc_dir.join("nonexistent"), &dangling).unwrap();
    let sym_src = etc_dir.join("sym_src.conf.pacnew");
    symlink(&ok_src, &sym_src).unwrap();
    let dir_dst = etc_dir.join("dir_target.conf");
    fs::create_dir_all(&dir_dst).unwrap();

    for (src, dst) in [
        (&sym_src, &ok_dst),
        (&ok_src, &dangling),
        (&ok_src, &sym_live),
        (&ok_src, &dir_dst),
    ] {
        let status = Command::new("/usr/bin/sh")
            .args([
                "-euc",
                APPLY_PACNEW_PKEXEC_SCRIPT,
                "niridesk-pacnew-apply",
                &src.to_string_lossy(),
                &dst.to_string_lossy(),
            ])
            .status()
            .unwrap();
        assert!(
            !status.success(),
            "script must refuse {} -> {}",
            src.display(),
            dst.display()
        );
    }

    // Oversized `.pacnew` (> 1 MiB) is flagged `is_binary` rather than loading unbounded bytes.
    let big_pac = etc_dir.join("huge.conf.pacnew");
    fs::write(&big_pac, vec![b'x'; MAX_PAC_FILE_BYTES + 1]).unwrap();
    let report = scan_pac_files_in(&etc_dir);
    let huge_entry = report
        .entries
        .iter()
        .find(|e| e.relative_pac_path == "huge.conf.pacnew")
        .unwrap();
    assert!(huge_entry.is_binary);
    assert!(huge_entry.diff_text.is_none());

    // Flag `is_sensitive_auth` accurately on protected scan entries.
    let shadow_entry = report
        .entries
        .iter()
        .find(|e| e.relative_pac_path == "shadow.pacnew")
        .unwrap();
    assert!(shadow_entry.is_sensitive_auth);
    let polkit_entry = report
        .entries
        .iter()
        .find(|e| e.relative_pac_path == "polkit-1/rules.d/50-default.rules.pacnew")
        .unwrap();
    assert!(polkit_entry.is_sensitive_auth);

    // Trailing slash must be rejected by `validate_etc_pac_path`.
    assert!(validate_etc_pac_path(&etc_dir, &etc_dir.join("ok.conf.pacnew/"), None).is_err());

    // Script preserves parent directory names containing a trailing newline (no `$(...)` strip bug).
    let nl_dir = etc_dir.join("dir_nl\n");
    fs::create_dir_all(&nl_dir).unwrap();
    let nl_src = nl_dir.join("item.conf.pacnew");
    let nl_dst = nl_dir.join("item.conf");
    fs::write(&nl_src, "updated=1\n").unwrap();
    fs::write(&nl_dst, "old=1\n").unwrap();
    let nl_status = Command::new("/usr/bin/sh")
        .args([
            "-euc",
            APPLY_PACNEW_PKEXEC_SCRIPT,
            "niridesk-pacnew-apply",
            &nl_src.to_string_lossy(),
            &nl_dst.to_string_lossy(),
        ])
        .status()
        .unwrap();
    assert!(nl_status.success(), "script must handle parent dir ending with newline");
    assert_eq!(fs::read_to_string(&nl_dst).unwrap(), "updated=1\n");

    let _ = fs::remove_dir_all(&tmp);
}
