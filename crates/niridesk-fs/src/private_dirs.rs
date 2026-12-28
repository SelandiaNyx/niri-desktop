//! UID-private `0o700` directory creation and safe XDG runtime/temp fallback resolution.
//!
//! - **What this file owns**:
//!   - `ensure_owned_private_dir()` ensuring a non-symlink directory owned by effective UID with
//!     mode `0o700` (tightening group/other bits if widened).
//!   - `private_runtime_or_temp_dir()` preferring valid owned `$XDG_RUNTIME_DIR/niridesk`, else
//!     an owned per-user runtime or cache directory. Rejects `..` and NUL in subdirs.
//!   - `resolve_xdg_dir_private_fallback()` for backward-compatible `PathBuf`-returning callers.
//! - **Explicitly does NOT touch**: `getpwuid_r` lookups (`identity.rs`) or file content I/O (`io.rs`).
//! - **Safety & fault-isolation invariants**: Fails closed on symlinks, non-directories, and
//!   foreign-owned roots so multi-user `/tmp` hijacks cannot redirect private staging directories.

use std::env;
use std::fs;
use std::io;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

use super::identity::{effective_uid, resolve_home_dir_trusted, resolve_xdg_dir_strict};
use super::sockets::{is_safe_base_dir, is_safe_nested_socket_dir};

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

/// Prefer an owned runtime directory, then a private per-user cache. Never
/// create predictable directories under a system-wide temporary root.
fn private_staging_root() -> io::Result<PathBuf> {
    let uid = effective_uid();
    let runtime = env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from);
    let run_user = PathBuf::from(format!("/run/user/{uid}"));
    if let Some(base) = runtime
        .into_iter()
        .chain([run_user])
        .find(|p| is_safe_base_dir(p, uid, true))
    {
        return Ok(base.join("niridesk"));
    }
    // Never chmod shared XDG roots or user-owned directories such as ~/.cache.
    // Only the application-specific staging directory is made private.
    if let Some(cache) = env::var_os("XDG_CACHE_HOME").map(PathBuf::from)
        && is_safe_nested_socket_dir(&cache, &["niridesk", "runtime"], uid)
    {
        return Ok(cache.join("niridesk/runtime"));
    }
    let home = resolve_home_dir_trusted()?;
    if is_safe_nested_socket_dir(&home, &[".cache", "niridesk", "runtime"], uid) {
        return Ok(home.join(".cache/niridesk/runtime"));
    }
    Err(io::Error::new(
        io::ErrorKind::PermissionDenied,
        "no safe private staging root",
    ))
}

/// The historical function name remains available for all existing callers.
pub fn private_runtime_or_temp_dir(subdir: &str) -> io::Result<PathBuf> {
    let clean_sub = subdir.trim_matches('/');
    if clean_sub.contains("..") || clean_sub.bytes().any(|b| b.is_ascii_control()) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid private subdir",
        ));
    }
    let mut target = private_staging_root()?;
    ensure_owned_private_dir(&target)?;
    for part in Path::new(clean_sub).components() {
        let std::path::Component::Normal(name) = part else {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid private component",
            ));
        };
        // Check every intermediate directory. O_NOFOLLOW on just the final
        // component would still allow a pre-existing parent symlink to redirect us.
        target.push(name);
        ensure_owned_private_dir(&target)?;
    }
    Ok(target)
}

/// Backward-compatible XDG directory resolver for `PathBuf`-returning APIs:
/// resolves `$<env_key>` -> `$HOME/<home_rel>` -> `getpwuid_r.pw_dir/<home_rel>`,
/// and only as a last resort uses a UID-private `0o700` directory under the runtime or user cache root.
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
    // Keep the fallback beneath the canonical UID directory even with a malformed suffix.
    let fallback_subdir = if fallback_subdir.contains("..")
        || fallback_subdir.bytes().any(|b| b.is_ascii_control())
    {
        "fallback"
    } else {
        fallback_subdir.trim_matches('/')
    };
    PathBuf::from(format!(
        "/run/user/{}/niridesk/{fallback_subdir}",
        effective_uid()
    ))
}
