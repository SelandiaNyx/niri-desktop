//! Validation, clamping, and IPC timeout constants for `niridesk-wallpaperd` client calls.
//!
//! - **What this file owns**:
//!   - Explicit IPC timeout and ring-buffer bound constants for `WallpaperdSession`.
//!   - Strict absolute runtime socket path validation (rejects relative, empty, overlong,
//!     NUL/control-byte, symlink, and directory paths).
//!   - Media and fallback path validation rejecting empty, overlong, or NUL/control-byte paths.
//!   - Defense-in-depth clamping for non-finite `align_x`/`align_y`/`zoom`, `volume`,
//!     `crossfade_ms`, `hwdec`, and `fade` values before serializing NDJSON IPC requests.
//! - **Explicitly does NOT own**: Socket I/O, daemon spawning, or session state.
//! - **Safety & invariants**: Pure validation/sanitization helpers; never touches the filesystem
//!   except a read-only `symlink_metadata` check when validating a socket path.

use std::fs;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::FileTypeExt;
use std::path::Path;
use std::time::Duration;

use niridesk_ipc::wallpaper::MAX_CROSSFADE_MS as WALLPAPERD_MAX_CROSSFADE_MS;

use super::super::WallpaperError;
use super::super::state::WallpaperEnginePrefs;

/// Upper bound on retained daemon events in `WallpaperdSession::recent_events`.
pub(super) const MAX_WALLPAPERD_RECENT_EVENTS: usize = 64;
/// Linux `sockaddr_un.sun_path` max byte length excluding the trailing NUL terminator.
pub(super) const MAX_SOCKET_PATH_BYTES: usize = 107;
/// Upper bound on media/fallback path length sent over NDJSON IPC (matches daemon guard).
pub(super) const MAX_MEDIA_PATH_BYTES: usize = 4096;

/// Probe timeout used for lightweight availability checks.
pub(super) const WALLPAPERD_AVAIL_TIMEOUT: Duration = Duration::from_millis(200);
/// Initial daemon probe timeout inside `ensure_running`.
pub(super) const WALLPAPERD_PROBE_TIMEOUT: Duration = Duration::from_millis(350);
/// Total deadline waiting for a newly spawned `niridesk-wallpaperd` to answer `Ping`.
pub(super) const WALLPAPERD_READY_TIMEOUT: Duration = Duration::from_millis(2500);
/// Per-attempt `Ping` timeout inside the startup readiness loop.
pub(super) const WALLPAPERD_READY_PING_TIMEOUT: Duration = Duration::from_millis(200);
/// Timeout waiting for `Subscribe` handshake acknowledgement.
pub(super) const WALLPAPERD_SUBSCRIBE_TIMEOUT: Duration = Duration::from_secs(2);
/// Timeout for a `Load` NDJSON request/reply round-trip.
pub(super) const WALLPAPERD_LOAD_TIMEOUT: Duration = Duration::from_secs(4);
/// Timeout for live control updates (`SetFitMode`, `SetAudio`, `SetSpeed`, `SetLayer`, `SetPaused`).
pub(super) const WALLPAPERD_CONTROL_TIMEOUT: Duration = Duration::from_millis(600);
/// Timeout for graceful IPC `Shutdown` before `SIGTERM` fallback on self-spawned daemons.
pub(super) const WALLPAPERD_SHUTDOWN_TIMEOUT: Duration = Duration::from_millis(450);

/// Return `true` if `bytes` contains a NUL byte or any ASCII control character.
fn has_nul_or_control(bytes: &[u8]) -> bool {
    bytes.iter().any(|&b| b < 0x20 || b == 0x7f)
}

/// Validate that `socket_path` is a strict absolute runtime Unix socket path without NUL/control
/// characters, overlong `sun_path` size, symlinks, or directories.
pub(super) fn validate_runtime_socket_path(socket_path: &Path) -> Result<(), WallpaperError> {
    let raw = socket_path.as_os_str().as_bytes();
    if raw.is_empty() {
        return Err(WallpaperError::InvalidConfig(
            "niridesk-wallpaperd socket path must not be empty".to_string(),
        ));
    }
    if !socket_path.is_absolute() {
        return Err(WallpaperError::InvalidConfig(format!(
            "niridesk-wallpaperd socket path must be absolute: {}",
            socket_path.display()
        )));
    }
    if has_nul_or_control(raw) {
        return Err(WallpaperError::InvalidConfig(
            "niridesk-wallpaperd socket path contains NUL or control characters".to_string(),
        ));
    }
    if raw.len() > MAX_SOCKET_PATH_BYTES {
        return Err(WallpaperError::InvalidConfig(format!(
            "niridesk-wallpaperd socket path exceeds {MAX_SOCKET_PATH_BYTES} bytes"
        )));
    }
    if let Ok(meta) = fs::symlink_metadata(socket_path) {
        if meta.file_type().is_symlink() {
            return Err(WallpaperError::InvalidConfig(
                "niridesk-wallpaperd socket path must not be a symlink".to_string(),
            ));
        }
        if meta.is_dir() {
            return Err(WallpaperError::InvalidConfig(
                "niridesk-wallpaperd socket path must not be a directory".to_string(),
            ));
        }
        if !meta.file_type().is_socket() {
            return Err(WallpaperError::InvalidConfig(
                "niridesk-wallpaperd socket path must be a Unix socket".to_string(),
            ));
        }
    }
    Ok(())
}

/// Validate a media or fallback image path before sending it over NDJSON IPC.
///
/// Rejects empty paths, overlong paths, and paths containing NUL or ASCII control characters.
pub(super) fn validate_ipc_path(path: &Path, label: &str) -> Result<String, WallpaperError> {
    let raw = path.as_os_str().as_bytes();
    if raw.is_empty() {
        return Err(WallpaperError::InvalidConfig(format!(
            "niridesk-wallpaperd {label} path must not be empty"
        )));
    }
    if has_nul_or_control(raw) {
        return Err(WallpaperError::InvalidConfig(format!(
            "niridesk-wallpaperd {label} path contains NUL or control characters"
        )));
    }
    if raw.len() > MAX_MEDIA_PATH_BYTES {
        return Err(WallpaperError::InvalidConfig(format!(
            "niridesk-wallpaperd {label} path exceeds {MAX_MEDIA_PATH_BYTES} bytes"
        )));
    }
    Ok(path.to_string_lossy().into_owned())
}

/// Clamp normalized alignment offsets to `[-1.0, 1.0]`, replacing non-finite values with `0.0`.
pub(super) fn clamp_unit_align(value: f64) -> f64 {
    if value.is_finite() {
        value.clamp(-1.0, 1.0)
    } else {
        0.0
    }
}

/// Clamp wallpaper zoom factor to `[0.5, 2.5]`, replacing non-finite or non-positive values with `1.0`.
pub(super) fn clamp_zoom(value: f64) -> f64 {
    if value.is_finite() && value > 0.0 {
        value.clamp(0.5, 2.5)
    } else {
        1.0
    }
}

/// Clamp audio volume percentage to `0..=100`.
pub(super) fn clamp_volume(volume: u8) -> u8 {
    volume.min(100)
}

/// Clamp crossfade duration to the daemon-enforced maximum (`MAX_CROSSFADE_MS`).
pub(super) fn clamp_crossfade_ms(ms: u64) -> u64 {
    ms.min(WALLPAPERD_MAX_CROSSFADE_MS)
}

/// Return a control-character-free `hwdec` token slice, falling back to `"vaapi"`.
pub(super) fn sanitize_hwdec_token(raw: &str) -> &str {
    let trimmed = raw.trim();
    if trimmed.is_empty() || has_nul_or_control(trimmed.as_bytes()) {
        "vaapi"
    } else {
        trimmed
    }
}

/// Return a control-character-free `hwdec` token, falling back to `"vaapi"`.
pub(super) fn sanitize_hwdec_pref(engine_prefs: &WallpaperEnginePrefs) -> String {
    let raw = engine_prefs.hwdec.trim();
    if raw.is_empty() || has_nul_or_control(raw.as_bytes()) {
        return "vaapi".to_string();
    }
    sanitize_hwdec_token(engine_prefs.sanitized_hwdec()).to_string()
}

/// Safely convert a validated child PID (`> 1` and `!= current_pid`) to `libc::pid_t`.
///
/// Prevents casting a `u32 > i32::MAX` to a negative `pid_t`, which would cause `libc::kill`
/// to signal a process group instead of the single child process.
pub(super) fn safe_child_pid_t(pid: u32) -> Option<libc::pid_t> {
    if pid <= 1 || pid == std::process::id() {
        return None;
    }
    libc::pid_t::try_from(pid).ok()
}
