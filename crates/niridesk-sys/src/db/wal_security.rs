//! Filesystem permission and symlink-rejection guards for SQLite WAL stores and external blobs.
//!
//! - **What this file owns**:
//!   - Ensuring the DB parent directory is a real, non-symlink directory owned by the effective
//!     UID with mode `0o700`.
//!   - Rejecting symlinks, non-regular files, and foreign-owned files on the main DB and its
//!     `-wal`, `-shm`, and `-journal` sidecars.
//!   - Opening SQLite with `SQLITE_OPEN_NOFOLLOW` and without `SQLITE_OPEN_URI`, and enforcing
//!     `0o600` file permissions on a pinned O_PATH inode without dropping POSIX locks.
//! - **Does NOT touch**: Schema DDL (`schema_migrations.rs`) or query/repo logic.
//! - **Safety invariants**: Fails closed on symlinks (`ELOOP`), non-regular files, and foreign
//!   ownership; uses `OsString` concatenation so non-UTF-8 paths never lose bytes.

use std::ffi::OsString;
use std::fs::{self, OpenOptions};
use std::io;
use std::os::fd::AsRawFd;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

use rusqlite::{Connection, OpenFlags, ffi};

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
    if !db_path.is_absolute() || raw.is_empty() || raw.contains(&0) || raw.ends_with(b"/") {
        return Err(invalid_input("invalid SQLite database path"));
    }
    Ok(())
}

fn unsafe_file() -> StoreError {
    io::Error::new(
        io::ErrorKind::PermissionDenied,
        "unsafe SQLite file or sidecar",
    )
    .into()
}

fn valid(meta: &fs::Metadata, euid: u32) -> bool {
    meta.is_file() && meta.uid() == euid && meta.nlink() == 1
}

/// SQLite keeps POSIX locks on both the main file and the shared memory
/// index. On Linux, closing *any* normal descriptor for either inode releases
/// the process's locks, even on a different thread. O_PATH skips POSIX lock
/// removal in filp_flush. Never use File::open, read, or copy on a live DB.
/// See sqlite.org/howtocorrupt.html, section 2.2, and Linux fs/open.c.
fn private_file(path: &Path, euid: u32) -> Result<Option<(u64, u64)>, StoreError> {
    let pin = match OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_PATH | libc::O_NOFOLLOW)
        .open(path)
    {
        Ok(file) => file,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(StoreError::Io(err)),
    };
    let meta = pin.metadata()?;
    // With O_PATH | O_NOFOLLOW a final link becomes a handle to the link
    // itself. Reject its type, along with hard links and special files.
    if !valid(&meta, euid) || meta.mode() & 0o600 != 0o600 {
        return Err(unsafe_file());
    }
    if meta.mode() & 0o7777 != 0o600 {
        // chmod via a pinned procfs reference works even on kernels without
        // fchmodat2(AT_EMPTY_PATH). The descriptor stays alive through the
        // identity check. If procfs is unavailable, never chmod by live name.
        let fixed = format!("/proc/self/fd/{}", pin.as_raw_fd());
        let target = fs::metadata(&fixed)?;
        if (target.dev(), target.ino()) != (meta.dev(), meta.ino()) {
            return Err(unsafe_file());
        }
        fs::set_permissions(&fixed, fs::Permissions::from_mode(0o600))?;
    }
    let current = fs::symlink_metadata(path)?;
    if !valid(&current, euid)
        || current.mode() & 0o7777 != 0o600
        || (current.dev(), current.ino()) != (meta.dev(), meta.ino())
    {
        return Err(unsafe_file());
    }
    Ok(Some((meta.dev(), meta.ino())))
}

fn check_sidecars(db_path: &Path, euid: u32) -> Result<bool, StoreError> {
    let mut present = false;
    for suffix in WAL_SIDECAR_SUFFIXES {
        present |= private_file(&append_path_suffix(db_path, suffix), euid)?.is_some();
    }
    Ok(present)
}

/// Publish a fully closed empty inode, so a competing initializer can never
/// lose its locks to a late close of our creator descriptor. Refuse orphaned
/// journals instead of pairing them with a brand-new database.
pub(super) fn prepare_wal_db_path(db_path: &Path) -> Result<(u64, u64), StoreError> {
    validate_db_path_syntax(db_path)?;
    let parent = db_path.parent().ok_or_else(unsafe_file)?;
    let name = db_path.file_name().ok_or_else(unsafe_file)?;
    crate::fs_safe::ensure_owned_private_dir(parent)?;
    let euid = crate::fs_safe::effective_uid();
    let dir = crate::fs_safe::transaction::Directory::open(parent, euid)?;
    dir.require_private()?;
    let current = private_file(db_path, euid)?;
    let has_sidecars = check_sidecars(db_path, euid)?;
    if current.is_none() && !has_sidecars {
        match dir.create_private(name, &[]) {
            Ok(()) => (),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => (),
            Err(e) => return Err(e.into()),
        }
    }
    dir.verify()?;
    let identity = private_file(db_path, euid)?.ok_or_else(unsafe_file)?;
    if current.is_some_and(|seen| seen != identity) {
        return Err(unsafe_file());
    }
    Ok(identity)
}

/// Check both the pathname and SQLite's actual file descriptor. Matching
/// two path stats alone misses a swap that starts and ends during open.
/// No extra read descriptor is created. The supported Unix VFS implements
/// HAS_MOVED by comparing the connection's inode against the linked name.
pub(super) fn verify_connection(
    conn: &Connection,
    path: Option<&Path>,
    expected: Option<(u64, u64)>,
) -> Result<(), StoreError> {
    let Some(path) = path else {
        return Ok(());
    };
    let changed = || StoreError::Io(io::ErrorKind::AlreadyExists.into());
    let meta = fs::symlink_metadata(path).map_err(|_| changed())?;
    if !valid(&meta, crate::fs_safe::effective_uid())
        || meta.mode() & 0o7777 != 0o600
        || expected != Some((meta.dev(), meta.ino()))
    {
        return Err(changed());
    }
    let mut moved: std::ffi::c_int = 1;
    // SAFETY: this live, thread-confined rusqlite connection owns the handle.
    // The static schema string is NUL-terminated. HAS_MOVED writes one
    // c_int synchronously and never retains either pointer after return.
    let result = unsafe {
        ffi::sqlite3_file_control(
            conn.handle(),
            c"main".as_ptr(),
            ffi::SQLITE_FCNTL_HAS_MOVED,
            std::ptr::from_mut(&mut moved).cast(),
        )
    };
    if result != ffi::SQLITE_OK || moved != 0 {
        return Err(changed());
    }
    Ok(())
}

/// NOFOLLOW rejects linked ancestors as well. URI syntax is disabled and
/// removing the prepared file cannot silently produce a second database.
pub(super) fn open_sqlite_wal_connection(db_path: &Path) -> Result<Connection, StoreError> {
    let flags = OpenFlags::SQLITE_OPEN_READ_WRITE
        | OpenFlags::SQLITE_OPEN_NO_MUTEX
        | OpenFlags::SQLITE_OPEN_NOFOLLOW;
    Ok(Connection::open_with_flags(db_path, flags)?)
}

pub(super) fn tighten_wal_file_modes(db_path: &Path) -> Result<(), StoreError> {
    let euid = crate::fs_safe::effective_uid();
    private_file(db_path, euid)?.ok_or_else(unsafe_file)?;
    check_sidecars(db_path, euid)?;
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
