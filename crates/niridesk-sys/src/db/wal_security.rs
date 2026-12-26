//! Filesystem permission and symlink-rejection guards for SQLite WAL stores and external blobs.
//!
//! - **What this file owns**:
//!   - Ensuring the DB parent directory is a real, non-symlink directory owned by the effective
//!     UID with mode `0o700`.
//!   - Rejecting symlinks, non-regular files, and foreign-owned files on the main DB and its
//!     `-wal`, `-shm`, and `-journal` sidecars.
//!   - Opening SQLite with `SQLITE_OPEN_NOFOLLOW` and without `SQLITE_OPEN_URI`, and enforcing
//!     `0o600` file permissions via fd `fchmod` (`set_permissions`).
//! - **Does NOT touch**: Schema DDL (`schema_migrations.rs`) or query/repo logic.
//! - **Safety invariants**: Fails closed on symlinks (`ELOOP`), non-regular files, and foreign
//!   ownership; uses `OsString` concatenation so non-UTF-8 paths never lose bytes.

use std::ffi::OsString;
use std::fs::{self, OpenOptions};
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

use rusqlite::{Connection, OpenFlags};

use super::{StoreError, invalid_input};

const WAL_SIDECAR_SUFFIXES: [&str; 3] = ["-wal", "-shm", "-journal"];

/// Append a raw byte suffix (e.g. `"-wal"`, `".pre-phase0.bak"`) without lossy UTF-8 conversion.
pub(super) fn append_path_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut os: OsString = path.as_os_str().to_os_string();
    os.push(suffix);
    PathBuf::from(os)
}

/// Reject empty paths, directory paths ending in `/`, or embedded NUL bytes.
fn validate_db_path_syntax(db_path: &Path) -> Result<(), StoreError> {
    let raw = db_path.as_os_str().as_bytes();
    if raw.is_empty() || raw.contains(&0) || raw.ends_with(b"/") {
        return Err(invalid_input("invalid SQLite database path"));
    }
    Ok(())
}

/// Reject symlinks, non-regular files, or files owned by a different UID (if the path exists).
fn reject_symlink_non_regular_or_foreign(path: &Path, euid: u32) -> Result<(), StoreError> {
    match fs::symlink_metadata(path) {
        Ok(meta) => {
            if meta.file_type().is_symlink() || !meta.is_file() {
                return Err(StoreError::Io(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    format!("refusing symlink or non-regular file at {}", path.display()),
                )));
            }
            if meta.uid() != euid {
                return Err(StoreError::Io(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    format!(
                        "SQLite file {} is owned by uid {} (expected {})",
                        path.display(),
                        meta.uid(),
                        euid
                    ),
                )));
            }
            Ok(())
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(StoreError::Io(err)),
    }
}

/// Validate parent directory (`0o700`, non-symlink, owned by euid), verify DB & WAL sidecars
/// are not symlinks/non-regular/foreign-owned, and atomically create/tighten `db_path` to `0o600`.
pub(super) fn prepare_wal_db_path(db_path: &Path) -> Result<(), StoreError> {
    validate_db_path_syntax(db_path)?;
    if let Some(parent) = db_path.parent()
        && !parent.as_os_str().is_empty()
    {
        crate::fs_safe::ensure_owned_private_dir(parent)?;
    }

    let euid = crate::fs_safe::effective_uid();
    reject_symlink_non_regular_or_foreign(db_path, euid)?;
    for suffix in WAL_SIDECAR_SUFFIXES {
        let sidecar = append_path_suffix(db_path, suffix);
        reject_symlink_non_regular_or_foreign(&sidecar, euid)?;
    }

    // Open/create with O_NOFOLLOW and 0o600 from birth so there is no world-readable window.
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(db_path)
        .map_err(|err| {
            if err.raw_os_error() == Some(libc::ELOOP) {
                StoreError::Io(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    format!("refusing symlink at {}", db_path.display()),
                ))
            } else {
                StoreError::Io(err)
            }
        })?;
    let meta = file.metadata()?;
    if !meta.is_file() || meta.uid() != euid {
        return Err(StoreError::Io(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!("refusing unsafe SQLite file at {}", db_path.display()),
        )));
    }
    if (meta.permissions().mode() & 0o077) != 0 {
        file.set_permissions(fs::Permissions::from_mode(0o600))?;
    }
    Ok(())
}

/// Open a SQLite connection with `SQLITE_OPEN_NOFOLLOW` and without `SQLITE_OPEN_URI` so
/// filenames containing `?` or `file:` are never parsed as URIs or followed through symlinks.
pub(super) fn open_sqlite_wal_connection(db_path: &Path) -> Result<Connection, StoreError> {
    let flags = OpenFlags::SQLITE_OPEN_READ_WRITE
        | OpenFlags::SQLITE_OPEN_CREATE
        | OpenFlags::SQLITE_OPEN_NO_MUTEX
        | OpenFlags::SQLITE_OPEN_NOFOLLOW;
    Ok(Connection::open_with_flags(db_path, flags)?)
}

fn tighten_single_file_mode_0600(path: &Path, euid: u32) -> Result<(), StoreError> {
    let file = match OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
    {
        Ok(f) => f,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(err) if err.raw_os_error() == Some(libc::ELOOP) => {
            return Err(StoreError::Io(io::Error::new(
                io::ErrorKind::PermissionDenied,
                format!("refusing symlink at {}", path.display()),
            )));
        }
        Err(err) => return Err(StoreError::Io(err)),
    };
    let meta = file.metadata()?;
    if !meta.is_file() || meta.uid() != euid {
        return Err(StoreError::Io(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!("refusing unsafe SQLite sidecar at {}", path.display()),
        )));
    }
    if (meta.permissions().mode() & 0o077) != 0 {
        file.set_permissions(fs::Permissions::from_mode(0o600))?;
    }
    Ok(())
}

/// Enforce `0o600` mode and non-symlink ownership on `db_path` and any present WAL sidecars.
pub(super) fn tighten_wal_file_modes(db_path: &Path) -> Result<(), StoreError> {
    let euid = crate::fs_safe::effective_uid();
    tighten_single_file_mode_0600(db_path, euid)?;
    for suffix in WAL_SIDECAR_SUFFIXES {
        tighten_single_file_mode_0600(&append_path_suffix(db_path, suffix), euid)?;
    }
    Ok(())
}

/// If `dir` exists (including as a symlink), enforce that it is a real, owned `0o700` directory.
pub(super) fn ensure_blob_dir_private_if_exists(dir: &Path) -> Result<bool, StoreError> {
    match fs::symlink_metadata(dir) {
        Ok(_) => {
            crate::fs_safe::ensure_owned_private_dir(dir)?;
            Ok(true)
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(err) => Err(StoreError::Io(err)),
    }
}

/// Return `true` only when `target` is a regular non-symlink file owned by euid with mode
/// restricted to owner (`& 0o077 == 0`) and exact `expected_len`.
pub(super) fn is_owned_private_blob(target: &Path, expected_len: u64) -> bool {
    let euid = crate::fs_safe::effective_uid();
    fs::symlink_metadata(target).is_ok_and(|meta| {
        !meta.file_type().is_symlink()
            && meta.is_file()
            && meta.uid() == euid
            && (meta.permissions().mode() & 0o077) == 0
            && meta.len() == expected_len
    })
}
