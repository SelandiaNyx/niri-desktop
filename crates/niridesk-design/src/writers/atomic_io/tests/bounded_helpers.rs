//! Bounded helper exit, timeout and cleanup. Input-method D-Bus checks
//! are tested separately in the Fcitx5 manager.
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
