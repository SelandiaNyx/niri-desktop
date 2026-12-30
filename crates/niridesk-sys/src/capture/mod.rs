//! Pure-native screenshot, annotation, hardware screen recorder (`niridesk-capture` + `ffmpeg`
//! VA-API/NVENC/software fallback), offline Tesseract OCR (`chi_sim+eng` / `eng`), and 24-color
//! picked swatch ring buffer.
//!
//! - **Submodule layout**:
//!   - `screenshot.rs` — `niridesk-capture` binary resolution, region/edit/OCR arg builders, JSON
//!     output parsing, Niri zero-copy screenshot IPC, and detached editor launch.
//!   - `window.rs` — One interactive window selection with a verified PNG publication receipt.
//!   - `recorder.rs` — `ScreenRecorderConfig`, `ScreenRecorderController` + graceful `SIGINT` Drop.
//!   - `recognition.rs` — Single region OCR/code invocation, opt-out checks and bounded receipts.
//!   - `ocr_and_color.rs` — Offline Tesseract OCR and 24-entry SQLite/JSON color swatch ring.
//!   - `tests.rs` — Unit tests for args, JSON contracts, OCR fallback, swatch ring & config safety.
//! - **Explicitly does NOT own**: Compositor/layer-shell UI overlays (`niridesk-capture`) or
//!   Wayland clipboard writes (handled by GTK/Wayland callers).

use std::env;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use thiserror::Error;

use crate::db::StoreError;
use crate::niri::NiriError;

mod ocr_and_color;
mod recognition;
mod recorder;
mod screenshot;
mod window;

#[cfg(test)]
mod tests;

pub use self::ocr_and_color::{
    OcrOutcome, PickedColorSwatch, capture_region_ocr, default_color_swatches_json_path,
    list_installed_tesseract_langs, list_picked_color_swatches, load_swatches_json,
    parse_tesseract_list_langs, pick_screen_color_and_store, record_picked_color_swatch,
    resolve_ocr_language_spec, run_png_bytes_ocr, run_screen_ocr,
};
pub use self::recognition::{
    RecognitionMode, RecognitionSupport, ScanError, ScanResult, run_screen_scan,
};
pub use self::recorder::{
    RecordCodec, RecordFps, RecordTarget, ScreenRecorderConfig, ScreenRecorderController,
    ScreenRecorderStatus, ScreenRecordingResult, build_native_recorder_args,
};
pub use self::screenshot::{
    NiriDeskCaptureDimensions, NiriDeskCaptureGeometry, NiriDeskCaptureJson,
    RegionScreenshotOutcome, ScreenshotTarget, build_niridesk_capture_edit_args,
    build_niridesk_capture_ocr_args, build_niridesk_capture_region_args, capture_region_screenshot,
    is_niridesk_capture_available, open_image_in_satty, open_in_satty, parse_niridesk_capture_json,
    resolve_niridesk_capture_binary, trigger_niri_screenshot,
};
pub use self::window::{PickWindowError, WindowScreenshot, capture_picked_window};
pub use crate::preference_document::RecordingDocument;

pub(super) const CAPTURE_INTERACTIVE_TIMEOUT: Duration = Duration::from_secs(120);
pub(super) const CAPTURE_TOOL_TIMEOUT: Duration = Duration::from_secs(15);
pub(super) const CAPTURE_OCR_TIMEOUT: Duration = Duration::from_secs(30);

#[derive(Debug, Error)]
pub enum CaptureError {
    #[error("capture I/O error: {0}")]
    Io(#[from] std::io::Error),

    #[error("Niri compositor capture error: {0}")]
    Niri(#[from] NiriError),

    #[error("SQLite swatch store error: {0}")]
    Store(#[from] StoreError),

    #[error("JSON serialization error: {0}")]
    Json(#[from] serde_json::Error),

    #[error("interactive selection cancelled by user")]
    Cancelled,

    #[error("required capture tool is not installed: {0}")]
    MissingTool(String),

    #[error("capture operation failed: {0}")]
    CommandFailed(String),
}

pub(super) fn command_in_path(bin: &str) -> bool {
    if bin.is_empty() || bin == "." || bin == ".." || bin.contains('/') || bin.contains('\0') {
        return false;
    }
    let Some(path_var) = env::var_os("PATH") else {
        return false;
    };
    env::split_paths(&path_var).any(|dir| {
        if dir.as_os_str().is_empty() || !dir.is_absolute() {
            return false;
        }
        let p = dir.join(bin);
        fs::metadata(&p).is_ok_and(|m| m.is_file() && (m.permissions().mode() & 0o111) != 0)
    })
}

pub(super) fn current_unix_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as i64)
}

static CAPTURE_SEQ: AtomicU64 = AtomicU64::new(0);

pub(super) fn unique_capture_path(dir: &Path, prefix: &str, ext: &str) -> PathBuf {
    let ts_ms = current_unix_ms();
    loop {
        let seq = CAPTURE_SEQ.fetch_add(1, Ordering::Relaxed);
        let name = if seq == 0 {
            format!("{prefix}_{ts_ms}.{ext}")
        } else {
            format!("{prefix}_{ts_ms}_{seq}.{ext}")
        };
        let candidate = dir.join(name);
        if fs::symlink_metadata(&candidate).is_err() {
            return candidate;
        }
    }
}

/// Default screenshot directory (`~/Pictures/Screenshots`, or UID-private `0700` fallback).
pub fn default_screenshots_dir() -> PathBuf {
    crate::fs_safe::resolve_xdg_dir_private_fallback(
        "XDG_PICTURES_DIR",
        "Pictures",
        "screenshots",
    )
    .join("Screenshots")
}

/// Default hardware screen recordings directory (`~/Videos/Recordings`, or UID-private `0700` fallback).
pub fn default_recordings_dir() -> PathBuf {
    crate::fs_safe::resolve_xdg_dir_private_fallback(
        "XDG_VIDEOS_DIR",
        "Videos",
        "recordings",
    )
    .join("Recordings")
}
