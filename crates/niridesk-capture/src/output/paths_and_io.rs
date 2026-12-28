//! Filesystem path resolution, private `0o700` staging dirs, atomic PNG writes, and bounded reads.
//!
//! # Responsibilities
//! - Resolves executables in `$PATH`, user home via `getpwuid_r` (with `ERANGE` retry), and default
//!   screenshot paths (never falling back to world-writable `/tmp/Screenshots`).
//! - Provides UID-owned `0o700` private staging directories ([`private_runtime_or_temp_dir`]),
//!   symlink-safe atomic writes ([`write_bytes_atomic`]), and zero-TOCTOU non-blocking bounded
//!   regular-file reads ([`read_bytes_bounded`]).
//!
//! # Non-Responsibilities
//! - Does NOT decode images or spawn clipboard/OCR helpers.

use std::env;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
pub(crate) use niridesk_fs::{private_runtime_or_temp_dir, read_bytes_bounded_strict as read_bytes_bounded};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::cli::SaveTarget;
use crate::error::CaptureError;

static ATOMIC_SEQ: AtomicU64 = AtomicU64::new(0);

/// Resolve the absolute path of an executable in `$PATH`, returning `None` if missing.
pub fn find_command_in_path(bin: &str) -> Option<PathBuf> {
    if bin.is_empty() || bin == "." || bin == ".." || bin.contains(['/', '\0']) {
        return None;
    }
    let path_var = env::var_os("PATH")?;
    env::split_paths(&path_var).find_map(|dir| {
        if dir.as_os_str().is_empty() || !dir.is_absolute() {
            return None;
        }
        let p = dir.join(bin);
        fs::metadata(&p)
            .ok()
            .filter(|m| m.is_file() && (m.permissions().mode() & 0o111) != 0)
            .map(|_| p)
    })
}

/// Check if an executable exists in `$PATH`.
pub fn command_in_path(bin: &str) -> bool {
    find_command_in_path(bin).is_some()
}

pub(crate) fn current_unix_home_dir() -> Option<PathBuf> {
    let account = niridesk_fs::lookup_user_passwd(niridesk_fs::real_uid()).ok()?;
    account.home_dir.is_absolute().then_some(account.home_dir)
}

/// Resolve the default screenshots directory (`$XDG_PICTURES_DIR/Screenshots`, `$HOME/Pictures/Screenshots`,
/// or `getpwuid_r` home). Never falls back to world-writable `/tmp/Screenshots`.
pub fn default_screenshots_dir() -> PathBuf {
    niridesk_fs::resolve_xdg_dir_strict("XDG_PICTURES_DIR", "Pictures")
        .map(|dir| dir.join("Screenshots"))
        .unwrap_or_default()
}

/// Format local wall-clock timestamp `YYYYMMDD_HHMMSS` using thread-safe `libc::localtime_r`.
pub fn format_local_timestamp(unix_secs: i64) -> String {
    let t = unix_secs as libc::time_t;
    // SAFETY: `libc::tm` is a C plain-old-data struct where all-zero bits are valid before `localtime_r`.
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    // SAFETY: `localtime_r` writes into our stack-allocated `tm` without using static buffers.
    let res = unsafe { libc::localtime_r(&t, &raw mut tm) };
    if res.is_null() {
        return format!("{unix_secs}");
    }
    format!(
        "{:04}{:02}{:02}_{:02}{:02}{:02}",
        tm.tm_year + 1900,
        tm.tm_mon + 1,
        tm.tm_mday,
        tm.tm_hour,
        tm.tm_min,
        tm.tm_sec
    )
}

/// Generate a collision-free screenshot file path `Screenshot_<YYYYMMDD_HHMMSS>.png` inside `dir`.
pub fn unique_screenshot_path(dir: &Path) -> PathBuf {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64);
    let stamp = format_local_timestamp(secs);
    let primary = dir.join(format!("Screenshot_{stamp}.png"));
    if !primary.exists() {
        return primary;
    }
    loop {
        let seq = ATOMIC_SEQ.fetch_add(1, Ordering::Relaxed) + 1;
        let candidate = dir.join(format!("Screenshot_{stamp}_{seq}.png"));
        if !candidate.exists() {
            return candidate;
        }
    }
}

/// Resolve a concrete output PNG path from a [`SaveTarget`].
pub fn resolve_save_path(target: &SaveTarget) -> Option<PathBuf> {
    match target {
        SaveTarget::None => None,
        SaveTarget::DefaultDir => {
            let dir = default_screenshots_dir();
            if dir.as_os_str().is_empty() {
                None
            } else {
                Some(unique_screenshot_path(&dir))
            }
        }
        SaveTarget::Path(path) => {
            if path.is_dir() || path.to_string_lossy().ends_with('/') {
                Some(unique_screenshot_path(path))
            } else {
                Some(path.clone())
            }
        }
    }
}

/// Atomically persist raw bytes to `path` via same-directory temp file created with `O_CREAT |
/// O_EXCL | O_NOFOLLOW | 0o600` (zero TOCTOU window where screenshot bytes exist world-readable),
/// `sync_all`, atomic `rename`, and best-effort parent directory fsync.
pub fn write_bytes_atomic(path: &Path, bytes: &[u8]) -> Result<PathBuf, CaptureError> {
    if path.as_os_str().is_empty() {
        return Err(CaptureError::Io(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "cannot save screenshot: no private destination directory resolved",
        )));
    }
    niridesk_fs::atomic_write_bytes_strict(path, bytes, 0o600, true)?;
    Ok(path.to_path_buf())
}
