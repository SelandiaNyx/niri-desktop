//! Unit tests for `writers::atomic_io`.

use std::ffi::OsString;
use std::fs;
use std::io;
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use super::text_blocks::strip_managed_block;
use super::*;

#[test]
fn strip_managed_block_preserves_user_lines_when_end_marker_is_missing() {
    let corrupted = format!("{MANAGED_BEGIN}\nosd-font=\"Old\"\nhwdec=vaapi\nvo=gpu-next\n");
    let stripped = strip_managed_block(&corrupted);
    assert!(stripped.contains("hwdec=vaapi"));
    assert!(stripped.contains("vo=gpu-next"));
    assert!(!stripped.contains(MANAGED_BEGIN));
}

#[test]
fn atomic_write_text_and_symlink_rejection_protect_files_and_parents() {
    let sandbox = std::env::temp_dir().join(format!(
        "niridesk-atomic-io-test-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let nested = sandbox.join("a/b/theme.conf");
    atomic_write_text(&nested, "hello = true\n").expect("atomic write succeeds");
    assert_eq!(
        read_existing_non_symlink(&nested).unwrap().as_deref(),
        Some("hello = true\n")
    );

    let missing = sandbox.join("missing.conf");
    assert_eq!(read_existing_non_symlink(&missing).unwrap(), None);

    let file_link = sandbox.join("file-link.conf");
    std::os::unix::fs::symlink(&nested, &file_link).unwrap();
    assert!(matches!(
        read_existing_non_symlink(&file_link),
        Err(DesignWriteError::SymlinkRejected(_))
    ));
    assert!(matches!(
        atomic_write_text(&file_link, "x"),
        Err(DesignWriteError::SymlinkRejected(_))
    ));

    let dir_link = sandbox.join("dir-link");
    std::os::unix::fs::symlink(sandbox.join("a"), &dir_link).unwrap();
    assert!(matches!(
        atomic_write_text(&dir_link.join("child.conf"), "x"),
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

    let _ = fs::remove_dir_all(&sandbox);
}

#[test]
fn escaping_and_managed_block_upsert_preserve_user_content() {
    assert_eq!(
        escape_lua_string("a\"b\\c\n\r\t\x07\x7f"),
        r#"a\"b\\c\n\r\t\007\127"#
    );
    assert_eq!(sanitize_comment_token("id\n\r\x00ok"), "idok");

    let block_v1 = format!("{MANAGED_BEGIN}\nkey=1\n{MANAGED_END}\n");
    let block_v2 = format!("{MANAGED_BEGIN}\nkey=2\n{MANAGED_END}\n");
    let merged = upsert_managed_block(Some("user_opt=yes\n"), &block_v1);
    let updated = upsert_managed_block(Some(&merged), &block_v2);
    assert!(updated.contains("key=2"));
    assert!(!updated.contains("key=1"));
    assert!(updated.contains("user_opt=yes"));
}

#[test]
fn bounded_command_returns_not_found_for_missing_binary() {
    let mut cmd = Command::new("niridesk-definitely-nonexistent-helper-xyz");
    assert_eq!(
        run_command_status_bounded(&mut cmd, Duration::from_millis(200)),
        BoundedCommandOutcome::NotFound
    );
}

#[test]
fn bounded_command_returns_exited_for_fast_true() {
    let mut cmd = Command::new("true");
    match run_command_status_bounded(&mut cmd, Duration::from_secs(2)) {
        BoundedCommandOutcome::Exited(status) => assert!(status.success()),
        other => panic!("expected Exited(success), got {other:?}"),
    }
}

#[test]
fn bounded_command_kills_and_times_out_slow_child() {
    let start = Instant::now();
    let mut cmd = Command::new("sleep");
    cmd.arg("5");
    assert_eq!(
        run_command_status_bounded(&mut cmd, Duration::from_millis(50)),
        BoundedCommandOutcome::TimedOut
    );
    assert!(
        start.elapsed() < Duration::from_millis(500),
        "timed-out child must be killed and reaped promptly"
    );
}

#[test]
fn read_existing_non_symlink_rejects_oversized_and_ignores_directories() {
    let sandbox = std::env::temp_dir().join(format!(
        "niridesk-atomic-io-bounds-test-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    fs::create_dir_all(&sandbox).unwrap();
    assert_eq!(read_existing_non_symlink(&sandbox).unwrap(), None);

    let oversized = sandbox.join("huge.conf");
    fs::write(&oversized, vec![b'a'; MAX_THEME_FILE_BYTES + 1]).unwrap();
    match read_existing_non_symlink(&oversized) {
        Err(DesignWriteError::Io { source, .. }) => {
            assert_eq!(source.kind(), io::ErrorKind::InvalidData);
        }
        other => panic!("expected InvalidData for oversized file, got {other:?}"),
    }

    let _ = fs::remove_dir_all(&sandbox);
}

#[test]
fn spawn_single_flight_bounded_coalesces_concurrent_calls_and_releases_after_timeout() {
    static TEST_IN_FLIGHT: AtomicBool = AtomicBool::new(false);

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
    assert!(
        !TEST_IN_FLIGHT.load(Ordering::Acquire),
        "in-flight flag must reset after timed-out child is reaped"
    );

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
fn escape_and_sanitizers_strip_control_nul_and_bidi_chars() {
    assert_eq!(escape_quoted_string("a\"b\n\x00\x07\u{202E}\x7fc"), "a\\\"b\\nc");
    assert_eq!(sanitize_ini_unquoted("k=v,x\n\x00\u{2066}z"), "kvxz");
    assert_eq!(sanitize_comment_token("ok\r\n\u{202E}\x07!"), "ok!");
}

#[test]
fn resolve_config_home_enforces_absolute_xdg_and_home_paths() {
    assert_eq!(
        resolve_config_home_from(
            Some(OsString::from("relative/cfg")),
            Some(OsString::from("/home/alice")),
        ),
        Some(PathBuf::from("/home/alice/.config"))
    );
    assert_eq!(
        resolve_config_home_from(
            Some(OsString::from("relative/cfg")),
            Some(OsString::from("relative/home")),
        ),
        None
    );
    assert_eq!(
        resolve_config_home_from(
            Some(OsString::from("/custom/xdg")),
            Some(OsString::from("/home/alice")),
        ),
        Some(PathBuf::from("/custom/xdg"))
    );
}
