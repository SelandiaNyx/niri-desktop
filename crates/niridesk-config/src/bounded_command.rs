//! Bound each fixed system tool's pipes and lifetime, including a child
//! stalled after closing its output or a descendant retaining a pipe.
//! All diagnostics are private. No command text is accepted over IPC.

use rustix::{
    event::{PollFd, PollFlags, Timespec, poll},
    fs::{OFlags, fcntl_getfl, fcntl_setfl},
    process::{Pid, PidfdFlags, getpid, pidfd_open},
};
use std::{
    io::{self, ErrorKind},
    os::fd::AsFd,
    process::{Child, Command, ExitStatus, Stdio},
    time::{Duration, Instant},
};
use zeroize::Zeroizing;

struct KillOnDrop(Option<Child>);
impl Drop for KillOnDrop {
    fn drop(&mut self) {
        let Some(mut child) = self.0.take() else {
            return;
        };
        // A timeout in the long-lived desktop must neither block that
        // worker forever nor leave an unreaped child behind. Successful
        // replies have already reaped the process in the poll loop.
        if child.try_wait().ok().flatten().is_none() {
            let _ = child.kill();
            if child.try_wait().ok().flatten().is_none() {
                let _ = std::thread::Builder::new()
                    .name("nd-reap".into())
                    .spawn(move || {
                        let _ = child.wait();
                    });
            }
        }
    }
}

pub(super) struct Output {
    pub status: ExitStatus,
    pub text: Zeroizing<String>,
    pub diagnostics: bool,
}

fn nonblock(fd: &impl AsFd) -> io::Result<()> {
    fcntl_setfl(fd, fcntl_getfl(fd)? | OFlags::NONBLOCK)?;
    Ok(())
}

fn drain(fd: &impl AsFd, data: &mut Vec<u8>, limit: usize) -> io::Result<bool> {
    let mut buf = [0; 8192];
    loop {
        match rustix::io::read(fd, &mut buf[..]) {
            Ok(0) => return Ok(true),
            Ok(n) => {
                if n > limit.saturating_sub(data.len()) {
                    return Err(ErrorKind::FileTooLarge.into());
                }
                data.extend_from_slice(&buf[..n]);
            }
            Err(rustix::io::Errno::AGAIN | rustix::io::Errno::INTR) => return Ok(false),
            Err(e) => return Err(e.into()),
        }
    }
}

/// Callers build only fixed commands. Probe pidfd support before
/// launching even a read. Never use a shell or inherit broker pipes.
pub(super) fn run(mut cmd: Command, limit: usize, budget: Duration) -> io::Result<Output> {
    let start = Instant::now();
    let _supported = pidfd_open(getpid(), PidfdFlags::empty())?;
    let mut guard = KillOnDrop(Some(
        cmd.stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?,
    ));
    let child = guard.0.as_mut().ok_or(ErrorKind::BrokenPipe)?;
    let pid = pidfd_open(Pid::from_child(child), PidfdFlags::empty())?;
    let stdout = child.stdout.take().ok_or(ErrorKind::BrokenPipe)?;
    let stderr = child.stderr.take().ok_or(ErrorKind::BrokenPipe)?;
    nonblock(&stdout)?;
    nonblock(&stderr)?;
    let mut out = Zeroizing::new(Vec::new());
    let mut err = Zeroizing::new(Vec::new());
    let (mut out_done, mut err_done, mut exited) = (false, false, false);
    while !(out_done && err_done && exited) {
        let left = budget
            .checked_sub(start.elapsed())
            .ok_or(ErrorKind::TimedOut)?;
        let timeout = Timespec::try_from(left).map_err(|_| ErrorKind::TimedOut)?;
        let mut wait = Vec::with_capacity(3);
        if !out_done {
            wait.push(PollFd::new(&stdout, PollFlags::IN));
        }
        if !err_done {
            wait.push(PollFd::new(&stderr, PollFlags::IN));
        }
        if !exited {
            wait.push(PollFd::new(&pid, PollFlags::IN));
        }
        match poll(&mut wait, Some(&timeout)) {
            Ok(0) => return Err(ErrorKind::TimedOut.into()),
            Ok(_) => {}
            Err(rustix::io::Errno::INTR) => continue,
            Err(err) => return Err(err.into()),
        }
        if !out_done {
            out_done = drain(&stdout, &mut out, limit)?;
        }
        if !err_done {
            err_done = drain(&stderr, &mut err, 4096)?;
        }
        if !exited {
            exited = child.try_wait()?.is_some();
        }
    }
    let status = child.try_wait()?.ok_or(ErrorKind::WouldBlock)?;
    let text = std::str::from_utf8(&out).map_err(|_| ErrorKind::InvalidData)?;
    Ok(Output {
        status,
        text: Zeroizing::new(text.to_owned()),
        diagnostics: !err.is_empty(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    fn fixture(script: &str) -> Command {
        let mut cmd = Command::new("/usr/bin/sh");
        cmd.env_clear().current_dir("/").args(["-c", script]);
        cmd
    }
    #[test]
    fn stream_limits_stdin_isolation_and_timeout_use_builtin_fixtures_only() {
        let budget = Duration::from_secs(2);
        let result = run(
            fixture("read ignored || printf 'ok'; printf 'ignored' >&2; exit 3"),
            2,
            budget,
        )
        .unwrap();
        assert_eq!(result.status.code(), Some(3));
        assert_eq!(result.text.as_str(), "ok");
        assert!(result.diagnostics);
        for script in ["printf 'abc'", "printf '%05000d' 1 >&2"] {
            assert_eq!(
                run(fixture(script), 2, budget).err().unwrap().kind(),
                ErrorKind::FileTooLarge
            );
        }
        assert_eq!(
            run(
                fixture("exec 1>&- 2>&-; while :; do :; done"),
                64,
                Duration::from_millis(50)
            )
            .err()
            .unwrap()
            .kind(),
            ErrorKind::TimedOut
        );
    }
}
