//! Synchronous command capture for non-GTK workers. A single deadline includes
//! both streams and process exit. A helper can exit before its descendants close
//! a pipe, so a blocking thread join or a read-to-EOF after wait is unsafe.

use std::io::{self, Read};
use std::os::fd::AsFd;
use std::process::{Child, Command, Output, Stdio};
use std::time::{Duration, Instant};

use rustix::event::{PollFd, PollFlags, Timespec, poll};
use rustix::fs::{OFlags, fcntl_getfl, fcntl_setfl};

use super::PkexecError;

struct Stream<R> {
    pipe: Option<R>,
    kept: Vec<u8>,
}

impl<R: Read + AsFd> Stream<R> {
    fn new(pipe: Option<R>) -> io::Result<Self> {
        if let Some(reader) = &pipe {
            // Only change the read end owned by this process. The writer keeps
            // ordinary blocking pipe semantics, including backpressure.
            fcntl_setfl(reader, fcntl_getfl(reader)? | OFlags::NONBLOCK)?;
        }
        Ok(Self {
            pipe,
            kept: Vec::new(),
        })
    }

    fn poll_fd(&self) -> Option<PollFd<'_>> {
        self.pipe.as_ref().map(|fd| PollFd::new(fd, PollFlags::IN))
    }

    fn drain_chunk(&mut self, limit: usize) -> io::Result<()> {
        let Some(pipe) = &mut self.pipe else {
            return Ok(());
        };
        // One chunk per stream per iteration. A fully saturated stdout must
        // never starve stderr, the deadline or a completed child's wait status.
        let mut bytes = [0_u8; 16 * 1024];
        match pipe.read(&mut bytes) {
            Ok(0) => self.pipe = None,
            Ok(n) => {
                let take = n.min(limit.saturating_sub(self.kept.len()));
                self.kept.extend_from_slice(&bytes[..take]);
            }
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
                ) => {}
            Err(e) => return Err(e),
        }
        Ok(())
    }
}

fn collect(
    child: &mut Child,
    timeout: Duration,
    limit: usize,
    label: &str,
) -> Result<Output, PkexecError> {
    let start = Instant::now();
    let mut stdout = Stream::new(child.stdout.take())?;
    let mut stderr = Stream::new(child.stderr.take())?;
    loop {
        let remaining = timeout.saturating_sub(start.elapsed());
        if remaining.is_zero() {
            return Err(PkexecError::TimedOut {
                timeout_secs: timeout.as_secs().max(1),
                label: label.to_string(),
            });
        }
        let mut fds: Vec<_> = [stdout.poll_fd(), stderr.poll_fd()]
            .into_iter()
            .flatten()
            .collect();
        if fds.is_empty() {
            if let Some(status) = child.try_wait()? {
                return Ok(Output {
                    status,
                    stdout: stdout.kept,
                    stderr: stderr.kept,
                });
            }
            // Some utilities explicitly close both pipes before finishing.
            std::thread::sleep(remaining.min(Duration::from_millis(10)));
            continue;
        }
        let wait = Timespec::try_from(remaining.min(Duration::from_secs(60)))
            .map_err(|_| io::Error::other("invalid poll timeout"))?;
        match poll(&mut fds, Some(&wait)) {
            Ok(0) | Err(rustix::io::Errno::INTR) => continue,
            Err(e) => return Err(io::Error::from(e).into()),
            Ok(_) => {}
        }
        stdout.drain_chunk(limit)?;
        stderr.drain_chunk(limit)?;
    }
}

/// Run the configured command without stdin. Limit bytes retained per stream,
/// drain excess bytes to avoid deadlock, and never join on inherited pipes.
pub fn run_command_output_bounded_sync(
    mut cmd: Command,
    timeout: Duration,
    max_output_bytes: usize,
    label: &str,
) -> Result<Output, PkexecError> {
    let mut child = cmd
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let result = collect(&mut child, timeout, max_output_bytes, label);
    if result.is_err() {
        // A setuid helper may reject kill with EPERM. Detach only the final
        // wait in that case. No pipe, reader thread or output buffer survives.
        if !super::kill_and_reap_bounded(&mut child) {
            let _ = std::thread::Builder::new()
                .name("niridesk-reap".to_string())
                .spawn(move || {
                    let _ = child.wait();
                });
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn both_streams_drain_past_the_cap_without_deadlock() {
        let mut cmd = Command::new("sh");
        cmd.args([
            "-c",
            "head -c 1048576 /dev/zero; head -c 1048576 /dev/zero >&2",
        ]);
        let out = run_command_output_bounded_sync(cmd, Duration::from_secs(5), 47, "both").unwrap();
        assert!(out.status.success());
        assert_eq!(out.stdout, vec![0; 47]);
        assert_eq!(out.stderr, vec![0; 47]);
    }

    #[test]
    fn explicitly_closed_streams_do_not_shortcut_the_child_status() {
        let mut cmd = Command::new("sh");
        cmd.args(["-c", "exec 1>&- 2>&-; sleep 0.04; exit 7"]);
        let out =
            run_command_output_bounded_sync(cmd, Duration::from_secs(2), 0, "early-eof").unwrap();
        assert_eq!(out.status.code(), Some(7));
        assert!(out.stdout.is_empty() && out.stderr.is_empty());
    }
}
