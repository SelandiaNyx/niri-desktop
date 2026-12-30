//! Offline barcode recognition on a worker. The PNG only exists in memory,
//! passed as a sealed descriptor to zbarimg. Discard diagnostics which could
//! include a private payload. A failed or incomplete scan never copies data.

use std::ffi::OsStr;
use std::fs;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::Command;
use std::time::Duration;

use crate::child_group::transfer;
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
        || bytes
            .split(|&b| b == b'/')
            .any(|seg| seg == b"." || seg == b"..")
    {
        return false;
    }
    fs::metadata(path).is_ok_and(|m| m.is_file() && (m.permissions().mode() & 0o111) != 0)
}

fn isolated(
    bin_path: &Path,
    args: &[&OsStr],
    png: Option<&[u8]>,
    timeout: Duration,
    max_stdout: usize,
) -> Result<transfer::Capture, CaptureError> {
    if !is_valid_abs_executable(bin_path) {
        return Err(CaptureError::CommandFailed(
            "rejected invalid or non-executable binary path".into(),
        ));
    }
    let mut command = Command::new(bin_path);
    command
        .args(args)
        .env_clear()
        .env("PATH", SANITIZED_PATH)
        .env("LC_ALL", "C")
        .env("NO_COLOR", "1");
    transfer::scan(
        &mut command,
        "zbarimg",
        png,
        timeout,
        max_stdout,
        MAX_QR_STDERR_BYTES,
    )
}

#[cfg(test)]
pub(super) fn run_isolated_bounded(
    bin_path: &Path,
    args: &[&OsStr],
    timeout: Duration,
    max_stdout: usize,
) -> Result<(std::process::ExitStatus, Vec<u8>, Vec<u8>), CaptureError> {
    let result = isolated(bin_path, args, None, timeout, max_stdout)?;
    Ok((result.status, result.stdout, result.stderr))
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
    let Some(bin_path) = find_command_in_path("zbarimg").filter(|p| is_valid_abs_executable(p))
    else {
        return Err(CaptureError::MissingTool("zbarimg".into()));
    };

    crate::output::validate_scan_png(png_bytes)?;
    // zbarimg forwards the operand to ImageMagick. A fixed descriptor path
    // is seekable and carries neither the user's filename nor option syntax.
    let args = ["--quiet", "--raw", "--nodbus", "--", "/proc/self/fd/0"].map(OsStr::new);
    let result = isolated(
        &bin_path,
        &args,
        Some(png_bytes),
        QR_SCAN_TIMEOUT,
        MAX_QR_STDOUT_BYTES,
    )?
    .complete()?;
    let status = result.status;
    let stdout = result.stdout;
    if status.code() == Some(ZBAR_EXIT_NO_CODES) && stdout.is_empty() {
        return Ok(QrScanResult::empty());
    }
    if !status.success() {
        return Err(CaptureError::CommandFailed(format!(
            "zbarimg failed ({status})"
        )));
    }

    let payloads = parse_zbarimg_stdout(&stdout);
    let raw = String::from_utf8_lossy(&stdout).trim().to_string();
    let mut copied_to_clipboard = false;
    if copy_result && let Some(primary) = payloads.first() {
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
