//! Focused unit tests for `arch_maintenance::pac_files` hardening: whitespace-first Bidi
//! sanitization (preserving raw Polkit paths), protected `/etc` auth guards, symlink/script
//! refusal, bounded oversized/FIFO reads, and degenerate filename rejection.

use std::env;
use std::ffi::OsStr;
use std::fs;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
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

#[test]
fn sanitize_helpers_strip_all_bidi_and_control_edge_cases() {
    let all_17_bidi = [
        '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}',
        '\u{202B}', '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}',
        '\u{2068}', '\u{2069}', '\u{FEFF}',
    ];

    for ch in all_17_bidi {
        assert!(sanitize::is_bidi_or_format_char(ch), "expected bidi {ch:?}");
        let raw = format!("foo{ch}bar");
        assert_eq!(sanitize::sanitize_display_path(&raw, 16), "foobar");
        assert_eq!(sanitize::sanitize_diff_text(&raw), "foobar");
    }

    assert_eq!(sanitize::sanitize_display_path("", 16), "");
    assert_eq!(sanitize::sanitize_display_path("abc", 0), "");
    assert_eq!(
        sanitize::sanitize_display_path("  \u{202E}a\t\n\r\x0B\x0C\u{0085}b   c  ", 32),
        "a b c"
    );
    // Trailing collapsed space is popped when truncation lands right after whitespace.
    assert_eq!(sanitize::sanitize_display_path("a b c", 2), "a");
    assert_eq!(sanitize::sanitize_display_path("a\u{202E}b\u{200B}c", 2), "ab");
    assert_eq!(sanitize::sanitize_display_path("a\x00\x07\x1b\x7fb", 16), "ab");
    assert_eq!(
        sanitize::sanitize_display_path("\u{202E}\u{2066}\x00\x1b \t\n", 16),
        ""
    );

    // `sanitize_diff_text` preserves `\n`/`\t`, maps other whitespace (incl. `\r`) to `' '`,
    // and strips remaining C0/C1/DEL control chars.
    assert_eq!(
        sanitize::sanitize_diff_text("a\r\nb\x0B\x0Cc\u{0085}d\u{00A0}e\tf\x00\x07\x1b\x7fg"),
        "a \nb  c d e\tfg"
    );
    assert_eq!(sanitize::sanitize_diff_text(""), "");
}

#[test]
fn validate_detect_and_protected_path_edge_cases() {
    assert_eq!(PacFileKind::Pacnew.suffix(), ".pacnew");
    assert_eq!(PacFileKind::Pacsave.suffix(), ".pacsave");

    assert_eq!(
        validate::detect_pac_kind_and_live_name("pacman.conf.pacnew"),
        Some((PacFileKind::Pacnew, "pacman.conf".to_string()))
    );
    assert_eq!(
        validate::detect_pac_kind_and_live_name("old.conf.pacsave"),
        Some((PacFileKind::Pacsave, "old.conf".to_string()))
    );
    assert_eq!(
        validate::detect_pac_kind_and_live_name(".hidden.pacnew"),
        Some((PacFileKind::Pacnew, ".hidden".to_string()))
    );
    assert_eq!(
        validate::detect_pac_kind_and_live_name("a.pacnew.pacsave"),
        Some((PacFileKind::Pacsave, "a.pacnew".to_string()))
    );

    // Case-sensitive suffixes and degenerate stems are rejected.
    for bad in [
        "",
        "foo.conf",
        "foo.conf.PACNEW",
        "foo.conf.pacorig",
        ".pacnew",
        ".pacsave",
        "..pacnew",
        "..pacsave",
        "...pacnew",
        "...pacsave",
    ] {
        assert_eq!(
            validate::detect_pac_kind_and_live_name(bad),
            None,
            "expected None for {bad:?}"
        );
    }

    assert!(validate::has_parent_dir_traversal(Path::new("/etc/../shadow")));
    assert!(validate::has_parent_dir_traversal(Path::new("..")));
    assert!(!validate::has_parent_dir_traversal(Path::new(
        "/etc/foo..bar/baz.conf.pacnew"
    )));
    assert!(!validate::has_parent_dir_traversal(Path::new(
        "/etc/./foo.conf.pacnew"
    )));

    let etc = Path::new("/etc");
    // Case-insensitive protected dirs, names, and delegated sensitive `/etc` rules.
    for protected in [
        "shadow.pacnew",
        "SHADOW.pacnew",
        "shadow-.pacsave",
        "gshadow.pacnew",
        "gshadow-.pacnew",
        "opasswd.pacnew",
        "passwd.pacnew",
        "passwd-.pacnew",
        "group.pacnew",
        "group-.pacnew",
        "sudoers.pacnew",
        "SUDOERS.D/10-admin.pacnew",
        "PolKit-1/rules.d/50-default.rules.pacnew",
        "pam.d/system-auth.pacnew",
        "security/limits.conf.pacnew",
        "sshd_config.d/99-local.conf.pacnew",
        "master.passwd.pacnew",
        "crypttab.pacnew",
        "systemd/system/foo.service.pacnew",
        "ssh_host_ed25519_key.pacnew",
        "tls/server.pem.pacnew",
        "wpa_supplicant/wpa_supplicant.conf.pacnew",
        "fstab.pacnew",
        "ld.so.preload.pacnew",
        "doas.conf.pacnew",
        "machine-id.pacnew",
    ] {
        let p = etc.join(protected);
        assert!(
            validate::is_protected_pac_path(etc, &p),
            "expected protected for {}",
            p.display()
        );
    }

    for normal in [
        "pacman.conf.pacnew",
        "mkinitcpio.conf.pacnew",
        "systemd/journald.conf.pacnew",
        "resolv.conf.pacsave",
    ] {
        let p = etc.join(normal);
        assert!(
            !validate::is_protected_pac_path(etc, &p),
            "unexpected protected flag for {}",
            p.display()
        );
    }
}

#[test]
fn validate_etc_pac_path_and_resolve_edge_cases() {
    let tmp = unique_tmp_dir("pac-validate-edge");
    let etc_dir = tmp.join("etc");
    fs::create_dir_all(&etc_dir).unwrap();

    let pacnew = etc_dir.join("app.conf.pacnew");
    let pacsave = etc_dir.join("app.conf.pacsave");
    let plain = etc_dir.join("app.conf");
    fs::write(&pacnew, "a=1\n").unwrap();
    fs::write(&pacsave, "b=1\n").unwrap();
    fs::write(&plain, "c=1\n").unwrap();

    // Relative paths and `..` traversal in root or target are rejected.
    assert!(matches!(
        validate_etc_pac_path(Path::new("etc"), &pacnew, None),
        Err(SystemOpsError::PermissionDenied(_))
    ));
    assert!(matches!(
        validate_etc_pac_path(&etc_dir, Path::new("app.conf.pacnew"), None),
        Err(SystemOpsError::PermissionDenied(_))
    ));
    assert!(matches!(
        validate_etc_pac_path(&etc_dir.join("..").join("etc"), &pacnew, None),
        Err(SystemOpsError::PermissionDenied(_))
    ));

    // NUL byte and non-pac suffixes fail with Validation.
    let nul_path = Path::new(OsStr::from_bytes(b"/etc/bad\0name.pacnew"));
    assert!(matches!(
        validate_etc_pac_path(Path::new("/etc"), nul_path, None),
        Err(SystemOpsError::Validation(_))
    ));
    let nul_root = Path::new(OsStr::from_bytes(b"/etc\0bad"));
    assert!(matches!(
        validate_etc_pac_path(nul_root, &pacnew, None),
        Err(SystemOpsError::Validation(_))
    ));
    assert!(matches!(
        validate_etc_pac_path(&etc_dir, &plain, None),
        Err(SystemOpsError::Validation(_))
    ));

    // `expected_kind` matches `.pacsave` and rejects mismatched `.pacnew`.
    assert!(validate_etc_pac_path(&etc_dir, &pacsave, Some(PacFileKind::Pacsave)).is_ok());
    assert!(matches!(
        validate_etc_pac_path(&etc_dir, &pacnew, Some(PacFileKind::Pacsave)),
        Err(SystemOpsError::Validation(_))
    ));

    // Missing `etc_root` and missing parent subdir fail with PermissionDenied.
    assert!(matches!(
        validate_etc_pac_path(&tmp.join("missing_etc"), &pacnew, None),
        Err(SystemOpsError::PermissionDenied(_))
    ));
    assert!(matches!(
        validate_etc_pac_path(&etc_dir, &etc_dir.join("no_such_dir/x.conf.pacnew"), None),
        Err(SystemOpsError::PermissionDenied(_))
    ));

    // Directory named `*.pacnew` and in-tree symlinked `.pacnew` are both refused.
    let dir_pac = etc_dir.join("dir.conf.pacnew");
    fs::create_dir_all(&dir_pac).unwrap();
    assert!(matches!(
        validate_etc_pac_path(&etc_dir, &dir_pac, None),
        Err(SystemOpsError::PermissionDenied(_))
    ));
    let in_tree_sym = etc_dir.join("in_tree.conf.pacnew");
    symlink(&pacnew, &in_tree_sym).unwrap();
    assert!(matches!(
        validate_etc_pac_path(&etc_dir, &in_tree_sym, None),
        Err(SystemOpsError::PermissionDenied(_))
    ));

    // Non-UTF-8 leaf name and valid leaf under non-UTF-8 subdir both fail with Validation.
    let bad_leaf = etc_dir.join(OsStr::from_bytes(b"bad\xff.pacnew"));
    assert!(matches!(
        validate_etc_pac_path(&etc_dir, &bad_leaf, None),
        Err(SystemOpsError::Validation(_))
    ));
    let bad_dir = etc_dir.join(OsStr::from_bytes(b"dir\xff"));
    fs::create_dir_all(&bad_dir).unwrap();
    let under_bad_dir = bad_dir.join("ok.conf.pacnew");
    fs::write(&under_bad_dir, "v=1\n").unwrap();
    assert!(matches!(
        validate_etc_pac_path(&etc_dir, &under_bad_dir, None),
        Err(SystemOpsError::Validation(_))
    ));

    // Directory live target and case-insensitive/systemd-system auth files are refused on apply.
    let live_is_dir_pac = etc_dir.join("is_dir.conf.pacnew");
    fs::create_dir_all(etc_dir.join("is_dir.conf")).unwrap();
    fs::write(&live_is_dir_pac, "k=1\n").unwrap();
    assert!(matches!(
        build_apply_pacnew_polkit_args(&etc_dir, &live_is_dir_pac),
        Err(SystemOpsError::PermissionDenied(_))
    ));

    let upper_shadow = etc_dir.join("SHADOW.pacnew");
    fs::write(&upper_shadow, "root::0:0:::::\n").unwrap();
    assert!(matches!(
        build_apply_pacnew_polkit_args(&etc_dir, &upper_shadow),
        Err(SystemOpsError::PermissionDenied(_))
    ));
    // Removing a stray protected `.pacnew` remains allowed because it never overwrites live auth.
    assert!(build_remove_pac_polkit_args(&etc_dir, &upper_shadow).is_ok());

    let unit_dir = etc_dir.join("systemd/system");
    fs::create_dir_all(&unit_dir).unwrap();
    let unit_pac = unit_dir.join("custom.service.pacnew");
    fs::write(&unit_pac, "[Unit]\n").unwrap();
    assert!(matches!(
        build_apply_pacnew_polkit_args(&etc_dir, &unit_pac),
        Err(SystemOpsError::PermissionDenied(_))
    ));

    // Polkit script rejects empty args, equal src/dst, and symlinked parent dir; accepts
    // fresh target creation and leading-dash basenames safely.
    let pacnew_str = pacnew.to_string_lossy().into_owned();
    for argv in [
        ["niridesk-pacnew-apply", "", "/tmp/dst"],
        ["niridesk-pacnew-apply", "/tmp/src", ""],
        ["niridesk-pacnew-apply", pacnew_str.as_str(), pacnew_str.as_str()],
    ] {
        let mut cmd = Command::new("/usr/bin/sh");
        cmd.args(["-euc", APPLY_PACNEW_PKEXEC_SCRIPT]);
        cmd.args(argv);
        assert!(!cmd.status().unwrap().success());
    }

    let real_parent = etc_dir.join("real_parent");
    let link_parent = etc_dir.join("link_parent");
    fs::create_dir_all(&real_parent).unwrap();
    symlink(&real_parent, &link_parent).unwrap();
    let parent_src = real_parent.join("p.conf.pacnew");
    fs::write(&parent_src, "p=1\n").unwrap();
    let sym_parent_status = Command::new("/usr/bin/sh")
        .args([
            "-euc",
            APPLY_PACNEW_PKEXEC_SCRIPT,
            "niridesk-pacnew-apply",
            &link_parent.join("p.conf.pacnew").to_string_lossy(),
            &link_parent.join("p.conf").to_string_lossy(),
        ])
        .status()
        .unwrap();
    assert!(!sym_parent_status.success());

    let dash_src = etc_dir.join("-dash.conf.pacnew");
    let dash_dst = etc_dir.join("-dash.conf");
    fs::write(&dash_src, "dash=ok\n").unwrap();
    let dash_status = Command::new("/usr/bin/sh")
        .args([
            "-euc",
            APPLY_PACNEW_PKEXEC_SCRIPT,
            "niridesk-pacnew-apply",
            &dash_src.to_string_lossy(),
            &dash_dst.to_string_lossy(),
        ])
        .status()
        .unwrap();
    assert!(dash_status.success());
    assert!(!dash_src.exists());
    assert_eq!(fs::read_to_string(&dash_dst).unwrap(), "dash=ok\n");

    let _ = fs::remove_dir_all(&tmp);
}

#[test]
fn scanner_handles_bounds_binary_utf8_and_live_target_symlinks() {
    let tmp = unique_tmp_dir("pac-scan-edge");
    let etc_dir = tmp.join("etc");
    let outside_dir = tmp.join("outside");
    let sub_dir = etc_dir.join("sub");
    fs::create_dir_all(&sub_dir).unwrap();
    fs::create_dir_all(&outside_dir).unwrap();

    // Missing root and regular-file root degrade to empty reports.
    let regular = tmp.join("not_a_dir");
    fs::write(&regular, "x").unwrap();
    assert!(scan_pac_files_in(&tmp.join("missing")).entries.is_empty());
    assert!(scan_pac_files_in(&regular).entries.is_empty());

    // `max_entries == 0` returns immediately without marking truncated.
    let zero_report = scan_pac_files_in_with_limits(&etc_dir, 4, 0);
    assert!(zero_report.entries.is_empty());
    assert_eq!(zero_report.scanned_entries, 0);
    assert!(!zero_report.truncated_by_limit);

    // Depth-0 vs depth-1 entries and directory named `*.pacnew`.
    fs::write(etc_dir.join("b_root.conf.pacnew"), "b=1\n").unwrap();
    fs::write(etc_dir.join("a_bin.conf.pacnew"), [0xff_u8, 0xfe, 0x00]).unwrap();
    fs::create_dir_all(etc_dir.join("fake_dir.conf.pacnew")).unwrap();
    fs::write(sub_dir.join("child.conf.pacnew"), "c=1\n").unwrap();

    // In-tree symlinked live target is read safely; out-of-tree live target symlink skips entry.
    let shared_live = etc_dir.join("shared.conf");
    fs::write(&shared_live, "s=1\n").unwrap();
    symlink(&shared_live, etc_dir.join("in_sym.conf")).unwrap();
    fs::write(etc_dir.join("in_sym.conf.pacnew"), "s=2\n").unwrap();

    let outside_live = outside_dir.join("ext.conf");
    fs::write(&outside_live, "ext=1\n").unwrap();
    symlink(&outside_live, etc_dir.join("out_sym.conf")).unwrap();
    fs::write(etc_dir.join("out_sym.conf.pacnew"), "ext=2\n").unwrap();

    // `max_depth == 0` includes root files only and excludes `sub/child.conf.pacnew`.
    let depth0 = scan_pac_files_in_with_limits(&etc_dir, 0, 100);
    let d0_rels: Vec<&str> = depth0
        .entries
        .iter()
        .map(|e| e.relative_pac_path.as_str())
        .collect();
    assert!(d0_rels.contains(&"b_root.conf.pacnew"));
    assert!(!d0_rels.iter().any(|r| r.contains("child.conf.pacnew")));

    let full = scan_pac_files_in(&etc_dir);
    let rels: Vec<&str> = full
        .entries
        .iter()
        .map(|e| e.relative_pac_path.as_str())
        .collect();
    assert_eq!(
        rels,
        vec![
            "a_bin.conf.pacnew",
            "b_root.conf.pacnew",
            "in_sym.conf.pacnew",
            "sub/child.conf.pacnew",
        ]
    );
    assert!(full.entries[0].is_binary);
    assert!(full.entries[0].diff_text.is_none());
    assert!(full.entries[2].live_exists);
    assert!(
        full.entries[2]
            .diff_text
            .as_deref()
            .unwrap()
            .contains("+s=2")
    );

    let _ = fs::remove_dir_all(&tmp);
}
