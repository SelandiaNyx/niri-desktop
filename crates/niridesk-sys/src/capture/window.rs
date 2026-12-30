//! One interactive window screenshot for Studio. A missing or older
//! capture helper must never convert a selection into a focused-window or
//! full-screen action. Only the helper talks to Niri or the clipboard.
//! No command output, window metadata or unverified paths reach the UI.

use std::path::{Path, PathBuf};
use std::time::Duration;

use niridesk_fs::transaction::StreamIdentity;
use serde::Deserialize;

use super::screenshot::sanitized_niridesk_capture_tokio_command;
use super::{
    CAPTURE_INTERACTIVE_TIMEOUT, CaptureError, NiriDeskCaptureDimensions, default_screenshots_dir,
    unique_capture_path,
};
use crate::polkit::{PkexecError, run_command_output_bounded_async};

#[cfg(test)]
mod tests;

const LIMIT: usize = 32 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PickWindowError {
    Missing,
    Unsupported,
    Cancelled,
    TimedOut,
    Unverified,
    Failed,
}

#[derive(Debug)]
pub struct WindowScreenshot {
    pub saved_path: PathBuf,
    pub copied_image: bool,
}

#[derive(Deserialize)]
struct Receipt {
    mode: String,
    physical_size: Option<NiriDeskCaptureDimensions>,
    saved_path: Option<PathBuf>,
    published: Option<Published>,
    cancelled: bool,
    copied_image: bool,
}

#[derive(Deserialize)]
struct Published {
    length: u64,
    device: u64,
    inode: u64,
    modified: (i64, i64),
    changed: (i64, i64),
}

fn verify(bytes: &[u8], success: bool, path: &Path) -> Result<WindowScreenshot, PickWindowError> {
    use PickWindowError::{Cancelled, Failed, Unverified};
    if bytes.len() > LIMIT {
        return Err(Failed);
    }
    let report: Receipt = serde_json::from_slice(bytes).map_err(|_| Failed)?;
    if report.mode != "picked-window" {
        return Err(Failed);
    }
    if report.cancelled {
        return Err(
            if !success
                && !report.copied_image
                && report.physical_size.is_none()
                && report.saved_path.is_none()
                && report.published.is_none()
            {
                Cancelled
            } else {
                Failed
            },
        );
    }
    if !success {
        return Err(Failed);
    }
    let dims = report.physical_size.ok_or(Unverified)?;
    if dims.width == 0 || dims.height == 0 || report.saved_path.as_deref() != Some(path) {
        return Err(Unverified);
    }
    // Compare the same no-follow output identity used by recordings. This
    // catches replacement between publication and receipt, including an
    // identical-looking file or moved parent. Never open the reported path.
    let published = report.published.ok_or(Unverified)?;
    let file = StreamIdentity::inspect(path).map_err(|_| Unverified)?;
    if file.length != published.length
        || file.stamp.dev != published.device
        || file.stamp.ino != published.inode
        || file.stamp.mtime != published.modified
        || file.stamp.ctime != published.changed
    {
        return Err(Unverified);
    }
    Ok(WindowScreenshot {
        saved_path: path.to_owned(),
        copied_image: report.copied_image,
    })
}

fn transport(err: PkexecError) -> PickWindowError {
    match err {
        PkexecError::TimedOut { .. } => PickWindowError::TimedOut,
        PkexecError::Io(e) if e.kind() == std::io::ErrorKind::NotFound => PickWindowError::Missing,
        _ => PickWindowError::Failed,
    }
}

fn advertises_picker(bytes: &[u8]) -> bool {
    bytes.len() <= LIMIT
        && bytes
            .split(u8::is_ascii_whitespace)
            .any(|token| matches!(token, b"--pick" | b"[--pick]"))
}

/// Resolve the sibling helper off the GTK thread and check support before
/// touching the desktop. Carry the explicit flag after the probe too, so
/// downgrading to a strict older parser cannot silently widen the request.
pub async fn capture_picked_window() -> Result<WindowScreenshot, PickWindowError> {
    let command = || {
        sanitized_niridesk_capture_tokio_command().map_err(|e| match e {
            CaptureError::MissingTool(_) => PickWindowError::Missing,
            _ => PickWindowError::Failed,
        })
    };
    let mut cmd = command()?;
    let mut help = command()?;
    if cmd.as_std().get_program() != help.as_std().get_program() {
        return Err(PickWindowError::Unsupported);
    }
    help.arg("--help");
    let probe =
        run_command_output_bounded_async(help, Duration::from_secs(2), LIMIT + 1, "window help")
            .await
            .map_err(transport)?;
    if !probe.status.success() || !advertises_picker(&probe.stdout) {
        return Err(PickWindowError::Unsupported);
    }

    // The helper creates the output lazily, after a valid selection, with
    // exclusive publication. No folder or file is needed for cancellation.
    let path = unique_capture_path(&default_screenshots_dir(), "Window", "png");
    if !path.is_absolute() || path.to_str().is_none() {
        return Err(PickWindowError::Failed);
    }
    cmd.args(["window", "--pick", "--exclude-pid"])
        .arg(std::process::id().to_string())
        .args(["--copy", "--save"])
        .arg(&path)
        .arg("--json");
    let out = run_command_output_bounded_async(
        cmd,
        CAPTURE_INTERACTIVE_TIMEOUT,
        LIMIT + 1,
        "window selection",
    )
    .await
    .map_err(transport)?;
    // The helper times out before Studio's own watchdog. An abandoned
    // compositor grab can only be dismissed by its user, never by
    // injecting a synthetic key into the possibly changed active surface.
    if out.status.code() == Some(124) && out.stdout.is_empty() {
        return Err(PickWindowError::TimedOut);
    }
    verify(&out.stdout, out.status.success(), &path)
}
