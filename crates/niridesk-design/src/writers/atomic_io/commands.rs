//! Bounded, kill-on-timeout external helper command execution for `writers::atomic_io`.

use std::io;
use std::process::{Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

/// Outcome of running a short-lived optional desktop helper via [`run_command_status_bounded`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum BoundedCommandOutcome {
    Exited(ExitStatus),
    NotFound,
    TimedOut,
    IoError,
}

/// Spawn `cmd` with null stdio and wait up to `timeout` using adaptive polling; kills and reaps
/// the child on expiry so hung external daemons (e.g. `dconf-service`) can never stall theme sync.
pub(crate) fn run_command_status_bounded(
    cmd: &mut Command,
    timeout: Duration,
) -> BoundedCommandOutcome {
    let mut child = match cmd
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    {
        Ok(c) => c,
        Err(err) if err.kind() == io::ErrorKind::NotFound => {
            return BoundedCommandOutcome::NotFound;
        }
        Err(_) => return BoundedCommandOutcome::IoError,
    };

    let deadline = Instant::now() + timeout;
    let mut step_ms = 2_u64;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return BoundedCommandOutcome::Exited(status),
            Ok(None) => {
                let now = Instant::now();
                if now >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    return BoundedCommandOutcome::TimedOut;
                }
                let rem = deadline.saturating_duration_since(now);
                std::thread::sleep(Duration::from_millis(step_ms).min(rem));
                step_ms = match step_ms {
                    2 => 5,
                    _ => 10,
                };
            }
            Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                return BoundedCommandOutcome::IoError;
            }
        }
    }
}

struct FlagResetGuard(&'static AtomicBool);

impl Drop for FlagResetGuard {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

/// Spawn a short-lived helper command at most once concurrently (`in_flight` guard) with a hard
/// wall-clock timeout and kill/reap on expiry. Returns `false` if already running (coalesced) or
/// if spawning the worker thread fails.
pub(crate) fn spawn_single_flight_bounded(
    in_flight: &'static AtomicBool,
    thread_name: &'static str,
    program: String,
    args: &'static [&'static str],
    timeout: Duration,
) -> bool {
    if in_flight
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        return false;
    }
    let spawned = std::thread::Builder::new()
        .name(thread_name.to_string())
        .spawn(move || {
            let _guard = FlagResetGuard(in_flight);
            let mut cmd = Command::new(&program);
            cmd.args(args);
            let _ = run_command_status_bounded(&mut cmd, timeout);
        });
    if spawned.is_err() {
        in_flight.store(false, Ordering::Release);
        return false;
    }
    true
}
