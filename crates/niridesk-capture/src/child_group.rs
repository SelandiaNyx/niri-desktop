//! Launch and bound a short-lived helper or one encoder group. Only the
//! unreaped group leader grants authority to signal descendants. Detached
//! clipboard ownership is allowed only after the leader consumed its input.

pub(crate) mod transfer;

use std::fs::File;
use std::io;
use std::os::unix::process::CommandExt;
use std::process::{Child, ChildStderr, ChildStdin, Command, ExitStatus};
use std::thread;
use std::time::{Duration, Instant};

use crate::error::CaptureError;
use rustix::fs::{MemfdFlags, SealFlags, fcntl_add_seals, memfd_create};
use rustix::io::Errno;
use rustix::process::{
    Pid, Resource, Rlimit, Signal, WaitId, WaitIdOptions, getpid, getppid, getrlimit,
    kill_process_group, set_parent_process_death_signal, setrlimit, waitid,
};

pub(crate) fn anonymous_file(name: &str) -> io::Result<File> {
    Ok(memfd_create(name, MemfdFlags::CLOEXEC | MemfdFlags::ALLOW_SEALING)?.into())
}

pub(crate) fn limit_child(command: &mut Command, maximum: u64) {
    // Apply the smaller of the inherited and probe limits to each writable
    // file, including stderr. Never alter the caller's resource limits.
    let max = getrlimit(Resource::Fsize)
        .current
        .unwrap_or(maximum)
        .min(maximum);
    let limit = Rlimit {
        current: Some(max),
        maximum: Some(max),
    };
    // SAFETY: the closure copies a precomputed value and only issues the
    // Linux rlimit syscall. No allocation, locks or diagnostics after fork.
    unsafe {
        command.pre_exec(move || setrlimit(Resource::Fsize, limit).map_err(io::Error::from));
    }
}

pub(crate) fn seal(file: &File) -> io::Result<()> {
    fcntl_add_seals(
        file,
        SealFlags::SHRINK | SealFlags::GROW | SealFlags::WRITE | SealFlags::SEAL,
    )
    .map_err(io::Error::from)
}

/// Retain the unreaped process group leader until all its helpers have been
/// signalled. A reaped numeric PID could already belong to another process.
pub(crate) struct ChildGroup {
    child: Child,
    active: bool,
}

impl ChildGroup {
    pub(crate) fn spawn(command: &mut Command) -> io::Result<Self> {
        let parent = getpid();
        // SAFETY: the child only invokes prctl/getppid and constructs an
        // OS error from a constant. No allocation, locks or Rust runtime.
        // If the parent died before prctl took effect, abort before exec.
        unsafe {
            command.pre_exec(move || {
                set_parent_process_death_signal(Some(Signal::KILL)).map_err(io::Error::from)?;
                if getppid() != Some(parent) {
                    return Err(io::Error::from_raw_os_error(libc::ECANCELED));
                }
                Ok(())
            });
        }
        Ok(Self {
            child: command.process_group(0).spawn()?,
            active: true,
        })
    }

    pub(crate) fn stdin(&mut self) -> io::Result<ChildStdin> {
        self.child
            .stdin
            .take()
            .ok_or_else(|| io::Error::other("encoder stdin unavailable"))
    }

    pub(crate) fn stderr(&mut self) -> io::Result<ChildStderr> {
        self.child
            .stderr
            .take()
            .ok_or_else(|| io::Error::other("encoder stderr unavailable"))
    }

    pub(crate) fn finish(self, timeout: Duration, label: &str) -> Result<ExitStatus, CaptureError> {
        self.finish_with(timeout, label, || Ok(()))
    }

    pub(crate) fn finish_with(
        mut self,
        timeout: Duration,
        label: &str,
        pump: impl FnMut() -> io::Result<()>,
    ) -> Result<ExitStatus, CaptureError> {
        self.wait_leader(timeout, label, |_| Duration::from_millis(10), pump)?;
        Ok(self.stop_and_reap()?)
    }

    // Observe the exit before reaping, so the caller can still refuse a
    // failed handoff and kill its group without a stale PID race.
    fn wait_leader(
        &mut self,
        timeout: Duration,
        label: &str,
        pause: fn(Duration) -> Duration,
        mut pump: impl FnMut() -> io::Result<()>,
    ) -> Result<bool, CaptureError> {
        let start = Instant::now();
        let id = Pid::from_child(&self.child);
        let opts = WaitIdOptions::EXITED | WaitIdOptions::NOHANG | WaitIdOptions::NOWAIT;
        loop {
            pump()?;
            match waitid(WaitId::Pid(id), opts) {
                Ok(Some(status)) => return Ok(status.exit_status() == Some(0)),
                Ok(None) | Err(Errno::INTR) => {}
                Err(err) => {
                    // Another reaper would invalidate the group identity.
                    if err == Errno::CHILD {
                        self.active = false;
                    }
                    return Err(CaptureError::Io(err.into()));
                }
            }
            let remaining = timeout.saturating_sub(start.elapsed());
            if remaining.is_zero() {
                return Err(CaptureError::CommandFailed(format!(
                    "{label} timed out after {}ms",
                    timeout.as_millis()
                )));
            }
            thread::sleep(remaining.min(pause(start.elapsed())));
        }
    }

    fn stop_and_reap(&mut self) -> io::Result<ExitStatus> {
        // Only our dedicated group, created before exec, is eligible. The
        // leader stays waitable until this call, even on normal termination.
        let result = kill_process_group(Pid::from_child(&self.child), Signal::KILL);
        if result.is_err() {
            let _ = self.child.kill();
        }
        let status = self.child.wait();
        self.active = false;
        match result {
            Ok(()) | Err(Errno::SRCH) => status,
            Err(error) => Err(error.into()),
        }
    }
}

impl Drop for ChildGroup {
    fn drop(&mut self) {
        if self.active {
            let _ = self.stop_and_reap();
        }
    }
}
