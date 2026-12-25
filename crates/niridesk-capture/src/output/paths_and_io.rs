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
use std::ffi::CStr;
use std::fs::{self, DirBuilder, OpenOptions};
use std::io::{Read, Write};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::ptr;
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
    // SAFETY: `getuid()` is thread-safe and infallible.
    let uid = unsafe { libc::getuid() };
    // SAFETY: `libc::passwd` is a C plain-old-data struct valid when zero-initialized before `getpwuid_r`.
    let mut pwd = unsafe { std::mem::zeroed::<libc::passwd>() };
    let mut result: *mut libc::passwd = ptr::null_mut();
    let mut cap = 4096_usize;
    const MAX_CAP: usize = 1024 * 1024;
    loop {
        let mut buf = vec![0_u8; cap];
        // SAFETY: `pwd`, `buf`, and `result` are valid allocations for `getpwuid_r`.
        let rc = unsafe {
            libc::getpwuid_r(
                uid,
                &raw mut pwd,
                buf.as_mut_ptr().cast::<libc::c_char>(),
                buf.len(),
                &raw mut result,
            )
        };
        if rc == libc::ERANGE {
            cap = cap.checked_mul(2)?;
            if cap > MAX_CAP {
                return None;
            }
            continue;
        }
        if rc != 0 || result.is_null() || pwd.pw_dir.is_null() {
            return None;
        }
        // SAFETY: `pwd.pw_dir` points to a NUL-terminated C string inside `buf`.
        let dir = unsafe { CStr::from_ptr(pwd.pw_dir) }
            .to_string_lossy()
            .into_owned();
        return (!dir.is_empty()).then(|| PathBuf::from(dir));
    }
}

/// Resolve the default screenshots directory (`$XDG_PICTURES_DIR/Screenshots`, `$HOME/Pictures/Screenshots`,
/// or `getpwuid_r` home). Never falls back to world-writable `/tmp/Screenshots`.
pub fn default_screenshots_dir() -> PathBuf {
    if let Some(pic) = env::var_os("XDG_PICTURES_DIR").filter(|v| !v.is_empty()) {
        return PathBuf::from(pic).join("Screenshots");
    }
    if let Some(home) = env::var_os("HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(current_unix_home_dir)
    {
        return home.join("Pictures/Screenshots");
    }
    // Fail closed with empty path rather than exposing user screenshots in shared `/tmp`.
    PathBuf::new()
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

fn ensure_owned_private_dir(dir: &Path) -> std::io::Result<()> {
    // SAFETY: `libc::geteuid()` is infallible and thread-safe.
    let euid = unsafe { libc::geteuid() };
    match fs::symlink_metadata(dir) {
        Ok(meta) => {
            if meta.file_type().is_symlink() || !meta.is_dir() {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::PermissionDenied,
                    format!("refusing non-directory or symlink at {}", dir.display()),
                ));
            }
            if meta.uid() != euid {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::PermissionDenied,
                    format!(
                        "directory {} is owned by uid {} (expected {})",
                        dir.display(),
                        meta.uid(),
                        euid
                    ),
                ));
            }
            if (meta.permissions().mode() & 0o077) != 0 {
                fs::set_permissions(dir, fs::Permissions::from_mode(0o700))?;
            }
            Ok(())
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            if let Some(parent) = dir.parent()
                && !parent.as_os_str().is_empty()
                && !parent.exists()
            {
                DirBuilder::new()
                    .recursive(true)
                    .mode(0o700)
                    .create(parent)?;
            }
            match DirBuilder::new().mode(0o700).create(dir) {
                Ok(()) => Ok(()),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                    ensure_owned_private_dir(dir)
                }
                Err(e) => Err(e),
            }
        }
        Err(err) => Err(err),
    }
}

/// Return a UID-private `0o700` directory for temporary staging/selftest artifacts:
/// prefers valid owned `$XDG_RUNTIME_DIR/niridesk`, otherwise `temp_dir()/niridesk-uid-<euid>`.
/// Rejects symlinks, foreign-owned directories, `..`, and NUL bytes.
pub(crate) fn private_runtime_or_temp_dir(subdir: &str) -> std::io::Result<PathBuf> {
    // SAFETY: `libc::geteuid()` is infallible and thread-safe.
    let euid = unsafe { libc::geteuid() };
    let root = if let Some(rt) = env::var_os("XDG_RUNTIME_DIR").filter(|v| !v.is_empty()) {
        let rt_path = PathBuf::from(rt);
        if rt_path.is_absolute()
            && fs::symlink_metadata(&rt_path)
                .is_ok_and(|m| !m.file_type().is_symlink() && m.is_dir() && m.uid() == euid)
        {
            rt_path.join("niridesk")
        } else {
            env::temp_dir().join(format!("niridesk-uid-{euid}"))
        }
    } else {
        env::temp_dir().join(format!("niridesk-uid-{euid}"))
    };

    ensure_owned_private_dir(&root)?;
    if subdir.is_empty() {
        return Ok(root);
    }
    let clean_sub = subdir.trim_matches('/');
    if clean_sub.contains("..") || clean_sub.contains('\0') {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "invalid private temp subdir",
        ));
    }
    let target = root.join(clean_sub);
    ensure_owned_private_dir(&target)?;
    Ok(target)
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
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    if !parent.exists() {
        DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(parent)?;
    }

    let seq = ATOMIC_SEQ.fetch_add(1, Ordering::Relaxed);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let file_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("Screenshot.png");
    let tmp = parent.join(format!(
        ".{file_name}.tmp-{}-{seq}-{nanos:x}",
        std::process::id()
    ));

    let write_res = (|| -> Result<(), CaptureError> {
        let mut f = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW)
            .open(&tmp)?;
        f.write_all(bytes)?;
        f.sync_all()?;
        Ok(())
    })();

    if let Err(err) = write_res {
        let _ = fs::remove_file(&tmp);
        return Err(err);
    }

    if let Err(err) = fs::rename(&tmp, path) {
        let _ = fs::remove_file(&tmp);
        return Err(CaptureError::Io(err));
    }

    if let Ok(dir_fd) = fs::File::open(parent) {
        let _ = dir_fd.sync_all();
    }

    Ok(path.to_path_buf())
}

/// Zero-TOCTOU non-blocking bounded regular-file reader shared within `niridesk-capture`.
pub(crate) fn read_bytes_bounded(
    path: &Path,
    max_bytes: usize,
    reject_symlink: bool,
) -> std::io::Result<Vec<u8>> {
    let flags = libc::O_NONBLOCK | if reject_symlink { libc::O_NOFOLLOW } else { 0 };
    let file = fs::OpenOptions::new()
        .read(true)
        .custom_flags(flags)
        .open(path)
        .map_err(|err| {
            if reject_symlink && err.raw_os_error() == Some(libc::ELOOP) {
                std::io::Error::new(
                    std::io::ErrorKind::PermissionDenied,
                    format!("refusing symlink at {}", path.display()),
                )
            } else {
                err
            }
        })?;
    let meta = file.metadata()?;
    if !meta.is_file() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            format!("refusing non-regular file at {}", path.display()),
        ));
    }
    if meta.len() > max_bytes as u64 {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            format!(
                "file exceeds {max_bytes} byte safety limit: {}",
                path.display()
            ),
        ));
    }
    let cap = usize::try_from(meta.len())
        .unwrap_or(max_bytes)
        .min(64 * 1024);
    let mut buf = Vec::with_capacity(cap);
    file.take((max_bytes as u64).saturating_add(1))
        .read_to_end(&mut buf)?;
    if buf.len() > max_bytes {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            format!(
                "file exceeded {max_bytes} byte safety limit: {}",
                path.display()
            ),
        ));
    }
    Ok(buf)
}
