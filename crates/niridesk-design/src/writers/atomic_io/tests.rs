//! Unit tests for `writers::atomic_io`.
//!
//! Covers symlink-safe atomic writes, bounded helper execution, strict executable resolution,
//! managed block merging/recovery, XDG config home validation, all 17 canonical Unicode Bidi
//! chars, all 65 C0+C1+DEL controls, and all 18 non-ASCII non-control Unicode whitespace chars.

use std::collections::HashMap;
use std::ffi::{OsStr, OsString};
use std::fs;
use std::io;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use super::text_blocks::strip_managed_block;
use super::*;

static SANDBOX_SEQ: AtomicU64 = AtomicU64::new(0);

const ALL_17_BIDI_CHARS: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}',
    '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
    '\u{FEFF}',
];

/// All 18 non-ASCII, non-control Unicode whitespace characters (`char::is_whitespace() && !is_control()`).
const NON_CONTROL_UNICODE_WS_18: [char; 18] = [
    '\u{00A0}', '\u{1680}', '\u{2000}', '\u{2001}', '\u{2002}', '\u{2003}', '\u{2004}', '\u{2005}',
    '\u{2006}', '\u{2007}', '\u{2008}', '\u{2009}', '\u{200A}', '\u{2028}', '\u{2029}', '\u{202F}',
    '\u{205F}', '\u{3000}',
];

fn all_65_controls() -> Vec<char> {
    let controls: Vec<char> = ('\u{0000}'..='\u{001F}')
        .chain(std::iter::once('\u{007F}'))
        .chain('\u{0080}'..='\u{009F}')
        .collect();
    assert_eq!(controls.len(), 65);
    controls
}

/// RAII temporary sandbox directory keyed by PID and monotonic sequence number.
struct TempSandbox {
    path: PathBuf,
}

impl TempSandbox {
    fn new(tag: &str) -> Self {
        let seq = SANDBOX_SEQ.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "niridesk-atomic-io-{tag}-{}-{seq}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).expect("create temp sandbox");
        Self { path }
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempSandbox {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

#[test]
fn strip_managed_block_preserves_user_lines_when_end_marker_is_missing() {
    let corrupted = format!("{MANAGED_BEGIN}\nosd-font=\"Old\"\nhwdec=vaapi\nvo=gpu-next\n");
    let stripped = strip_managed_block(&corrupted);
    assert!(stripped.contains("hwdec=vaapi"));
    assert!(stripped.contains("vo=gpu-next"));
    assert!(!stripped.contains(MANAGED_BEGIN));
}

#[test]
fn strip_managed_block_handles_multiple_blocks_orphans_indent_and_crlf() {
    assert_eq!(strip_managed_block(""), "");
    assert_eq!(strip_managed_block("\n\n\n"), "");
    assert_eq!(strip_managed_block("user=1"), "user=1\n");

    let multi = format!(
        "  {MANAGED_BEGIN}  \r\na=1\r\n  {MANAGED_END}\t\r\nuser_a=true\r\n\
         {MANAGED_BEGIN}\r\nb=2\r\n{MANAGED_END}\r\n{MANAGED_END}\r\nuser_b=false"
    );
    let stripped = strip_managed_block(&multi);
    assert_eq!(stripped, format!("user_a=true\n{MANAGED_END}\nuser_b=false\n"));
    assert!(!stripped.contains("a=1"));
    assert!(!stripped.contains("b=2"));

    let only_block = format!("{MANAGED_BEGIN}\nonly=1\n{MANAGED_END}\n");
    assert_eq!(strip_managed_block(&only_block), "");
}

#[test]
fn upsert_managed_block_handles_none_empty_idempotence_and_user_lines() {
    let block_v1 = format!("{MANAGED_BEGIN}\nkey=1\n{MANAGED_END}\n");
    let block_v2 = format!("{MANAGED_BEGIN}\nkey=2\n{MANAGED_END}\n");

    assert_eq!(upsert_managed_block(None, &block_v1), block_v1);
    assert_eq!(upsert_managed_block(Some(""), &block_v1), block_v1);
    assert_eq!(upsert_managed_block(Some(&block_v1), &block_v2), block_v2);

    let merged = upsert_managed_block(Some("\n\nuser_opt=yes\n"), &block_v1);
    let updated = upsert_managed_block(Some(&merged), &block_v2);
    assert_eq!(updated, format!("{block_v2}\nuser_opt=yes\n"));
    assert_eq!(upsert_managed_block(Some(&updated), &block_v2), updated);
}

#[test]
fn atomic_write_text_and_symlink_rejection_protect_files_and_parents() {
    let sandbox = TempSandbox::new("symlink");
    let nested = sandbox.path().join("a/b/theme.conf");
    atomic_write_text(&nested, "hello = true\n").expect("atomic write succeeds");
    assert_eq!(
        read_existing_non_symlink(&nested).unwrap().as_deref(),
        Some("hello = true\n")
    );

    let missing = sandbox.path().join("missing.conf");
    assert_eq!(read_existing_non_symlink(&missing).unwrap(), None);

    let file_link = sandbox.path().join("file-link.conf");
    std::os::unix::fs::symlink(&nested, &file_link).unwrap();
    assert!(matches!(
        read_existing_non_symlink(&file_link),
        Err(DesignWriteError::SymlinkRejected(_))
    ));
    assert!(matches!(
        atomic_write_text(&file_link, "x"),
        Err(DesignWriteError::SymlinkRejected(_))
    ));

    // Dangling file symlink must be rejected without creating its target.
    let dangling_target = sandbox.path().join("never-created.conf");
    let dangling_link = sandbox.path().join("dangling.conf");
    std::os::unix::fs::symlink(&dangling_target, &dangling_link).unwrap();
    assert!(matches!(
        atomic_write_text(&dangling_link, "nope"),
        Err(DesignWriteError::SymlinkRejected(_))
    ));
    assert!(!dangling_target.exists());
    assert!(matches!(
        read_existing_non_symlink(&dangling_link),
        Err(DesignWriteError::SymlinkRejected(_))
    ));

    let dir_link = sandbox.path().join("dir-link");
    std::os::unix::fs::symlink(sandbox.path().join("a"), &dir_link).unwrap();
    assert!(matches!(
        atomic_write_text(&dir_link.join("child.conf"), "x"),
        Err(DesignWriteError::SymlinkRejected(_))
    ));
    let dangling_dir_link = sandbox.path().join("dangling-dir-link");
    std::os::unix::fs::symlink(sandbox.path().join("no-such-dir"), &dangling_dir_link).unwrap();
    assert!(matches!(
        atomic_write_text(&dangling_dir_link.join("child.conf"), "x"),
        Err(DesignWriteError::SymlinkRejected(_))
    ));

    let ancestor_target = dir_link.join("b/via-ancestor.conf");
    atomic_write_text(&ancestor_target, "ok = true\n")
        .expect("UID-owned ancestor symlink must be permitted for Stow/repo dotfiles");
    assert_eq!(
        read_existing_non_symlink(&ancestor_target)
            .unwrap()
            .as_deref(),
        Some("ok = true\n")
    );
}

#[test]
fn atomic_write_text_handles_overwrite_utf8_special_names_errors_and_tmp_cleanup() {
    let sandbox = TempSandbox::new("write-edge");
    let weird = sandbox.path().join("dir 'with' $ & %/cfg \\name.conf");
    let payload = "主题 = \"霓虹夜色\"\nemoji = \"🎧\"\n";
    atomic_write_text(&weird, payload).expect("special path write succeeds");
    assert_eq!(
        read_existing_non_symlink(&weird).unwrap().as_deref(),
        Some(payload)
    );

    // Overwriting with empty content succeeds and leaves no stray `.tmp-*` files.
    atomic_write_text(&weird, "").expect("empty overwrite succeeds");
    assert_eq!(read_existing_non_symlink(&weird).unwrap().as_deref(), Some(""));
    let entries: Vec<_> = fs::read_dir(weird.parent().unwrap())
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .collect();
    assert_eq!(entries.len(), 1);

    // Root path has no parent directory.
    match reject_if_symlink_target(Path::new("/")) {
        Err(DesignWriteError::Io { source, .. }) => {
            assert_eq!(source.kind(), io::ErrorKind::InvalidInput);
        }
        other => panic!("expected InvalidInput for root path, got {other:?}"),
    }

    // Renaming a temp file over an existing directory fails and cleans up the temp file.
    let dir_target = sandbox.path().join("existing-dir");
    fs::create_dir_all(&dir_target).unwrap();
    assert!(matches!(
        atomic_write_text(&dir_target, "data"),
        Err(DesignWriteError::Io { .. })
    ));
    let leftovers: Vec<_> = fs::read_dir(sandbox.path())
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|n| n.contains(".tmp-"))
        .collect();
    assert!(leftovers.is_empty(), "leftover tmp files: {leftovers:?}");

    // Legal 250-byte ASCII and multi-byte UTF-8 filenames (under Linux NAME_MAX=255) succeed.
    for (name, body) in [("a".repeat(250), "x"), (format!("a{}", "中".repeat(83)), "u")] {
        let long_path = sandbox.path().join(&name);
        atomic_write_text(&long_path, body).expect("250-byte filename atomic write succeeds");
        assert_eq!(read_existing_non_symlink(&long_path).unwrap().as_deref(), Some(body));
    }

    // Overwriting preserves existing regular file modes (e.g. 0o600/0o755) via fchmod.
    let mode_path = sandbox.path().join("mode-keep.conf");
    atomic_write_text(&mode_path, "new").expect("initial write");
    assert_eq!(fs::metadata(&mode_path).unwrap().permissions().mode() & 0o777, 0o644);
    for mode in [0o600, 0o755, 0o664] {
        fs::set_permissions(&mode_path, fs::Permissions::from_mode(mode)).unwrap();
        atomic_write_text(&mode_path, "upd").expect("overwrite preserves mode");
        assert_eq!(fs::metadata(&mode_path).unwrap().permissions().mode() & 0o777, mode);
    }
}

#[test]
fn atomic_write_text_concurrent_writes_leave_valid_file_without_tmp_leaks() {
    let sandbox = TempSandbox::new("concurrent");
    let target = sandbox.path().join("shared.conf");
    std::thread::scope(|s| {
        for tid in 0..4_u32 {
            let p = target.clone();
            s.spawn(move || {
                for iter in 0..8_u32 {
                    let body = format!("tid={tid}\niter={iter}\n");
                    atomic_write_text(&p, &body).expect("concurrent atomic write succeeds");
                }
            });
        }
    });

    let final_body = read_existing_non_symlink(&target).unwrap().unwrap();
    assert!(final_body.starts_with("tid="));
    assert!(final_body.contains("\niter="));
    let tmp_count = fs::read_dir(sandbox.path())
        .unwrap()
        .filter(|e| {
            e.as_ref()
                .ok()
                .is_some_and(|d| d.file_name().to_string_lossy().contains(".tmp-"))
        })
        .count();
    assert_eq!(tmp_count, 0);
}

#[test]
fn read_existing_non_symlink_enforces_exact_size_utf8_fifo_and_directory_bounds() {
    let sandbox = TempSandbox::new("bounds");
    assert_eq!(read_existing_non_symlink(sandbox.path()).unwrap(), None);

    let empty = sandbox.path().join("empty.conf");
    fs::write(&empty, []).unwrap();
    assert_eq!(read_existing_non_symlink_bytes(&empty).unwrap(), Some(vec![]));
    assert_eq!(read_existing_non_symlink(&empty).unwrap().as_deref(), Some(""));

    let exact = sandbox.path().join("exact.conf");
    fs::write(&exact, vec![b'x'; MAX_THEME_FILE_BYTES]).unwrap();
    assert_eq!(
        read_existing_non_symlink_bytes(&exact).unwrap().map(|b| b.len()),
        Some(MAX_THEME_FILE_BYTES)
    );

    let oversized = sandbox.path().join("huge.conf");
    fs::write(&oversized, vec![b'a'; MAX_THEME_FILE_BYTES + 1]).unwrap();
    match read_existing_non_symlink(&oversized) {
        Err(DesignWriteError::Io { source, .. }) => {
            assert_eq!(source.kind(), io::ErrorKind::InvalidData);
        }
        other => panic!("expected InvalidData for oversized file, got {other:?}"),
    }

    let non_utf8 = sandbox.path().join("raw.bin");
    fs::write(&non_utf8, [0xFF, 0xFE, 0x00]).unwrap();
    assert_eq!(
        read_existing_non_symlink_bytes(&non_utf8).unwrap(),
        Some(vec![0xFF, 0xFE, 0x00])
    );
    match read_existing_non_symlink(&non_utf8) {
        Err(DesignWriteError::Io { source, .. }) => {
            assert_eq!(source.kind(), io::ErrorKind::InvalidData);
        }
        other => panic!("expected InvalidData for invalid UTF-8, got {other:?}"),
    }

    // FIFO must never block thanks to `O_NONBLOCK` and must return `Ok(None)`.
    let fifo = sandbox.path().join("pipe.conf");
    let mkfifo_ok = Command::new("mkfifo")
        .arg(&fifo)
        .status()
        .is_ok_and(|s| s.success());
    if mkfifo_ok {
        assert_eq!(read_existing_non_symlink_bytes(&fifo).unwrap(), None);
        assert_eq!(read_existing_non_symlink(&fifo).unwrap(), None);
    }
}

#[test]
fn escape_quoted_string_strips_17_bidi_62_controls_and_keeps_18_unicode_ws() {
    assert_eq!(
        escape_quoted_string("a\"b\\c\n\r\t\x00\x07\x7f"),
        r#"a\"b\\c\n\r\t"#
    );
    for ch in ALL_17_BIDI_CHARS {
        assert_eq!(escape_quoted_string(&format!("A{ch}B")), "AB", "{ch:?}");
    }
    for ch in all_65_controls() {
        let out = escape_quoted_string(&format!("A{ch}B"));
        match ch {
            '\n' => assert_eq!(out, r"A\nB"),
            '\r' => assert_eq!(out, r"A\rB"),
            '\t' => assert_eq!(out, r"A\tB"),
            _ => assert_eq!(out, "AB", "control {ch:?}"),
        }
    }
    for ws in NON_CONTROL_UNICODE_WS_18 {
        assert_eq!(
            escape_quoted_string(&format!("A{ws}B")),
            format!("A{ws}B"),
            "ws {ws:?}"
        );
    }
    assert_eq!(escape_quoted_string("主题🎧"), "主题🎧");
}

#[test]
fn sanitize_ini_unquoted_and_comment_token_cover_bidi_controls_and_ws() {
    assert_eq!(sanitize_ini_unquoted("k=v,x\n\x00\u{2066}z"), "kvxz");
    assert_eq!(sanitize_comment_token("ok\r\n\u{202E}\x07!"), "ok!");

    for ch in ALL_17_BIDI_CHARS {
        assert_eq!(sanitize_ini_unquoted(&format!("k{ch}v")), "kv", "{ch:?}");
        assert_eq!(sanitize_comment_token(&format!("k{ch}v")), "kv", "{ch:?}");
    }
    for ch in all_65_controls() {
        assert_eq!(sanitize_ini_unquoted(&format!("k{ch}v")), "kv", "{ch:?}");
        assert_eq!(sanitize_comment_token(&format!("k{ch}v")), "kv", "{ch:?}");
    }
    for ws in NON_CONTROL_UNICODE_WS_18 {
        assert_eq!(
            sanitize_ini_unquoted(&format!("k{ws}v")),
            format!("k{ws}v"),
            "ini ws {ws:?}"
        );
        let expected = if matches!(ws, '\u{2028}' | '\u{2029}') {
            "kv".to_string()
        } else {
            format!("k{ws}v")
        };
        assert_eq!(sanitize_comment_token(&format!("k{ws}v")), expected, "comment ws {ws:?}");
    }
}

#[test]
fn escape_lua_string_covers_17_bidi_65_controls_digit_adjacency_and_18_ws() {
    assert_eq!(
        escape_lua_string("a\"b\\c\n\r\t\x000\x07\x7f"),
        r#"a\"b\\c\n\r\t\0000\007\127"#
    );
    for ch in ALL_17_BIDI_CHARS {
        assert_eq!(escape_lua_string(&format!("x{ch}y")), "xy", "{ch:?}");
    }
    for ch in all_65_controls() {
        let out = escape_lua_string(&format!("x{ch}y"));
        match ch {
            '\n' => assert_eq!(out, r"x\ny"),
            '\r' => assert_eq!(out, r"x\ry"),
            '\t' => assert_eq!(out, r"x\ty"),
            c if (c as u32) < 0x20 || c as u32 == 0x7f => {
                assert_eq!(out, format!("x\\{:03}y", c as u32), "c0/del {c:?}");
            }
            _ => assert_eq!(out, "xy", "c1 {ch:?}"),
        }
    }
    for ws in NON_CONTROL_UNICODE_WS_18 {
        assert_eq!(
            escape_lua_string(&format!("x{ws}y")),
            format!("x{ws}y"),
            "lua ws {ws:?}"
        );
    }
}

#[test]
fn resolve_config_home_and_error_display_enforce_boundaries() {
    assert_eq!(
        resolve_config_home_from(
            Some(OsString::from("relative/cfg")),
            Some(OsString::from("/home/alice")),
        ),
        Some(PathBuf::from("/home/alice/.config"))
    );
    assert_eq!(
        resolve_config_home_from(
            Some(OsString::from("")),
            Some(OsString::from("/home/alice")),
        ),
        Some(PathBuf::from("/home/alice/.config"))
    );
    assert_eq!(
        resolve_config_home_from(Some(OsString::from("relative/cfg")), Some(OsString::from(""))),
        None
    );
    assert_eq!(
        resolve_config_home_from(
            Some(OsString::from("relative/cfg")),
            Some(OsString::from("relative/home")),
        ),
        None
    );
    assert_eq!(resolve_config_home_from(None, None), None);
    assert_eq!(
        resolve_config_home_from(Some(OsString::from("/custom/xdg")), None),
        Some(PathBuf::from("/custom/xdg"))
    );
    assert_eq!(
        resolve_config_home_from(None, Some(OsString::from("/"))),
        Some(PathBuf::from("/.config"))
    );

    let io_err = DesignWriteError::Io {
        path: PathBuf::from("/a/b"),
        source: io::Error::new(io::ErrorKind::PermissionDenied, "denied"),
    };
    assert!(io_err.to_string().contains("/a/b"));
    let sym_err = DesignWriteError::SymlinkRejected(PathBuf::from("/a/link"));
    assert!(sym_err.to_string().contains("/a/link"));
    let scale_err = DesignWriteError::InvalidScale(f64::NAN);
    assert!(scale_err.to_string().contains("0.5..=4.0"));
}

#[test]
fn bounded_command_handles_missing_exits_timeout_and_duration_bounds() {
    let mut missing = Command::new("niridesk-definitely-nonexistent-helper-xyz");
    assert_eq!(
        run_command_status_bounded(&mut missing, Duration::from_millis(200)),
        BoundedCommandOutcome::NotFound
    );

    let mut ok = Command::new("true");
    match run_command_status_bounded(&mut ok, Duration::from_secs(2)) {
        BoundedCommandOutcome::Exited(status) => assert!(status.success()),
        other => panic!("expected Exited(success), got {other:?}"),
    }

    let mut ok_max = Command::new("true");
    match run_command_status_bounded(&mut ok_max, Duration::MAX) {
        BoundedCommandOutcome::Exited(status) => assert!(status.success()),
        other => panic!("expected Exited(success) for Duration::MAX, got {other:?}"),
    }

    let mut fail = Command::new("false");
    match run_command_status_bounded(&mut fail, Duration::from_secs(2)) {
        BoundedCommandOutcome::Exited(status) => assert!(!status.success()),
        other => panic!("expected Exited(failure), got {other:?}"),
    }

    let start = Instant::now();
    let mut slow = Command::new("sleep");
    slow.arg("5");
    assert_eq!(
        run_command_status_bounded(&mut slow, Duration::from_millis(50)),
        BoundedCommandOutcome::TimedOut
    );
    assert!(start.elapsed() < Duration::from_millis(500));

    let mut zero_timeout = Command::new("sleep");
    zero_timeout.arg("5");
    assert_eq!(
        run_command_status_bounded(&mut zero_timeout, Duration::ZERO),
        BoundedCommandOutcome::TimedOut
    );
}

#[test]
fn spawn_single_flight_bounded_rejects_bad_program_coalesces_and_releases() {
    static TEST_IN_FLIGHT: AtomicBool = AtomicBool::new(false);

    assert!(!spawn_single_flight_bounded(
        &TEST_IN_FLIGHT,
        "niridesk-sf-bad",
        "-not-allowed".to_string(),
        &[],
        Duration::from_millis(50),
    ));
    assert!(!TEST_IN_FLIGHT.load(Ordering::Acquire));

    let first = spawn_single_flight_bounded(
        &TEST_IN_FLIGHT,
        "niridesk-sf-test",
        "sleep".to_string(),
        &["5"],
        Duration::from_millis(120),
    );
    assert!(first, "initial invocation must spawn");

    let second = spawn_single_flight_bounded(
        &TEST_IN_FLIGHT,
        "niridesk-sf-test",
        "sleep".to_string(),
        &["5"],
        Duration::from_millis(120),
    );
    assert!(!second, "concurrent invocation must coalesce while in flight");

    let wait_start = Instant::now();
    while TEST_IN_FLIGHT.load(Ordering::Acquire)
        && wait_start.elapsed() < Duration::from_millis(1500)
    {
        std::thread::sleep(Duration::from_millis(15));
    }
    assert!(!TEST_IN_FLIGHT.load(Ordering::Acquire));

    let third = spawn_single_flight_bounded(
        &TEST_IN_FLIGHT,
        "niridesk-sf-test",
        "true".to_string(),
        &[],
        Duration::from_millis(500),
    );
    assert!(third, "flag must accept a new invocation after completion");
    let wait_start = Instant::now();
    while TEST_IN_FLIGHT.load(Ordering::Acquire)
        && wait_start.elapsed() < Duration::from_millis(1000)
    {
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(!TEST_IN_FLIGHT.load(Ordering::Acquire));
}

#[test]
fn resolve_strict_executable_and_sanitized_env_enforce_boundaries() {
    let sandbox = TempSandbox::new("cmd");
    let bin_early = sandbox.path().join("early");
    let bin_late = sandbox.path().join("late");
    fs::create_dir_all(&bin_early).unwrap();
    fs::create_dir_all(&bin_late).unwrap();

    // Non-exec file and executable directory in `early` must be skipped in favor of `late`.
    let dir_shadow = bin_early.join("helper-ok");
    fs::create_dir_all(&dir_shadow).unwrap();
    fs::set_permissions(&dir_shadow, fs::Permissions::from_mode(0o755)).unwrap();

    let exec_file = bin_late.join("helper-ok");
    fs::write(&exec_file, b"#!/bin/sh\nexit 0\n").unwrap();
    fs::set_permissions(&exec_file, fs::Permissions::from_mode(0o755)).unwrap();

    let nonexec_file = bin_late.join("helper-noexec");
    fs::write(&nonexec_file, b"nope").unwrap();
    fs::set_permissions(&nonexec_file, fs::Permissions::from_mode(0o644)).unwrap();

    let path_env = OsString::from(format!(
        ":relative/bin:{}/../late:{}:{}",
        bin_early.display(),
        bin_early.display(),
        bin_late.display()
    ));
    assert_eq!(
        commands::resolve_strict_executable("helper-ok", Some(&path_env)),
        Some(exec_file.clone())
    );
    assert_eq!(commands::resolve_strict_executable("helper-ok", None), None);
    assert_eq!(
        commands::resolve_strict_executable(exec_file.to_str().unwrap(), None),
        Some(exec_file.clone())
    );
    assert_eq!(
        commands::resolve_strict_executable(dir_shadow.to_str().unwrap(), None),
        None
    );

    let curdir_exec = format!("{}/./helper-ok", bin_late.display());
    assert_eq!(commands::resolve_strict_executable(&curdir_exec, None), None);
    let curdir_path = OsString::from(format!("{}/.", bin_late.display()));
    assert_eq!(commands::resolve_strict_executable("helper-ok", Some(&curdir_path)), None);

    for bad in [
        "",
        ".",
        "..",
        "-flag",
        "./helper-ok",
        "late/helper-ok",
        "helper-noexec",
        nonexec_file.to_str().unwrap(),
    ] {
        assert_eq!(
            commands::resolve_strict_executable(bad, Some(&path_env)),
            None,
            "expected strict rejection for {bad:?}"
        );
    }

    // All 33 ASCII C0 + DEL control bytes must be rejected in program names and PATH entries.
    for ctrl in (0x00_u8..=0x1F).chain(std::iter::once(0x7F)) {
        let ch = ctrl as char;
        let bad_prog = format!("helper-ok{ch}x");
        assert_eq!(
            commands::resolve_strict_executable(&bad_prog, Some(&path_env)),
            None,
            "expected control rejection for byte {ctrl:#04x}"
        );
        let bad_path = OsString::from(format!("{}{ch}x", bin_late.display()));
        assert_eq!(
            commands::resolve_strict_executable("helper-ok", Some(&bad_path)),
            None,
            "expected PATH control rejection for byte {ctrl:#04x}"
        );
    }

    let mut cmd = Command::new("helper-ok");
    cmd.env("UNTRUSTED_KEY", "bad");
    commands::apply_sanitized_env(&mut cmd);
    let envs: HashMap<&OsStr, Option<&OsStr>> = cmd.get_envs().collect();
    assert!(!envs.contains_key(OsStr::new("UNTRUSTED_KEY")));
    assert_eq!(
        envs.get(OsStr::new("PATH")),
        Some(&Some(OsStr::new(
            "/usr/local/sbin:/usr/local/bin:/usr/bin:/usr/sbin:/bin"
        )))
    );
    assert_eq!(envs.get(OsStr::new("LC_ALL")), Some(&Some(OsStr::new("C"))));
    assert_eq!(
        envs.get(OsStr::new("NO_COLOR")),
        Some(&Some(OsStr::new("1")))
    );
}
