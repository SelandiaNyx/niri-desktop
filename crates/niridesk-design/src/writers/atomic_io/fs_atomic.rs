//! Zero-TOCTOU non-symlink file reader, ancestor symlink guard, and crash-safe atomic writer
//! (`O_CREAT | O_EXCL | O_NOFOLLOW` + `sync_all` + `rename`) for `writers::atomic_io`.

use std::fs::{self, OpenOptions};
use std::io::{self, Read, Write};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use super::DesignWriteError;

/// Monotonic per-process sequence ensuring concurrent theme writes never collide on `.tmp-*` paths.
static ATOMIC_TMP_SEQ: AtomicU64 = AtomicU64::new(0);

/// Safety ceiling for managed theme and cross-app config files read for merging/rollback (2 MiB).
pub(crate) const MAX_THEME_FILE_BYTES: usize = 2 * 1024 * 1024;

/// Standard Linux `NAME_MAX` (bytes) used to bound `.{stem}.tmp-{pid}-{seq}` temp filenames.
const MAX_TMP_FILENAME_BYTES: usize = 255;

/// Truncate `s` to at most `max_bytes` bytes without splitting a multi-byte UTF-8 code point.
fn truncate_utf8_bytes(s: &str, max_bytes: usize) -> &str {
    if s.len() <= max_bytes {
        return s;
    }
    let mut end = max_bytes;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

/// Read raw bytes from an existing regular file without following symlinks or blocking on FIFOs.
///
/// Opens once with `O_NOFOLLOW | O_NONBLOCK` and verifies `fstat` on the open descriptor so there
/// is zero TOCTOU window between metadata checks and reading. Returns `Ok(None)` if absent or
/// non-regular (e.g. directory/FIFO).
pub(crate) fn read_existing_non_symlink_bytes(
    path: &Path,
) -> Result<Option<Vec<u8>>, DesignWriteError> {
    let file = match OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
    {
        Ok(f) => f,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(err) if err.raw_os_error() == Some(libc::ELOOP) => {
            return Err(DesignWriteError::SymlinkRejected(path.to_path_buf()));
        }
        Err(source) => {
            return Err(DesignWriteError::Io {
                path: path.to_path_buf(),
                source,
            });
        }
    };

    let meta = file.metadata().map_err(|source| DesignWriteError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    if !meta.is_file() {
        return Ok(None);
    }
    if meta.len() > MAX_THEME_FILE_BYTES as u64 {
        return Err(DesignWriteError::Io {
            path: path.to_path_buf(),
            source: io::Error::new(
                io::ErrorKind::InvalidData,
                format!("theme file exceeds {MAX_THEME_FILE_BYTES} byte safety limit"),
            ),
        });
    }

    let cap = usize::try_from(meta.len())
        .unwrap_or(MAX_THEME_FILE_BYTES)
        .min(64 * 1024);
    let mut buf = Vec::with_capacity(cap);
    file.take((MAX_THEME_FILE_BYTES as u64).saturating_add(1))
        .read_to_end(&mut buf)
        .map_err(|source| DesignWriteError::Io {
            path: path.to_path_buf(),
            source,
        })?;
    if buf.len() > MAX_THEME_FILE_BYTES {
        return Err(DesignWriteError::Io {
            path: path.to_path_buf(),
            source: io::Error::new(
                io::ErrorKind::InvalidData,
                format!("theme file exceeds {MAX_THEME_FILE_BYTES} byte safety limit"),
            ),
        });
    }
    Ok(Some(buf))
}

/// Read an existing regular UTF-8 file without following symlinks; returns `Ok(None)` if absent.
pub(crate) fn read_existing_non_symlink(path: &Path) -> Result<Option<String>, DesignWriteError> {
    let Some(bytes) = read_existing_non_symlink_bytes(path)? else {
        return Ok(None);
    };
    String::from_utf8(bytes)
        .map(Some)
        .map_err(|err| DesignWriteError::Io {
            path: path.to_path_buf(),
            source: io::Error::new(io::ErrorKind::InvalidData, err),
        })
}

/// Reject writing if `path` itself or its immediate parent directory is a symbolic link, OR if
/// any higher ancestor directory is a symbolic link NOT owned by the current effective UID.
pub(crate) fn reject_if_symlink_target(path: &Path) -> Result<(), DesignWriteError> {
    if let Ok(meta) = fs::symlink_metadata(path)
        && meta.file_type().is_symlink()
    {
        return Err(DesignWriteError::SymlinkRejected(path.to_path_buf()));
    }
    let parent = path.parent().ok_or_else(|| DesignWriteError::Io {
        path: path.to_path_buf(),
        source: io::Error::new(io::ErrorKind::InvalidInput, "missing parent directory"),
    })?;
    if let Ok(pmeta) = fs::symlink_metadata(parent)
        && pmeta.file_type().is_symlink()
    {
        return Err(DesignWriteError::SymlinkRejected(parent.to_path_buf()));
    }
    let current_uid = fs::metadata("/proc/self").ok().map(|m| m.uid());
    let mut cursor = parent;
    while let Some(next) = cursor.parent() {
        if next == cursor || next.as_os_str().is_empty() {
            break;
        }
        cursor = next;
        if let Ok(ameta) = fs::symlink_metadata(cursor)
            && ameta.file_type().is_symlink()
            && current_uid.is_none_or(|uid| ameta.uid() != uid)
        {
            return Err(DesignWriteError::SymlinkRejected(cursor.to_path_buf()));
        }
    }
    Ok(())
}

/// Atomically write UTF-8 `content` to `path` via exclusive temp file (`O_CREAT|O_EXCL`) +
/// file `fsync` + `rename` + best-effort parent directory `fsync`.
pub(crate) fn atomic_write_text(path: &Path, content: &str) -> Result<(), DesignWriteError> {
    reject_if_symlink_target(path)?;
    let parent = path.parent().ok_or_else(|| DesignWriteError::Io {
        path: path.to_path_buf(),
        source: io::Error::new(io::ErrorKind::InvalidInput, "missing parent directory"),
    })?;
    fs::create_dir_all(parent).map_err(|source| DesignWriteError::Io {
        path: parent.to_path_buf(),
        source,
    })?;
    reject_if_symlink_target(path)?;

    // Preserve an existing regular file's Unix mode (`mode & 0o777`) instead of widening to 0o644.
    let existing_mode = fs::symlink_metadata(path)
        .ok()
        .filter(|m| m.file_type().is_file())
        .map(|m| m.mode() & 0o777);
    let create_mode = existing_mode.unwrap_or(0o644);

    let stem = path.file_name().and_then(|n| n.to_str()).unwrap_or("theme");
    let pid = std::process::id();
    let mut tmp_path = PathBuf::new();
    let mut file_opt = None;
    let mut last_err = None;
    for _ in 0..32 {
        let seq = ATOMIC_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let suffix = format!(".tmp-{pid}-{seq}");
        let max_stem_bytes = MAX_TMP_FILENAME_BYTES.saturating_sub(1 + suffix.len());
        let short_stem = truncate_utf8_bytes(stem, max_stem_bytes);
        let candidate = parent.join(format!(".{short_stem}{suffix}"));
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(create_mode)
            .custom_flags(libc::O_NOFOLLOW)
            .open(&candidate)
        {
            Ok(f) => {
                tmp_path = candidate;
                file_opt = Some(f);
                break;
            }
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {
                last_err = Some(err);
            }
            Err(source) => {
                return Err(DesignWriteError::Io {
                    path: candidate,
                    source,
                });
            }
        }
    }
    let Some(mut file) = file_opt else {
        return Err(DesignWriteError::Io {
            path: parent.to_path_buf(),
            source: last_err.unwrap_or_else(|| {
                io::Error::new(io::ErrorKind::AlreadyExists, "failed to allocate temp file")
            }),
        });
    };

    let write_res = (|| -> io::Result<()> {
        file.write_all(content.as_bytes())?;
        // Re-apply via `fchmod` so process umask cannot drop bits from an existing file's mode.
        if let Some(mode) = existing_mode {
            file.set_permissions(fs::Permissions::from_mode(mode))?;
        }
        file.sync_all()?;
        Ok(())
    })();
    drop(file);
    if let Err(source) = write_res {
        let _ = fs::remove_file(&tmp_path);
        return Err(DesignWriteError::Io {
            path: tmp_path,
            source,
        });
    }
    if let Err(source) = fs::rename(&tmp_path, path) {
        let _ = fs::remove_file(&tmp_path);
        return Err(DesignWriteError::Io {
            path: path.to_path_buf(),
            source,
        });
    }
    if let Ok(dir) = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_DIRECTORY | libc::O_NONBLOCK)
        .open(parent)
    {
        let _ = dir.sync_all();
    }
    Ok(())
}
