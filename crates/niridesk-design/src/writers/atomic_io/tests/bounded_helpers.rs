//! Regression tests for bounded helper lifetimes and clean executable resolution.
//! All executable fixtures use the isolated sandbox from the parent test module.
//! The tests inspect command environments without changing the caller's process.

use std::collections::HashMap;
use std::ffi::OsStr;
use std::sync::atomic::AtomicBool;
use std::time::{Duration, Instant};

use super::*;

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
    assert!(
        !second,
        "concurrent invocation must coalesce while in flight"
    );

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
    assert_eq!(
        commands::resolve_strict_executable(&curdir_exec, None),
        None
    );
    let curdir_path = OsString::from(format!("{}/.", bin_late.display()));
    assert_eq!(
        commands::resolve_strict_executable("helper-ok", Some(&curdir_path)),
        None
    );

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
