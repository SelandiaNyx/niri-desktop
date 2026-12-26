//! Isolated `zbarimg` subprocess runner with private `0o700`/`O_NOFOLLOW` temp file guard,
//! process-group kill/reap, adaptive poll backoff, and bounded stdout/stderr capture.
//!
//! - **What this file owns**: [`QR_SCAN_TIMEOUT`], [`MAX_QR_STDOUT_BYTES`], [`qr_poll_interval`],
//!   [`run_isolated_bounded`], and [`scan_png_bytes_for_qr`].
//! - **What this file does NOT own**: Payload parsing (`payload.rs`) or toast formatting
//!   (`format_and_copy.rs`).
//! - **Security boundaries**:
//!   - Persists input PNG bytes strictly via an RAII `O_CREAT | O_EXCL | O_NOFOLLOW | 0o600` temp
//!     file under `crate::output::private_runtime_or_temp_dir("capture-qr")`, deleted on drop.
//!   - Runs `zbarimg` with `env_clear()`, sanitized `PATH`, `LC_ALL=C`, `NO_COLOR=1`, strict
//!     absolute executable validation, `process_group(0)`, strict timeout, and
//!     `libc::kill(-pid, SIGKILL)` + `wait()` cleanup (zero zombies).
//!   - Always invoke from a worker thread (`gio::spawn_blocking`), never on the GTK main loop.

use std::fs::{self, OpenOptions};
use std::io::{Read, Write};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::os::unix::process::CommandExt;
use std::path::{Component, Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::error::CaptureError;
use crate::output::{copy_text_to_clipboard, find_command_in_path};

use super::payload::{QrScanResult, parse_zbarimg_stdout};

/// Strict upper bound on `zbarimg` runtime (prevents pathological images from hanging the UI).
pub const QR_SCAN_TIMEOUT: Duration = Duration::from_secs(3);

/// Strict upper bound on captured `zbarimg` stdout bytes (`64 KiB`).
pub const MAX_QR_STDOUT_BYTES: usize = 64 * 1024;

/// Strict upper bound on captured `zbarimg` stderr bytes (`16 KiB`).
const MAX_QR_STDERR_BYTES: usize = 16 * 1024;

/// Minimal safe `PATH` assigned after `env_clear()` so helper tools never inherit parent `PATH`.
const SANITIZED_PATH: &str = "/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin";

/// `zbarimg` exit code indicating the image decoded cleanly with zero barcodes present.
const ZBAR_EXIT_NO_CODES: i32 = 4;

/// Require an absolute, traversal-free, control-free regular executable path.
/// `fs::metadata` follows symlinks (e.g. `/bin/sh -> bash`) while rejecting broken links,
/// directories, FIFOs, sockets, device nodes, and non-executable files.
fn is_valid_abs_executable(path: &Path) -> bool {
    let bytes = path.as_os_str().as_bytes();
    if bytes.is_empty()
        || bytes.iter().any(|&b| b < 0x20 || b == 0x7f)
        || path
            .to_str()
            .is_some_and(|s| s.chars().any(char::is_control))
        || !path.is_absolute()
        || path
            .components()
            .any(|c| matches!(c, Component::ParentDir))
    {
        return false;
    }
    fs::metadata(path).is_ok_and(|m| m.is_file() && (m.permissions().mode() & 0o111) != 0)
}

static QR_TEMP_SEQ: AtomicU64 = AtomicU64::new(0);

/// RAII guard for a private `0600` temp PNG file passed to `zbarimg`.
struct TempPngGuard {
    path: PathBuf,
}

impl TempPngGuard {
    fn create(bytes: &[u8]) -> Result<Self, CaptureError> {
        let base_dir = crate::output::private_runtime_or_temp_dir("capture-qr")?;

        let seq = QR_TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let path = base_dir.join(format!(
            ".niridesk-capture-qr-{}-{seq}-{nanos:x}.png",
            std::process::id()
        ));

        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW)
            .open(&path)?;
        if let Err(err) = file.write_all(bytes).and_then(|()| file.flush()) {
            let _ = fs::remove_file(&path);
            return Err(CaptureError::Io(err));
        }

        Ok(Self { path })
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempPngGuard {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

/// Read up to `max_bytes` from `reader` while draining any surplus bytes into a fixed stack sink
/// so noisy subprocess output never deadlocks on a full OS pipe or triggers premature `SIGPIPE`.
fn read_stream_capped<R: Read>(mut reader: R, max_bytes: usize) -> Vec<u8> {
    let mut kept = Vec::new();
    let mut chunk = [0_u8; 4096];
    loop {
        match reader.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => {
                if kept.len() < max_bytes {
                    let take = (max_bytes - kept.len()).min(n);
                    kept.extend_from_slice(&chunk[..take]);
                }
            }
            Err(err) if err.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => break,
        }
    }
    kept
}

/// Kill the entire isolated subprocess group and reap the child to guarantee zero zombies.
fn kill_process_group_and_reap(child: &mut Child) {
    if let Ok(pid) = libc::pid_t::try_from(child.id())
        && pid > 0
    {
        // SAFETY: Child was spawned with `.process_group(0)` and has not been reaped yet, so
        // `-pid` targets only the isolated subprocess group (the child plus any descendants
        // holding stdout/stderr pipes open).
        unsafe {
            libc::kill(-pid, libc::SIGKILL);
        }
    }
    let _ = child.kill();
    let _ = child.wait();
}

/// Adaptive poll interval for waiting on the isolated `zbarimg` worker subprocess.
///
/// Fast QR codes resolve within tens of milliseconds, while pathological 4K images drop to a
/// lower wake rate (`25ms`) to avoid unnecessary polling CPU. Always invoke from a worker thread
/// (`gio::spawn_blocking`), never from the GTK main loop.
pub(crate) fn qr_poll_interval(elapsed: Duration) -> Duration {
    if elapsed < Duration::from_millis(50) {
        Duration::from_millis(5)
    } else if elapsed < Duration::from_millis(250) {
        Duration::from_millis(15)
    } else {
        Duration::from_millis(25)
    }
}

/// Run an isolated binary with `env_clear()`, sanitized `PATH`, `LC_ALL=C`, `NO_COLOR=1`,
/// strict executable validation, `process_group(0)`, bounded stdout/stderr readers, and strict
/// timeout + process-group kill/reap.
///
/// Must be called on a background worker thread (never directly on the GTK main loop).
pub(super) fn run_isolated_bounded(
    bin_path: &Path,
    args: &[&std::ffi::OsStr],
    timeout: Duration,
    max_stdout: usize,
) -> Result<(std::process::ExitStatus, Vec<u8>, Vec<u8>), CaptureError> {
    if !is_valid_abs_executable(bin_path) {
        return Err(CaptureError::CommandFailed(
            "rejected invalid or non-executable binary path".into(),
        ));
    }
    let mut child = Command::new(bin_path)
        .args(args)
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
                CaptureError::MissingTool("zbarimg".into())
            } else {
                CaptureError::Io(err)
            }
        })?;

    let stdout_handle = child.stdout.take().and_then(|stdout| {
        thread::Builder::new()
            .name("niridesk-capture-qr-stdout".to_string())
            .spawn(move || read_stream_capped(stdout, max_stdout))
            .ok()
    });
    let stderr_handle = child.stderr.take().and_then(|stderr| {
        thread::Builder::new()
            .name("niridesk-capture-qr-stderr".to_string())
            .spawn(move || read_stream_capped(stderr, MAX_QR_STDERR_BYTES))
            .ok()
    });

    let started = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(st)) => break st,
            Ok(None) => {
                let elapsed = Instant::now().saturating_duration_since(started);
                if elapsed >= timeout {
                    kill_process_group_and_reap(&mut child);
                    if let Some(h) = stdout_handle {
                        let _ = h.join();
                    }
                    if let Some(h) = stderr_handle {
                        let _ = h.join();
                    }
                    return Err(CaptureError::CommandFailed(format!(
                        "zbarimg timed out after {}ms",
                        timeout.as_millis()
                    )));
                }
                thread::sleep(qr_poll_interval(elapsed));
            }
            Err(err) => {
                kill_process_group_and_reap(&mut child);
                if let Some(h) = stdout_handle {
                    let _ = h.join();
                }
                if let Some(h) = stderr_handle {
                    let _ = h.join();
                }
                return Err(CaptureError::Io(err));
            }
        }
    };

    let stdout = stdout_handle
        .and_then(|h| h.join().ok())
        .unwrap_or_default();
    let stderr = stderr_handle
        .and_then(|h| h.join().ok())
        .unwrap_or_default();

    Ok((status, stdout, stderr))
}

/// Scan in-memory PNG bytes for QR codes / barcodes using optional host `zbarimg`.
///
/// Fails gracefully with `CaptureError::MissingTool("zbarimg")` when `zbarimg` is absent from
/// `$PATH`, returns `Ok(QrScanResult::empty())` when no code is detected (exit code `4`), and
/// optionally copies the preferred decoded payload to the Wayland clipboard. Never executes URLs.
pub fn scan_png_bytes_for_qr(
    png_bytes: &[u8],
    copy_result: bool,
) -> Result<QrScanResult, CaptureError> {
    let Some(bin_path) =
        find_command_in_path("zbarimg").filter(|p| is_valid_abs_executable(p))
    else {
        return Err(CaptureError::MissingTool("zbarimg".into()));
    };

    let temp_png = TempPngGuard::create(png_bytes)?;
    let args = [
        std::ffi::OsStr::new("--quiet"),
        std::ffi::OsStr::new("--raw"),
        std::ffi::OsStr::new("--nodbus"),
        std::ffi::OsStr::new("--"),
        temp_png.path().as_os_str(),
    ];
    let (status, stdout, stderr) =
        run_isolated_bounded(&bin_path, &args, QR_SCAN_TIMEOUT, MAX_QR_STDOUT_BYTES)?;

    if status.code() == Some(ZBAR_EXIT_NO_CODES) {
        return Ok(QrScanResult::empty());
    }
    if !status.success() {
        let stderr_str = String::from_utf8_lossy(&stderr).trim().to_string();
        return Err(CaptureError::CommandFailed(format!(
            "zbarimg failed ({status}): {stderr_str}"
        )));
    }

    let payloads = parse_zbarimg_stdout(&stdout);
    let raw = String::from_utf8_lossy(&stdout).trim().to_string();
    let mut copied_to_clipboard = false;
    if copy_result
        && let Some(primary) = payloads.first()
    {
        let copy_text = primary.preferred_copy_text();
        if !copy_text.is_empty() {
            copied_to_clipboard = copy_text_to_clipboard(copy_text).is_ok();
        }
    }

    Ok(QrScanResult {
        raw,
        payloads,
        copied_to_clipboard,
    })
}
