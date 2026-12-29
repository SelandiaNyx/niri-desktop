//! The root supervisor remains in the host namespace. Only the next child
//! enters the verified guest PID namespace. Never run a guest binary or take
//! a path from the caller. Release the plan only after pidfd verification.

use super::{DEADLINE_MS, Error, channel, handle, sandbox};
use crate::{
    priority::boot_ms,
    waydroid::{Change, GUEST_WORKER, MAX_TASKS},
};
use rustix::{
    process::{self, Pid, Signal, WaitId, WaitIdOptions},
    thread::{self, ThreadNameSpaceType},
};
use std::{
    fmt::Write,
    os::{
        fd::{AsFd, AsRawFd, OwnedFd},
        unix::{net::UnixStream, process::CommandExt},
    },
    path::Path,
    process::{Command, Stdio},
    time::Duration,
};

struct Child {
    fd: OwnedFd,
    waited: bool,
}

impl Child {
    fn pin(child: &std::process::Child) -> Result<Self, Error> {
        let pid = Pid::from_raw(child.id() as i32).ok_or(Error::Denied)?;
        let (fd, _) = handle(pid, false)?;
        // A PID acquired after spawn is not a capability. Prove this pidfd
        // still names a live *child* of this single-child supervisor. Never
        // signal by number, even for a timeout or a reaped early exit.
        match process::waitid(
            WaitId::PidFd(fd.as_fd()),
            WaitIdOptions::EXITED | WaitIdOptions::NOHANG | WaitIdOptions::NOWAIT,
        ) {
            Ok(None) => Ok(Self { fd, waited: false }),
            _ => Err(Error::Denied),
        }
    }

    fn wait(&mut self, start: u64, timeout: u64) -> Result<(), Error> {
        while boot_ms().saturating_sub(start) < timeout {
            let result = process::waitid(
                WaitId::PidFd(self.fd.as_fd()),
                WaitIdOptions::EXITED | WaitIdOptions::NOHANG,
            );
            match result {
                Ok(Some(status)) => {
                    self.waited = true;
                    return match status.exit_status() {
                        Some(0) => Ok(()),
                        Some(code) => Err(Error::from_code(code).unwrap_or(Error::Incomplete)),
                        None => Err(Error::Incomplete),
                    };
                }
                Ok(None) => std::thread::sleep(Duration::from_millis(2)),
                Err(rustix::io::Errno::INTR) => continue,
                Err(_) => return Err(Error::Incomplete),
            }
        }
        Err(Error::Incomplete)
    }
}

impl Drop for Child {
    fn drop(&mut self) {
        if !self.waited {
            // Never signal a numeric PID, including after a failed wait or
            // timeout. Reap the exact child without waiting indefinitely.
            let _ = process::pidfd_send_signal(&self.fd, Signal::KILL);
            let _ = self.wait(boot_ms(), 100);
        }
    }
}

pub(in crate::waydroid) struct Worker {
    uid: u32,
    count: usize,
    rows: String,
    supervisor: OwnedFd,
}

impl Worker {
    pub fn prepare(init: &OwnedFd, plan: &Change) -> Result<Self, Error> {
        let uid = plan.before.uid;
        let count = plan.before.tasks.len();
        if !(10_000..=19_999).contains(&uid)
            || uid != plan.after.uid
            || !(1..=MAX_TASKS).contains(&count)
            || count != plan.after.tasks.len()
        {
            return Err(Error::Unverified);
        }
        let mut rows = String::new();
        for (before, after) in plan.before.tasks.iter().zip(&plan.after.tasks) {
            if before.guest <= 1
                || before.key == 0
                || before.key != after.key
                || before.host != after.host
                || before.guest != after.guest
                || before.leader != after.leader
            {
                return Err(Error::Unverified);
            }
            writeln!(
                rows,
                "{}:{}:{}:{}",
                before.guest,
                before.key,
                before.mask.text(),
                after.mask.text()
            )
            .map_err(|_| Error::Invalid)?;
            if rows.len() > channel::LIMIT - 64 {
                return Err(Error::Unsupported);
            }
        }
        // A separate, single-threaded helper only. setns(CLONE_NEWPID) changes
        // the namespace of future children, not the parent reading host /proc.
        if std::fs::read_dir("/proc/self/task")
            .map_err(|_| Error::Denied)?
            .take(2)
            .count()
            != 1
        {
            return Err(Error::Denied);
        }
        let (supervisor, _) = handle(process::getpid(), false)?;
        thread::move_into_thread_name_spaces(init.as_fd(), ThreadNameSpaceType::PROCESS_ID)
            .map_err(|_| Error::Unsupported)?;

        Ok(Self {
            uid,
            count,
            rows,
            supervisor,
        })
    }

    pub fn run(&self, rollback: bool) -> Result<(), Error> {
        let start = boot_ms();
        let uid = self.uid;
        let job = format!(
            "{uid}:{start}:{}:{}\n{}",
            u8::from(rollback),
            self.count,
            self.rows
        );
        let (output, input) = UnixStream::pair().map_err(|_| Error::Denied)?;
        let supervisor = self.supervisor.as_raw_fd();
        // The kernel refers to this exact executable across package upgrades.
        // No PATH lookup, dynamic policy, /proc/<other>/exe or guest rootfs.
        let executable = Path::new("/proc/self/exe");
        let mut cmd = Command::new(executable);
        cmd.arg(GUEST_WORKER)
            .env_clear()
            .current_dir("/")
            .stdin(Stdio::from(OwnedFd::from(input)))
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        // SAFETY: the supervisor fd outlives spawn. Only the child changes
        // credentials and close-on-exec flags, using allocation-free calls.
        unsafe { cmd.pre_exec(move || sandbox::isolate(uid, supervisor)) };
        let mut child = cmd.spawn().map_err(|_| Error::Unsupported)?;
        drop(cmd);
        let mut guard = match Child::pin(&child) {
            Ok(guard) => guard,
            Err(err) => {
                // No job was sent. The worker exits on EOF, and PDEATHSIG
                // handles any late orphan. Without a verified handle do not
                // signal or wait indefinitely, even on this failure path.
                drop(output);
                let _ = child.try_wait();
                return Err(err);
            }
        };
        channel::send(output, job.as_bytes(), start)?;
        guard.wait(start, DEADLINE_MS)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn release_and_timeout_reap_only_the_socket_reader() {
        // Older kernels without stable pidfs keys must refuse the feature.
        if let Err(Error::Unsupported) = handle(process::getpid(), false) {
            return;
        }
        for release in [true, false] {
            let (output, input) = UnixStream::pair().unwrap();
            let mut child = Command::new("/usr/bin/cat")
                .env_clear()
                .stdin(Stdio::from(OwnedFd::from(input)))
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .unwrap();
            let mut guard = Child::pin(&child).unwrap();
            if release {
                channel::send(output, b"single request", boot_ms()).unwrap();
                assert_eq!(guard.wait(boot_ms(), DEADLINE_MS), Ok(()));
            } else {
                assert_eq!(guard.wait(boot_ms(), 3), Err(Error::Incomplete));
                // Keep the stream open until Drop has sent SIGKILL by pidfd.
                drop(guard);
                drop(output);
            }
            assert_eq!(
                child.try_wait().unwrap_err().raw_os_error(),
                Some(libc::ECHILD)
            );
        }
    }
}
