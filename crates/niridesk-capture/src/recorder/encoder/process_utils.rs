//! Bounded pipe draining, isolated process-group reaping, and `ffmpeg -encoders` probing.
//!
//! What this file owns:
//! - [`drain_stream_tail_bounded`] keeping memory bounded while draining full OS pipes.
//! - [`wait_child_bounded`] killing isolated child process groups on timeout/wait error.
//! - [`probe_ffmpeg_encoders`] querying installed `ffmpeg` encoders with timeout & pipe caps.
//!
//! What this file does NOT own: DRM discovery or `ffmpeg` CLI generation (`discovery_and_args.rs`).

use std::env;
use std::ffi::OsStr;
use std::fs;
use std::io::Read;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::process::CommandExt;
use std::path::PathBuf;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use crate::error::CaptureError;

/// Minimal safe `PATH` assigned to sanitized `ffmpeg` subprocesses after `env_clear()`.
pub(super) const SANITIZED_PATH: &str =
    "/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin";
pub(in crate::recorder) const MAX_FFMPEG_STDERR_BYTES: usize = 64 * 1024;
const MAX_FFMPEG_PROBE_STDOUT_BYTES: usize = 2 * 1024 * 1024;

/// Reject raw `.` / `..` path segments without `Path::components()` normalizing internal `CurDir`.
fn has_dot_segment(bytes: &[u8]) -> bool {
    bytes.split(|&b| b == b'/').any(|seg| seg == b"." || seg == b"..")
}

/// Resolve a bare executable strictly within absolute, dot-segment-free, control-free `path_var`
/// segments so subprocess launches never consult CWD or rely on parent `PATH` after `env_clear()`.
pub(super) fn resolve_bin_in_path_env(bin: &str, path_var: &OsStr) -> Option<PathBuf> {
    if bin.is_empty()
        || bin == "."
        || bin.starts_with('-')
        || bin.contains("..")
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
            || dir.to_str().is_some_and(|s| s.chars().any(char::is_control))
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
pub(super) fn resolve_bin_in_abs_path(bin: &str) -> Option<PathBuf> {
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

fn kill_process_group_and_reap(child: &mut Child) {
    if let Ok(pid) = libc::pid_t::try_from(child.id())
        && pid > 0
    {
        // SAFETY: Child was spawned with `process_group(0)` and has not been reaped yet, so
        // `-pid` targets only the isolated child process group (the child plus any descendants).
        unsafe {
            libc::kill(-pid, libc::SIGKILL);
        }
    }
    let _ = child.kill();
    let _ = child.wait();
}

/// Wait for `child` up to `timeout`, killing its isolated process group and reaping on timeout
/// or wait error so background helpers never hang or leave zombies.
pub(in crate::recorder) fn wait_child_bounded(
    child: &mut Child,
    timeout: Duration,
    label: &str,
) -> Result<ExitStatus, CaptureError> {
    let started = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return Ok(status),
            Ok(None) => {
                let elapsed = Instant::now().saturating_duration_since(started);
                if elapsed >= timeout {
                    kill_process_group_and_reap(child);
                    return Err(CaptureError::CommandFailed(format!(
                        "{label} timed out after {}ms",
                        timeout.as_millis()
                    )));
                }
                let step = if elapsed < Duration::from_millis(50) {
                    Duration::from_millis(5)
                } else if elapsed < Duration::from_millis(250) {
                    Duration::from_millis(15)
                } else {
                    Duration::from_millis(25)
                };
                thread::sleep(step);
            }
            Err(err) => {
                kill_process_group_and_reap(child);
                return Err(CaptureError::Io(err));
            }
        }
    }
}

/// Query installed `ffmpeg` encoders via `ffmpeg -hide_banner -encoders` with a cleared
/// environment, absolute binary resolution, bounded pipes, and timeout.
pub fn probe_ffmpeg_encoders() -> Result<String, CaptureError> {
    let ffmpeg_bin =
        resolve_bin_in_abs_path("ffmpeg").ok_or_else(|| CaptureError::MissingTool("ffmpeg".into()))?;
    let mut child = Command::new(&ffmpeg_bin)
        .args(["-hide_banner", "-encoders"])
        .env_clear()
        .env("PATH", SANITIZED_PATH)
        .env("LC_ALL", "C")
        .env("NO_COLOR", "1")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .process_group(0)
        .spawn()
        .map_err(|err| {
            if err.kind() == std::io::ErrorKind::NotFound {
                CaptureError::MissingTool("ffmpeg".into())
            } else {
                CaptureError::Io(err)
            }
        })?;

    let stdout_handle = child.stdout.take().and_then(|mut stdout| {
        thread::Builder::new()
            .name("niridesk-capture-ffmpeg-probe-out".to_string())
            .spawn(move || -> Vec<u8> {
                let mut buf = Vec::new();
                let _ = (&mut stdout)
                    .take(MAX_FFMPEG_PROBE_STDOUT_BYTES as u64)
                    .read_to_end(&mut buf);
                // Drain any excess bytes so `ffmpeg` never blocks on a full stdout pipe.
                let mut sink = [0_u8; 4096];
                loop {
                    match stdout.read(&mut sink) {
                        Ok(0) => break,
                        Ok(_) => continue,
                        Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                        Err(_) => break,
                    }
                }
                buf
            })
            .ok()
    });
    let stderr_handle = child.stderr.take().and_then(|stderr| {
        thread::Builder::new()
            .name("niridesk-capture-ffmpeg-probe-err".to_string())
            .spawn(move || drain_stream_tail_bounded(stderr, MAX_FFMPEG_STDERR_BYTES))
            .ok()
    });

    let status_res = wait_child_bounded(&mut child, Duration::from_secs(5), "ffmpeg -encoders");
    let stdout = stdout_handle
        .and_then(|h| h.join().ok())
        .unwrap_or_default();
    let stderr = stderr_handle
        .and_then(|h| h.join().ok())
        .unwrap_or_default();
    let status = status_res?;
    if !status.success() {
        return Err(CaptureError::CommandFailed(
            String::from_utf8_lossy(&stderr).trim().to_string(),
        ));
    }
    Ok(String::from_utf8_lossy(&stdout).into_owned())
}
