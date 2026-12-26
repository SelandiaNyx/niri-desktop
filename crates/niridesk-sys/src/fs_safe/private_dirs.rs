//! UID-private `0o700` directory creation and safe XDG runtime/temp fallback resolution.
//!
//! - **What this file owns**:
//!   - `ensure_owned_private_dir()` ensuring a non-symlink directory owned by effective UID with
//!     mode `0o700` (tightening group/other bits if widened).
//!   - `private_runtime_or_temp_dir()` preferring valid owned `$XDG_RUNTIME_DIR/niridesk`, else
//!     `temp_dir()/niridesk-uid-<euid>`, rejecting `..` and NUL in subdirs.
//!   - `resolve_xdg_dir_private_fallback()` for backward-compatible `PathBuf`-returning callers.
//! - **Explicitly does NOT touch**: `getpwuid_r` lookups (`identity.rs`) or file content I/O (`io.rs`).
//! - **Safety & fault-isolation invariants**: Fails closed on symlinks, non-directories, and
//!   foreign-owned roots so multi-user `/tmp` hijacks cannot redirect private staging directories.

use std::env;
use std::fs;
use std::io;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

use super::identity::{effective_uid, resolve_xdg_dir_strict};

/// Ensure `dir` exists as a real non-symlink directory owned by the effective UID with mode `0o700`.
pub fn ensure_owned_private_dir(dir: &Path) -> io::Result<()> {
    let euid = effective_uid();
    for _ in 0..8 {
        match fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(dir)
        {
            Ok(file) => {
                // Verify ownership/type and tighten permissions via `fstat`/`fchmod` on the open
                // descriptor so there is zero symlink-swap TOCTOU window.
                let meta = file.metadata()?;
                if !meta.is_dir() {
                    return Err(io::Error::new(
                        io::ErrorKind::PermissionDenied,
                        format!("refusing non-directory at {}", dir.display()),
                    ));
                }
                if meta.uid() != euid {
                    return Err(io::Error::new(
                        io::ErrorKind::PermissionDenied,
                        format!(
                            "directory {} is owned by uid {} (expected {})",
                            dir.display(),
                            meta.uid(),
                            euid
                        ),
                    ));
                }
                if (meta.permissions().mode() & 0o077) != 0 {
                    file.set_permissions(fs::Permissions::from_mode(0o700))?;
                }
                return Ok(());
            }
            Err(err) if matches!(err.raw_os_error(), Some(libc::ELOOP | libc::ENOTDIR)) => {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    format!("refusing non-directory or symlink at {}", dir.display()),
                ));
            }
            Err(err) if err.kind() == io::ErrorKind::NotFound => {
                if let Some(parent) = dir.parent()
                    && !parent.as_os_str().is_empty()
                    && !parent.exists()
                {
                    fs::DirBuilder::new()
                        .recursive(true)
                        .mode(0o700)
                        .create(parent)?;
                }
                match fs::DirBuilder::new().mode(0o700).create(dir) {
                    Ok(()) => return Ok(()),
                    Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                    Err(e) => return Err(e),
                }
            }
            Err(err) => return Err(err),
        }
    }
    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        format!("directory contention while securing {}", dir.display()),
    ))
}

/// Return a UID-private `0o700` base directory for temporary staging/fallback paths:
/// prefers valid owned `$XDG_RUNTIME_DIR/niridesk`, otherwise `temp_dir()/niridesk-uid-<euid>`.
/// Rejects symlinks or foreign-owned directories so multi-user `/tmp` hijacks fail closed.
pub fn private_runtime_or_temp_dir(subdir: &str) -> io::Result<PathBuf> {
    let euid = effective_uid();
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
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid private temp subdir",
        ));
    }
    let target = root.join(clean_sub);
    ensure_owned_private_dir(&target)?;
    Ok(target)
}

/// Backward-compatible XDG directory resolver for `PathBuf`-returning APIs:
/// resolves `$<env_key>` -> `$HOME/<home_rel>` -> `getpwuid_r.pw_dir/<home_rel>`,
/// and only as a last resort uses a UID-private `0o700` directory (`niridesk-uid-<euid>/<fallback_sub>`).
pub fn resolve_xdg_dir_private_fallback(
    env_key: &str,
    home_rel: &str,
    fallback_subdir: &str,
) -> PathBuf {
    if let Ok(path) = resolve_xdg_dir_strict(env_key, home_rel) {
        return path;
    }
    if let Ok(priv_dir) = private_runtime_or_temp_dir(fallback_subdir) {
        return priv_dir;
    }
    // Extreme edge case where both passwd and temp dir failed: still scope by euid, never bare `/tmp`.
    PathBuf::from(format!(
        "/run/user/{}/niridesk/{fallback_subdir}",
        effective_uid()
    ))
}
