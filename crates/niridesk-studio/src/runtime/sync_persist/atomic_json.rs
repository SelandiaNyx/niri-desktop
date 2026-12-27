//! Symlink-safe, crash-safe atomic JSON writer (`write_json_atomic`).
//!
//! - **Owns**: [`write_json_atomic`] and its process-local monotonic temp-file sequence counter.
//! - **Does NOT own**: Schema validation, `appearance.json` / `language.json` management
//!   (delegated to `niridesk-sys`), or cross-app theme file rendering.
//! - **Safety invariants**: Refuses to overwrite a symlink target directly (prevents symlink
//!   redirect attacks inside state directories), creates sibling temp files with
//!   `create_new(true)` (`O_EXCL`) and mode `0o600` on Unix, flushes via `sync_all()` before
//!   atomic `rename`, best-effort `fsync`s the parent directory after `rename` on Unix, cleans up
//!   the temp file on any error, and contains zero `.unwrap()`/`.expect()`.

use std::fs;
use std::io::Write;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};

static JSON_TMP_SEQ: AtomicU64 = AtomicU64::new(0);

/// Serialize `val` as pretty JSON and atomically replace `path` without following symlinks.
pub fn write_json_atomic<T: serde::Serialize>(path: &Path, val: &T) -> std::io::Result<()> {
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .ok_or_else(|| {
            std::io::Error::new(std::io::ErrorKind::InvalidInput, "missing parent directory")
        })?;
    fs::create_dir_all(parent)?;
    // Refuse replacing a symlink target directly in state directories so redirects can't
    // trick atomic writes into overwriting unrelated files.
    if let Ok(meta) = fs::symlink_metadata(path)
        && meta.file_type().is_symlink()
    {
        return Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            format!("refusing to write JSON over symlink: {}", path.display()),
        ));
    }
    let seq = JSON_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let fname = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("state.json");
    let tmp = parent.join(format!(".{fname}.tmp-{}-{seq}", std::process::id()));
    let bytes = serde_json::to_vec_pretty(val).map_err(std::io::Error::other)?;
    let write_res = (|| -> std::io::Result<()> {
        let mut opts = fs::OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let mut f = opts.open(&tmp)?;
        f.write_all(&bytes)?;
        f.sync_all()?;
        Ok(())
    })();
    if let Err(err) = write_res {
        let _ = fs::remove_file(&tmp);
        return Err(err);
    }
    if let Err(err) = fs::rename(&tmp, path) {
        let _ = fs::remove_file(&tmp);
        return Err(err);
    }
    // Best-effort parent directory fsync ensures the rename entry survives power loss on POSIX.
    #[cfg(unix)]
    if let Ok(dir) = fs::File::open(parent) {
        let _ = dir.sync_all();
    }
    Ok(())
}
