//! Pure helpers, PID reaper, and bounded NDJSON wire framing for `niridesk-stage` IPC.
//!
//! ## What This Module Owns
//! - `is_stage_supported_image` (`.png`/`.jpg`/`.jpeg`/`.webp` zero-`glycin` filter).
//! - `to_stage_display_prefs` (maps `[-1.0, 1.0]` anchor range to `[0.0, 1.0]`).
//! - `runtime_stage_pid_path`, `write_runtime_stage_pid`, and `reap_stale_stage_pid`.
//! - `read_bounded_line` and `write_stage_request` enforcing `MAX_STAGE_IPC_LINE_BYTES`.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use niridesk_ipc::stage::{
    MAX_STAGE_IPC_LINE_BYTES, StageDisplayPrefs, StageRequest, StageWallpaperFitMode,
};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::unix::{OwnedReadHalf, OwnedWriteHalf};

use super::super::state::{WallpaperDisplayPrefs, WallpaperFitMode};
use super::super::{WallpaperError, atomic_write_private, secure_runtime_dir};

pub(super) const STAGE_PID_FILENAME: &str = "niridesk-stage-renderer.pid";

/// Return `true` when `path` uses a static image format supported natively by `niridesk-stage`'s
/// zero-`glycin` codecs (`.png`, `.jpg`, `.jpeg`, `.webp`, case-insensitive).
///
/// Exotic formats such as `.svg`, `.gif`, `.bmp`, `.avif`, and `.jxl` return `false` so
/// `WallpaperBackendController` falls back cleanly to `NativeGtkCrossfade`.
pub fn is_stage_supported_image(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| {
            matches!(
                ext.to_ascii_lowercase().as_str(),
                "png" | "jpg" | "jpeg" | "webp"
            )
        })
}

/// Convert `niridesk-sys`'s [`WallpaperDisplayPrefs`] (`align_x`/`align_y` in `-1.0..=1.0`) into
/// `niridesk-ipc::stage`'s [`StageDisplayPrefs`] (`align_x`/`align_y` in `0.0..=1.0`).
pub(crate) fn to_stage_display_prefs(prefs: &WallpaperDisplayPrefs) -> StageDisplayPrefs {
    let fit_mode = match prefs.fit_mode() {
        WallpaperFitMode::Auto => StageWallpaperFitMode::Auto,
        WallpaperFitMode::Cover => StageWallpaperFitMode::Cover,
        WallpaperFitMode::Contain => StageWallpaperFitMode::Contain,
        WallpaperFitMode::Stretch => StageWallpaperFitMode::Stretch,
        WallpaperFitMode::Center => StageWallpaperFitMode::Center,
    };
    // `WallpaperDisplayPrefs` uses mpv's `-1.0..=1.0` anchor convention; `StageDisplayPrefs`
    // uses normalized UV anchor `0.0..=1.0`.
    let align_x = (prefs.clamped_align_x() * 0.5 + 0.5).clamp(0.0, 1.0);
    let align_y = (prefs.clamped_align_y() * 0.5 + 0.5).clamp(0.0, 1.0);
    StageDisplayPrefs {
        fit_mode,
        align_x,
        align_y,
        zoom: prefs.clamped_zoom(),
        bg_color: prefs.sanitized_bg_hex(),
        blur_backdrop: prefs.blur_backdrop,
    }
    .sanitized()
}

pub(crate) fn runtime_stage_pid_path() -> PathBuf {
    secure_runtime_dir().join(STAGE_PID_FILENAME)
}

pub(super) fn write_runtime_stage_pid(pid: u32) {
    if pid > 1 {
        let _ = atomic_write_private(&runtime_stage_pid_path(), format!("{pid}\n").as_bytes());
    }
}

/// Reap any orphaned self-spawned `niridesk-stage` recorded in `niridesk-stage-renderer.pid`
/// after verifying `/proc/<pid>/cmdline` contains `niridesk-stage`. Never sends `SIGSTOP`.
pub(crate) fn reap_stale_stage_pid() {
    let pid_file = runtime_stage_pid_path();
    let Ok(raw) = crate::fs_safe::read_string_bounded_strict(&pid_file, 64, true) else {
        return;
    };
    let _ = fs::remove_file(&pid_file);
    let Ok(pid) = raw.trim().parse::<u32>() else {
        return;
    };
    let Ok(pid_i32) = i32::try_from(pid) else {
        return;
    };
    if pid_i32 <= 1 || pid == std::process::id() {
        return;
    }
    let cmdline_path = PathBuf::from(format!("/proc/{pid}/cmdline"));
    let Ok(cmdline_bytes) =
        crate::fs_safe::read_bytes_bounded_strict(&cmdline_path, 64 * 1024, false)
    else {
        return;
    };
    let cmdline = String::from_utf8_lossy(&cmdline_bytes);
    if cmdline.contains("niridesk-stage") {
        // SAFETY: `pid_i32` is strictly within `2..=i32::MAX` (never `-1`/group) and its
        // `/proc/<pid>/cmdline` identifies an orphaned managed `niridesk-stage` process.
        unsafe {
            let _ = libc::kill(pid_i32, libc::SIGTERM);
        }
    }
}

/// Read a single LF-terminated NDJSON line bounded strictly to `max_bytes` so a malformed or
/// hostile peer can never trigger unbounded heap allocation.
pub(super) async fn read_bounded_line(
    reader: &mut BufReader<OwnedReadHalf>,
    max_bytes: usize,
) -> io::Result<Option<String>> {
    let mut out = Vec::with_capacity(256);
    loop {
        let chunk = reader.fill_buf().await?;
        if chunk.is_empty() {
            if out.is_empty() {
                return Ok(None);
            }
            break;
        }
        if let Some(pos) = chunk.iter().position(|&b| b == b'\n') {
            let needed = pos + 1;
            if out.len().saturating_add(needed) > max_bytes {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("niridesk-stage IPC line exceeded {max_bytes} bytes"),
                ));
            }
            out.extend_from_slice(&chunk[..needed]);
            reader.consume(needed);
            break;
        }
        let len = chunk.len();
        if out.len().saturating_add(len) > max_bytes {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("niridesk-stage IPC line exceeded {max_bytes} bytes"),
            ));
        }
        out.extend_from_slice(chunk);
        reader.consume(len);
    }
    let text = String::from_utf8(out)
        .map_err(|err| io::Error::new(io::ErrorKind::InvalidData, err))?;
    Ok(Some(text))
}

pub(super) async fn write_stage_request(
    writer: &mut OwnedWriteHalf,
    req: &StageRequest,
) -> Result<(), WallpaperError> {
    let mut line = serde_json::to_vec(req)?;
    line.push(b'\n');
    if line.len() > MAX_STAGE_IPC_LINE_BYTES {
        return Err(WallpaperError::InvalidConfig(format!(
            "niridesk-stage request exceeded {MAX_STAGE_IPC_LINE_BYTES} bytes"
        )));
    }
    writer.write_all(&line).await?;
    writer.flush().await?;
    Ok(())
}
