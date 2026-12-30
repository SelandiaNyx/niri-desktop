//! Pure helpers and bounded NDJSON wire framing for `niridesk-stage` IPC.
//!
//! ## What This Module Owns
//! - `is_stage_supported_image` (`.png`/`.jpg`/`.jpeg`/`.webp` zero-`glycin` filter).
//! - `to_stage_display_prefs` (maps `[-1.0, 1.0]` anchor range to `[0.0, 1.0]`).
//! - `read_bounded_line` and `write_stage_request` enforcing `MAX_STAGE_IPC_LINE_BYTES`.

use std::io;
use std::path::Path;

use niridesk_ipc::stage::{
    MAX_STAGE_IPC_LINE_BYTES, StageDisplayPrefs, StageRequest, StageWallpaperFitMode,
};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::unix::{OwnedReadHalf, OwnedWriteHalf};

use super::super::WallpaperError;
use super::super::state::{WallpaperDisplayPrefs, WallpaperFitMode};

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
