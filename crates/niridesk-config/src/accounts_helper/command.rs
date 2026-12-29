//! Single sealed account utility invocation. No arbitrary path or argv from
//! callers. Wait on a kernel process descriptor with a fixed deadline,
//! not a GTK timer. A guard kills and reaps on timeout or wait failure.

use super::{Refusal, fixed_arguments};
use niridesk_config::accounts::{
    AUTH_TIMEOUT, CHSH, GPASSWD, LoginShellRequest, MembershipRequest,
};
use rustix::event::{PollFd, PollFlags, Timespec, poll};
use rustix::process::{Pid, PidfdFlags, getpid, pidfd_open};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

const LIMIT: Duration = Duration::from_secs(8);

pub(super) fn timely(issued: i64, now: i64) -> bool {
    // Leave two seconds for readback and whole-second rounding. This
    // deadline complements Polkit. It is never an authentication token.
    let latest = AUTH_TIMEOUT.saturating_sub(LIMIT + Duration::from_secs(2));
    issued >= 0
        && now
            .checked_sub(issued)
            .is_some_and(|age| age >= 0 && (age as u64) < latest.as_secs())
}

struct KillOnDrop(Child);

impl Drop for KillOnDrop {
    fn drop(&mut self) {
        // Child retains the process identity until wait. A finished,
        // already-reaped child is a no-op for both methods.
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

impl KillOnDrop {
    fn wait(mut self, limit: Duration) -> Result<(), Refusal> {
        let started = Instant::now();
        let handle = pidfd_open(Pid::from_child(&self.0), PidfdFlags::empty())
            .map_err(|_| Refusal::Unverified)?;
        let mut ready = [PollFd::new(&handle, PollFlags::IN)];
        loop {
            let left = limit
                .checked_sub(started.elapsed())
                .ok_or(Refusal::TimedOut)?;
            let timeout = Timespec::try_from(left).map_err(|_| Refusal::Unverified)?;
            match poll(&mut ready, Some(&timeout)) {
                Ok(0) => return Err(Refusal::TimedOut),
                Err(rustix::io::Errno::INTR) => continue,
                Ok(_) if ready[0].revents().contains(PollFlags::IN) => break,
                _ => return Err(Refusal::Unverified),
            }
        }
        let status = self.0.wait().map_err(|_| Refusal::Unverified)?;
        if status.success() {
            Ok(())
        } else {
            Err(Refusal::Write)
        }
    }
}

fn sealed(mut command: Command) -> Command {
    command
        .env_clear()
        .env("PATH", "/usr/bin")
        .env("LC_ALL", "C")
        .current_dir("/")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    command
}

fn build(request: &MembershipRequest) -> Command {
    let mut command = sealed(Command::new(GPASSWD));
    command.args(fixed_arguments(request));
    command
}

fn build_login(request: &LoginShellRequest) -> Command {
    let mut command = sealed(Command::new(CHSH));
    command.args(["-s", request.target(), "--", request.username()]);
    command
}

fn execute(mut command: Command) -> Result<(), Refusal> {
    // Refuse unsupported kernels or sandbox policies before any write.
    // The utility owns its own database locks, auditing and distribution
    // hooks. Studio never supplies hook names, input or inherited secrets.
    let _probe = pidfd_open(getpid(), PidfdFlags::empty()).map_err(|_| Refusal::Unavailable)?;
    let child = command.spawn().map_err(|_| Refusal::Unavailable)?;
    KillOnDrop(child).wait(LIMIT)
}

pub(super) fn run(request: &MembershipRequest) -> Result<(), Refusal> {
    execute(build(request))
}

pub(super) fn run_login(request: &LoginShellRequest) -> Result<(), Refusal> {
    execute(build_login(request))
}

#[cfg(test)]
mod tests {
    use super::super::tests::sample;
    use super::*;

    #[test]
    fn command_has_only_fixed_arguments_and_environment() {
        let request = sample().prepare("alex", "docker", true).unwrap();
        let command = build(&request);
        assert_eq!(command.get_program(), GPASSWD);
        assert_eq!(
            command.get_args().collect::<Vec<_>>(),
            ["-a", "alex", "--", "docker"]
        );
        assert_eq!(command.get_current_dir(), Some(std::path::Path::new("/")));
        assert_eq!(command.get_envs().count(), 2);
        assert!(timely(22, 22));
        assert!(timely(22, 56));
        assert!(!timely(22, 57));
        assert!(!timely(22, 0));
        assert!(!timely(i64::MIN, 1));
        assert!(!timely(0, i64::MAX));
    }

    /// Re-enter this test binary only. No management tool, host
    /// credential file or privilege is used to exercise the deadline.
    #[test]
    fn test_child_fixture() {
        if std::env::var_os("ND_ACCOUNT_TEST_CHILD").is_some() {
            std::thread::sleep(Duration::from_secs(3));
        }
    }

    #[test]
    fn bounded_wait_reaps_children_on_both_exit_and_timeout() {
        for stalled in [false, true] {
            let mut command = Command::new(std::env::current_exe().unwrap());
            command
                .env_clear()
                .args(["--exact", "command::tests::test_child_fixture"])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null());
            if stalled {
                command.env("ND_ACCOUNT_TEST_CHILD", "1");
            }
            let child = command.spawn().unwrap();
            let child = KillOnDrop(child);
            let handle = pidfd_open(Pid::from_child(&child.0), PidfdFlags::empty()).unwrap();
            let limit = if stalled {
                Duration::from_millis(100)
            } else {
                Duration::from_secs(5)
            };
            let result = child.wait(limit);
            assert_eq!(
                result,
                if stalled {
                    Err(Refusal::TimedOut)
                } else {
                    Ok(())
                }
            );
            let mut ready = [PollFd::new(&handle, PollFlags::IN)];
            assert_eq!(poll(&mut ready, Some(&Timespec::default())).unwrap(), 1);
            assert!(ready[0].revents().contains(PollFlags::HUP));
        }
    }
}
