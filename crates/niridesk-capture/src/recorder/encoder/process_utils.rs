//! Encoder lookup and a bounded, descriptor-only FFmpeg capability query.
//! Capture output independently of the child lifetime. A helper retaining
//! stdout or stderr cannot keep a reader blocked after the leader exits.

use crate::child_group::{ChildGroup, anonymous_file, limit_child, seal};
use std::env;
use std::ffi::OsStr;
use std::fs;
use std::io::{Read, Seek};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::Duration;

use crate::error::CaptureError;

/// Minimal safe `PATH` assigned to sanitized `ffmpeg` subprocesses after `env_clear()`.
pub(in crate::recorder) const SANITIZED_PATH: &str =
    "/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin";
pub(in crate::recorder) const MAX_FFMPEG_STDERR_BYTES: usize = 64 * 1024;
const MAX_FFMPEG_PROBE_STDOUT_BYTES: usize = 2 * 1024 * 1024;

/// Reject raw `.` / `..` path segments without `Path::components()` normalizing internal `CurDir`.
fn has_dot_segment(bytes: &[u8]) -> bool {
    bytes
        .split(|&b| b == b'/')
        .any(|seg| seg == b"." || seg == b"..")
}

/// Resolve a bare executable strictly within absolute, dot-segment-free, control-free `path_var`
/// segments so subprocess launches never consult CWD or rely on parent `PATH` after `env_clear()`.
pub(super) fn resolve_bin_in_path_env(bin: &str, path_var: &OsStr) -> Option<PathBuf> {
    if bin.is_empty()
        || bin == "."
        || bin == ".."
        || bin.starts_with('-')
        || bin.contains('/')
        || bin.contains('\\')
        || bin.contains('\0')
        || bin.chars().any(char::is_control)
    {
        return None;
    }
    env::split_paths(path_var).find_map(|dir| {
        let bytes = dir.as_os_str().as_bytes();
        if bytes.is_empty()
            || bytes.iter().any(|&b| b < 0x20 || b == 0x7f)
            || dir
                .to_str()
                .is_some_and(|s| s.chars().any(char::is_control))
            || !bytes.starts_with(b"/")
            || has_dot_segment(bytes)
        {
            return None;
        }
        let candidate = dir.join(bin);
        fs::metadata(&candidate)
            .is_ok_and(|m| m.is_file() && (m.permissions().mode() & 0o111) != 0)
            .then_some(candidate)
    })
}

/// Resolve a bare executable strictly within absolute, dot-segment-free, control-free `$PATH`
/// segments so subprocess launches never consult CWD or rely on parent `PATH` after `env_clear()`.
pub(in crate::recorder) fn resolve_bin_in_abs_path(bin: &str) -> Option<PathBuf> {
    resolve_bin_in_path_env(bin, &env::var_os("PATH")?)
}

/// Drain `reader` completely to EOF so a child process never blocks on a full OS pipe buffer,
/// while retaining at most the trailing `max_bytes` bytes in memory.
pub(in crate::recorder) fn drain_stream_tail_bounded<R: Read>(
    mut reader: R,
    max_bytes: usize,
) -> Vec<u8> {
    let mut chunk = [0_u8; 4096];
    let mut tail = Vec::<u8>::with_capacity(max_bytes.min(8192));
    loop {
        match reader.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => {
                if max_bytes == 0 {
                    continue;
                }
                if n >= max_bytes {
                    tail.clear();
                    tail.extend_from_slice(&chunk[n - max_bytes..n]);
                } else {
                    tail.extend_from_slice(&chunk[..n]);
                    if tail.len() > max_bytes.saturating_mul(2) {
                        let keep_from = tail.len() - max_bytes;
                        tail.drain(..keep_from);
                    }
                }
            }
            Err(err) if err.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => break,
        }
    }
    if tail.len() > max_bytes {
        let keep_from = tail.len() - max_bytes;
        tail.drain(..keep_from);
    }
    tail
}

/// Query encoder names and reject incomplete or oversized lists.
pub fn probe_ffmpeg_encoders() -> Result<String, CaptureError> {
    let ffmpeg = resolve_bin_in_abs_path("ffmpeg")
        .ok_or_else(|| CaptureError::MissingTool("ffmpeg".into()))?;
    let mut output = anonymous_file("ffmpeg-encoders")?;
    let mut errors = anonymous_file("ffmpeg-probe-errors")?;
    let mut cmd = Command::new(ffmpeg);
    cmd.args(["-hide_banner", "-encoders"])
        .env_clear()
        .env("PATH", SANITIZED_PATH)
        .env("LC_ALL", "C")
        .env("NO_COLOR", "1")
        .stdin(Stdio::null())
        .stdout(Stdio::from(output.try_clone()?))
        .stderr(Stdio::from(errors.try_clone()?));
    limit_child(&mut cmd, MAX_FFMPEG_PROBE_STDOUT_BYTES as u64 + 1);
    let status = ChildGroup::spawn(&mut cmd)?.finish(Duration::from_secs(5), "ffmpeg -encoders")?;
    if !status.success() {
        seal(&errors)?;
        errors.rewind()?;
        let raw = drain_stream_tail_bounded(errors, MAX_FFMPEG_STDERR_BYTES);
        let text: String = String::from_utf8_lossy(&raw)
            .chars()
            .filter(|&c| !c.is_control() && !crate::sanitize::is_bidi_or_invisible_format(c))
            .take(512)
            .collect();
        return Err(CaptureError::CommandFailed(format!(
            "ffmpeg -encoders ({status}) {text}"
        )));
    }
    seal(&output)?;
    let length = output.metadata()?.len();
    if !(1..=MAX_FFMPEG_PROBE_STDOUT_BYTES as u64).contains(&length) {
        return Err(CaptureError::CommandFailed(
            "invalid FFmpeg encoder list length".into(),
        ));
    }
    output.rewind()?;
    let mut bytes = vec![0u8; length as usize];
    output.read_exact(&mut bytes)?;
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}
