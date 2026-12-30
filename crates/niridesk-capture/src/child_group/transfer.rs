//! Exchange data with scanner helpers using sealed anonymous input and
//! bounded, seekable output. No pathname identifies a screenshot. Descendants
//! retaining a descriptor cannot make the parent block on a pipe or join.
//! The clipboard handoff deliberately preserves a successful selection owner.

use super::{ChildGroup, anonymous_file, limit_child, seal};
use crate::error::CaptureError;
use niridesk_fs::transaction::PrivateStage;
use std::fs::File;
use std::io::{self, Read, Seek, Write};
use std::os::fd::AsRawFd;
use std::os::unix::process::CommandExt;
use std::process::{Command, ExitStatus, Stdio};
use std::time::Duration;

// Generated PNGs can be larger than the compressed-file import budget. Allow
// a four-byte colour sample per accepted pixel plus conservative PNG overhead.
const INPUT_LIMIT: usize = 5 * crate::output::MAX_CAPTURE_IMAGE_PIXELS;

fn sealed_input(bytes: &[u8]) -> io::Result<File> {
    if bytes.len() > INPUT_LIMIT {
        return Err(io::ErrorKind::FileTooLarge.into());
    }
    let mut file = anonymous_file("capture-input")?;
    file.write_all(bytes)?;
    file.rewind()?;
    seal(&file)?;
    Ok(file)
}

/// Short jobs finish in milliseconds. Reduce polling during longer scans.
pub(crate) fn scan_interval(elapsed: Duration) -> Duration {
    if elapsed < Duration::from_millis(50) {
        Duration::from_millis(5)
    } else if elapsed < Duration::from_millis(250) {
        Duration::from_millis(15)
    } else {
        Duration::from_millis(25)
    }
}

pub(crate) struct Capture {
    pub status: ExitStatus,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
    clipped: bool,
}

impl Capture {
    // A partial QR payload may point at a different URL. Never parse or
    // copy prefixes as if they were the complete scanner result.
    pub(crate) fn complete(self) -> Result<Self, CaptureError> {
        if self.clipped {
            return Err(CaptureError::CommandFailed(
                "scanner output exceeded its limit".into(),
            ));
        }
        Ok(self)
    }
}

fn collect(mut file: File, limit: usize) -> io::Result<(Vec<u8>, bool)> {
    seal(&file)?;
    let len = file.metadata()?.len();
    file.rewind()?;
    let mut bytes = Vec::new();
    file.take(limit as u64).read_to_end(&mut bytes)?;
    Ok((bytes, len > limit as u64))
}

/// Cap every writable file in the child before exec, including diagnostics.
/// The hard cap allows a modest burst beyond a small parsing budget so a
/// noisy tool can still exit normally. Each returned stream has its own limit.
pub(crate) fn scan(
    cmd: &mut Command,
    label: &str,
    input: Option<&[u8]>,
    timeout: Duration,
    stdout_limit: usize,
    stderr_limit: usize,
) -> Result<Capture, CaptureError> {
    let out = anonymous_file("capture-result")?;
    let err = anonymous_file("capture-diagnostic")?;
    cmd.stdin(match input {
        Some(bytes) => Stdio::from(sealed_input(bytes)?),
        None => Stdio::null(),
    })
    .stdout(out.try_clone()?)
    .stderr(err.try_clone()?);
    let hard = stdout_limit.max(stderr_limit).max(256 * 1024);
    limit_child(cmd, (hard as u64).saturating_add(1));
    let mut group = ChildGroup::spawn(cmd)?;
    group.wait_leader(timeout, label, scan_interval, || Ok(()))?;
    let status = group.stop_and_reap()?;
    let (stdout, output_cut) = collect(out, stdout_limit)?;
    let (stderr, diagnostic_cut) = collect(err, stderr_limit)?;
    Ok(Capture {
        status,
        stdout,
        stderr,
        clipped: output_cut || diagnostic_cut,
    })
}

/// wl-copy may spool stdin with a separate helper before claiming the
/// selection. Its TMPDIR must stay anchored if the public path is renamed.
/// Only the child inherits this one private directory, never our parent.
fn spool_dir(cmd: &mut Command) -> io::Result<PrivateStage> {
    let stage = PrivateStage::in_runtime("capture-clipboard")?;
    let fd = stage.directory().duplicate_private_for_child()?;
    cmd.env("TMPDIR", format!("/proc/self/fd/{}", fd.as_raw_fd()));
    // SAFETY: fd is reserved above stdio before Rust creates its error
    // pipe. fcntl operates solely on the child copy, without allocating.
    unsafe {
        cmd.pre_exec(move || {
            rustix::io::fcntl_setfd(&fd, rustix::io::FdFlags::empty()).map_err(io::Error::from)
        });
    }
    Ok(stage)
}

pub(crate) fn clipboard(
    cmd: &mut Command,
    bytes: &[u8],
    timeout: Duration,
) -> Result<ExitStatus, CaptureError> {
    let mut input = sealed_input(bytes)?;
    cmd.stdin(input.try_clone()?)
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    let stage = spool_dir(cmd)?;
    stage.verify()?;
    let mut group = ChildGroup::spawn(cmd)?;
    if !group.wait_leader(timeout, "wl-copy", scan_interval, || Ok(()))? {
        return Ok(group.stop_and_reap()?);
    }
    // dup shares a file description with stdin. A process that exited early,
    // or left a stuck reader behind, must not be credited with a full copy.
    // This verifies a local handoff, never later ownership of the selection.
    if input.stream_position()? != bytes.len() as u64 {
        return Err(CaptureError::CommandFailed(
            "wl-copy did not consume the complete input".into(),
        ));
    }
    stage.verify()?;
    let status = group.child.wait()?;
    group.active = false;
    Ok(status)
}

#[cfg(test)]
mod tests;
