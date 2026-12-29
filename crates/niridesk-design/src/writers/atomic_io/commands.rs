//! Bounded, kill-on-timeout external helper command execution for `writers::atomic_io`.
//!
//! Only the status runner remains. Callers supply a preconfigured command.
//! Input-method reloads use the verified D-Bus owner and never spawn a CLI.
use std::io;
use std::process::{Command, ExitStatus, Stdio};
use std::time::{Duration, Instant};

const MAX_BOUNDED_COMMAND_TIMEOUT: Duration = Duration::from_secs(3600);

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

    let Some(deadline) = Instant::now().checked_add(timeout.min(MAX_BOUNDED_COMMAND_TIMEOUT))
    else {
        let _ = child.kill();
        let _ = child.wait();
        return BoundedCommandOutcome::TimedOut;
    };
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
