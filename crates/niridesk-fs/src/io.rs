//! Strict POSIX atomic file writes and TOCTOU-free bounded file reads.
//!
//! - **What this file owns**:
//!   - `atomic_write_bytes_strict()`: unique sibling temp file created with
//!     `O_CREAT | O_EXCL | O_NOFOLLOW` and explicit mode (`fchmod` via `set_permissions`),
//!     `sync_all()`, atomic `rename()`, optional symlink target rejection, and best-effort
//!     parent directory `sync_all()`.
//!   - `read_bytes_bounded_strict()` and `read_string_bounded_strict()`: single-open
//!     `O_NONBLOCK | (O_NOFOLLOW)` with fd `fstat` regular-file verification and strict byte ceiling.
//! - **Explicitly does NOT touch**: Identity lookup (`identity.rs`), private directory allocation
//!   (`private_dirs.rs`), or image header inspection (`magic.rs`).
//! - **Safety & fault-isolation invariants**: Eliminates TOCTOU windows between metadata checks
//!   and I/O, never blocks on FIFOs/devices, and cleans up temporary sibling files on any write
//!   or rename failure.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

/// Atomically write `bytes` to `target` with explicit POSIX `mode`:
/// - Creates a unique temp sibling with `O_CREAT | O_EXCL | O_NOFOLLOW` and `mode` (no TOCTOU window
///   where secrets sit world-readable under default umask before `chmod`).
/// - Flushes file bytes with `sync_all()` before rename.
/// - Optionally rejects symlink targets (`reject_symlink_target = true`).
/// - Best-effort `sync_all()` on the parent directory for crash durability.
pub fn atomic_write_bytes_strict(
    target: &Path,
    bytes: &[u8],
    mode: u32,
    reject_symlink_target: bool,
) -> io::Result<()> {
    atomic_write_after_check(target, bytes, mode, reject_symlink_target, false, || Ok(()))
}

/// Run the caller's final content check *after* flushing a unique sibling.
/// For new files, NOREPLACE also protects against a competing creator between
/// the check and the rename. Updating existing files still requires a shared
/// directory lock for cooperating writers. POSIX has no compare-by-bytes rename.
pub fn atomic_write_after_check(
    target: &Path,
    bytes: &[u8],
    mode: u32,
    reject_symlink_target: bool,
    create_only: bool,
    check: impl FnOnce() -> io::Result<()>,
) -> io::Result<()> {
    static TMP_SEQ: AtomicU64 = AtomicU64::new(1);

    if reject_symlink_target
        && let Ok(meta) = fs::symlink_metadata(target)
        && meta.file_type().is_symlink()
    {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!("refusing atomic write over symlink {}", target.display()),
        ));
    }

    let parent = target
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    // A private file must not disclose its directory structure through the
    // caller's umask. Existing parent permissions are left completely alone.
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(parent)?;

    let pid = std::process::id();
    let base_name = target
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("file");

    for _ in 0..32 {
        let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let tmp = parent.join(format!(".{base_name}.niridesk-tmp-{pid}-{nanos}-{seq}"));
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(mode)
            .custom_flags(libc::O_NOFOLLOW)
            .open(&tmp)
        {
            Ok(mut file) => {
                // Apply explicit mode via fchmod in case process umask masked bits away on non-0600 modes.
                if let Err(err) = file
                    .set_permissions(fs::Permissions::from_mode(mode))
                    .and_then(|()| file.write_all(bytes))
                    .and_then(|()| file.sync_all())
                {
                    let _ = fs::remove_file(&tmp);
                    return Err(err);
                }
                drop(file);
                let publish = check().and_then(|()| {
                    if create_only {
                        use rustix::fs::{CWD, RenameFlags, renameat_with};
                        renameat_with(CWD, &tmp, CWD, target, RenameFlags::NOREPLACE)
                            .map_err(Into::into)
                    } else {
                        if reject_symlink_target && target.is_symlink() {
                            return Err(io::Error::new(
                                io::ErrorKind::PermissionDenied,
                                "refusing replaced symlink",
                            ));
                        }
                        fs::rename(&tmp, target)
                    }
                });
                if let Err(err) = publish {
                    let _ = fs::remove_file(&tmp);
                    return Err(err);
                }
                // Best-effort directory fsync so the rename entry survives abrupt power loss.
                if let Ok(dir) = File::open(parent) {
                    let _ = dir.sync_all();
                }
                return Ok(());
            }
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(err) => return Err(err),
        }
    }

    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        "failed to allocate unique atomic temp file",
    ))
}

// Both readers pin the same descriptor before accepting type or length.
// The exact-size reader adds a second fstat after filling its caller's buffer.
fn open_bounded_regular(
    path: &Path,
    max_bytes: usize,
    reject_symlink: bool,
) -> io::Result<(File, fs::Metadata)> {
    let flags = libc::O_NONBLOCK | if reject_symlink { libc::O_NOFOLLOW } else { 0 };
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(flags)
        .open(path)
        .map_err(|err| {
            if reject_symlink && err.raw_os_error() == Some(libc::ELOOP) {
                io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    format!("refusing symlink at {}", path.display()),
                )
            } else {
                err
            }
        })?;

    let meta = file.metadata()?;
    if !meta.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!("refusing non-regular file at {}", path.display()),
        ));
    }
    if meta.len() > max_bytes as u64 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!(
                "file exceeds {max_bytes} byte safety limit: {}",
                path.display()
            ),
        ));
    }
    Ok((file, meta))
}

/// Fill a caller-owned fixed-size buffer without allocating intermediate
/// copies of sensitive material. Never follow a final link. The caller owns
/// cleanup (including partially filled buffers on errors) and checks the
/// returned descriptor identity against its previously accepted version.
pub fn read_exact_file_strict(path: &Path, buffer: &mut [u8]) -> io::Result<fs::Metadata> {
    let (mut file, before) = open_bounded_regular(path, buffer.len(), true)?;
    if before.len() != buffer.len() as u64 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "unexpected file size",
        ));
    }
    file.read_exact(buffer)?;
    let after = file.metadata()?;
    if before.len() != after.len() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "file size changed",
        ));
    }
    Ok(after)
}

/// Read up to `max_bytes` along with the open file descriptor's `fstat` metadata from a regular
/// file without blocking on FIFOs/devices or following symlinks (when `reject_symlink` is `true`).
///
/// Opens once with `O_NONBLOCK | (O_NOFOLLOW)` and inspects `file.metadata()` (`fstat`) on the
/// open descriptor so there is zero TOCTOU window between metadata checks, returned metadata,
/// and reading.
pub fn read_bytes_with_metadata_bounded_strict(
    path: &Path,
    max_bytes: usize,
    reject_symlink: bool,
) -> io::Result<(fs::Metadata, Vec<u8>)> {
    let (file, meta) = open_bounded_regular(path, max_bytes, reject_symlink)?;
    let initial_cap = usize::try_from(meta.len())
        .unwrap_or(max_bytes)
        .min(max_bytes)
        .min(64 * 1024);
    let mut buf = Vec::with_capacity(initial_cap);
    file.take((max_bytes as u64).saturating_add(1))
        .read_to_end(&mut buf)?;
    if buf.len() > max_bytes {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!(
                "file exceeded {max_bytes} byte safety limit while reading: {}",
                path.display()
            ),
        ));
    }
    Ok((meta, buf))
}

/// Read up to `max_bytes` from a regular file without blocking on FIFOs/devices or following
/// symlinks (when `reject_symlink` is `true`).
pub fn read_bytes_bounded_strict(
    path: &Path,
    max_bytes: usize,
    reject_symlink: bool,
) -> io::Result<Vec<u8>> {
    read_bytes_with_metadata_bounded_strict(path, max_bytes, reject_symlink).map(|(_, bytes)| bytes)
}

/// UTF-8 wrapper over [`read_bytes_with_metadata_bounded_strict`], returning `InvalidData` on
/// non-UTF-8 content while preserving the exact `fstat` metadata from the open descriptor.
pub fn read_string_with_metadata_bounded_strict(
    path: &Path,
    max_bytes: usize,
    reject_symlink: bool,
) -> io::Result<(fs::Metadata, String)> {
    let (meta, bytes) = read_bytes_with_metadata_bounded_strict(path, max_bytes, reject_symlink)?;
    let text =
        String::from_utf8(bytes).map_err(|err| io::Error::new(io::ErrorKind::InvalidData, err))?;
    Ok((meta, text))
}

/// UTF-8 wrapper over [`read_bytes_bounded_strict`], returning `InvalidData` on non-UTF-8 content.
pub fn read_string_bounded_strict(
    path: &Path,
    max_bytes: usize,
    reject_symlink: bool,
) -> io::Result<String> {
    let bytes = read_bytes_bounded_strict(path, max_bytes, reject_symlink)?;
    String::from_utf8(bytes).map_err(|err| io::Error::new(io::ErrorKind::InvalidData, err))
}
