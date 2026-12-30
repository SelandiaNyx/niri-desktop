//! Nonblocking raw video transfer into an isolated FFmpeg process.
//! Each stalled write and every shutdown is bounded. There is no background
//! reader to join if a helper holds stderr open after its parent exits.

use std::env;
use std::fs::File;
use std::io::{self, Read, Write};
use std::os::fd::AsFd;
use std::process::{ChildStderr, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use rustix::event::{PollFd, PollFlags, Timespec, poll};
use rustix::fs::{OFlags, fcntl_getfl, fcntl_setfl};
use rustix::io::Errno;

use super::encoder::{
    MAX_FFMPEG_STDERR_BYTES, SANITIZED_PATH, resolve_bin_in_abs_path, to_descriptor,
};
use super::{FFMPEG_ALLOWED_ENV_KEYS, FfmpegRecordSpec, is_safe_ffmpeg_env};
use crate::child_group::ChildGroup;
use crate::error::CaptureError;

#[cfg(test)]
mod tests;

const FRAME_TIMEOUT: Duration = Duration::from_secs(5);
const STOP_GRACE: Duration = Duration::from_secs(1);
const FINALIZE_TIMEOUT: Duration = Duration::from_secs(15);
const POLL_INTERVAL: Timespec = Timespec {
    tv_sec: 0,
    tv_nsec: 20_000_000,
};

/// Managed captures inherit a pipe owned only by their controller. A
/// daemon crash closes the write end even if it cannot send SIGINT, so
/// recording cannot continue after the controlling session disappears.
pub(super) fn owner_connected() -> io::Result<bool> {
    let input = io::stdin();
    let mut fds = [PollFd::new(&input, PollFlags::empty())];
    match poll(&mut fds, Some(&Timespec::default())) {
        Ok(_) => Ok(fds[0].revents().is_empty()),
        Err(Errno::INTR) => Ok(true),
        Err(err) => Err(err.into()),
    }
}

fn nonblocking(fd: &impl AsFd) -> io::Result<()> {
    fcntl_setfl(fd, fcntl_getfl(fd)? | OFlags::NONBLOCK)?;
    Ok(())
}

/// Share executable resolution and the environment allowlist across the
/// blank hardware probe and live encoder. Neither inherits unreviewed fds.
pub(super) fn command(spec: &FfmpegRecordSpec) -> Result<Command, CaptureError> {
    let bin = resolve_bin_in_abs_path("ffmpeg")
        .ok_or_else(|| CaptureError::MissingTool("ffmpeg".into()))?;
    let mut command = Command::new(bin);
    command
        .args(to_descriptor(spec))
        .env_clear()
        .env("PATH", SANITIZED_PATH)
        .env("LC_ALL", "C")
        .env("NO_COLOR", "1");
    for key in FFMPEG_ALLOWED_ENV_KEYS {
        if let Some(value) = env::var_os(key)
            && is_safe_ffmpeg_env(key, &value)
        {
            command.env(key, value);
        }
    }
    Ok(command)
}

pub(super) struct Encoder {
    group: ChildGroup,
    input: ChildStdin,
    errors: Diagnostics,
}

impl Encoder {
    pub(super) fn start(spec: &FfmpegRecordSpec, output: &File) -> Result<Self, CaptureError> {
        let mut command = command(spec)?;
        command
            .stdin(Stdio::piped())
            .stdout(Stdio::from(output.try_clone()?))
            .stderr(Stdio::piped());
        Self::launch(&mut command)
    }

    fn launch(command: &mut Command) -> Result<Self, CaptureError> {
        let mut group = ChildGroup::spawn(command)?;
        let input = group.stdin()?;
        nonblocking(&input)?;
        let errors = Diagnostics::new(group.stderr()?)?;
        Ok(Self {
            group,
            input,
            errors,
        })
    }

    /// Return false for a clean stop at a frame boundary. Once a prefix is
    /// written we must either finish that frame or discard the entire output.
    pub(super) fn send(&mut self, frame: &[u8], stop: &AtomicBool) -> Result<bool, CaptureError> {
        let mut sent = 0;
        let mut deadline = Instant::now() + FRAME_TIMEOUT;
        while sent < frame.len() {
            let now = Instant::now();
            if stop.load(Ordering::Relaxed) {
                if sent == 0 {
                    return Ok(false);
                }
                deadline = deadline.min(now + STOP_GRACE);
            }
            if now >= deadline {
                return Err(CaptureError::CommandFailed(
                    "encoder timed out receiving a frame".into(),
                ));
            }
            match self.input.write(&frame[sent..]) {
                Ok(0) => return Err(io::Error::from(io::ErrorKind::WriteZero).into()),
                Ok(n) => sent += n,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => self.wait_writable()?,
                Err(e) => {
                    self.errors.drain()?;
                    return Err(CaptureError::CommandFailed(format!(
                        "encoder input failed ({e}){}",
                        self.errors.detail()
                    )));
                }
            }
        }
        self.errors.drain()?;
        Ok(true)
    }

    fn wait_writable(&mut self) -> io::Result<()> {
        let mut fds = [
            PollFd::new(&self.input, PollFlags::OUT),
            PollFd::new(&self.errors.pipe, PollFlags::IN),
        ];
        // A tool can close stderr early. Polling a pipe at EOF returns
        // immediate HUP forever, so stop polling that pipe after EOF.
        let count = if self.errors.closed { 1 } else { 2 };
        match poll(&mut fds[..count], Some(&POLL_INTERVAL)) {
            Ok(_) if count == 2 && !fds[1].revents().is_empty() => self.errors.drain(),
            Ok(_) | Err(Errno::INTR) => Ok(()),
            Err(error) => Err(error.into()),
        }
    }

    pub(super) fn finish(self) -> Result<(), CaptureError> {
        let Self {
            group,
            input,
            mut errors,
        } = self;
        drop(input);
        let status =
            group.finish_with(FINALIZE_TIMEOUT, "ffmpeg finalization", || errors.drain())?;
        errors.drain()?;
        if !status.success() {
            return Err(CaptureError::CommandFailed(format!(
                "ffmpeg finalization failed ({status}){}",
                errors.detail()
            )));
        }
        Ok(())
    }
}

struct Diagnostics {
    pipe: ChildStderr,
    data: Vec<u8>,
    closed: bool,
}

impl Diagnostics {
    fn new(pipe: ChildStderr) -> io::Result<Self> {
        nonblocking(&pipe)?;
        Ok(Self {
            pipe,
            data: Vec::new(),
            closed: false,
        })
    }

    fn drain(&mut self) -> io::Result<()> {
        if self.closed {
            return Ok(());
        }
        let mut buf = [0u8; 8192];
        // Even a producer writing continuously must give us another chance
        // to observe cancellation, remaining wall time and exit status.
        for _ in 0..16 {
            match self.pipe.read(&mut buf) {
                Ok(0) => {
                    self.closed = true;
                    break;
                }
                Ok(n) => {
                    self.data.extend_from_slice(&buf[..n]);
                    if self.data.len() > MAX_FFMPEG_STDERR_BYTES * 2 {
                        self.data.drain(..self.data.len() - MAX_FFMPEG_STDERR_BYTES);
                    }
                }
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(e),
            }
        }
        Ok(())
    }

    fn detail(&self) -> String {
        let tail = &self.data[self.data.len().saturating_sub(512)..];
        let text: String = String::from_utf8_lossy(tail)
            .chars()
            .filter(|&c| !c.is_control() && !crate::sanitize::is_bidi_or_invisible_format(c))
            .collect();
        if text.trim().is_empty() {
            String::new()
        } else {
            format!(" {}", text.trim())
        }
    }
}
