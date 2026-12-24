//! Safe POSIX filesystem, trusted identity lookup, XDG resolution, atomic file writes, and
//! image magic-byte validation primitives shared across `niridesk-sys`.
//!
//! - **What this file owns**:
//!   - `getpwuid_r`-backed `current_username_trusted()` and `resolve_home_dir_trusted()` with
//!     `ERANGE` retry (never trusting `$USER` / `$LOGNAME` for privileged/PAM identity).
//!   - Strict XDG directory resolution (`resolve_xdg_dir_strict`, `resolve_xdg_dir_private_fallback`)
//!     that avoids world-writable shared `/tmp/*` fallbacks.
//!   - `atomic_write_bytes_strict()` (`O_NOFOLLOW`, `create_new(true)`, explicit mode, `sync_all`,
//!     rename, and parent-dir `sync_all`).
//!   - `read_bytes_bounded_strict()` and `read_string_bounded_strict()` (`O_NONBLOCK` + optional
//!     `O_NOFOLLOW` + fd `fstat` regular-file check + strict byte ceiling, zero TOCTOU window).
//!   - `ensure_owned_private_dir()` (`0o700`, non-symlink, UID-verified) and `private_temp_base()`.
//!   - `has_valid_image_magic()` for PNG, JPEG, and WebP header verification.
//! - **Explicitly does NOT touch**: Privilege elevation (`polkit.rs`), Niri IPC, D-Bus, or UI code.
//! - **Safety & fault-isolation invariants**: Rejects non-regular files and symlinks where
//!   configured, bounds `getpwuid_r` buffer growth at 1 MiB, and never silently widens file modes.

use std::env;
use std::ffi::CStr;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::ptr;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

const MAX_PASSWD_BUF_BYTES: usize = 1024 * 1024;
const INITIAL_PASSWD_BUF_BYTES: usize = 4096;

/// Resolved trusted POSIX passwd entry fields for the calling effective UID.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrustedPasswdInfo {
    pub username: String,
    pub home_dir: PathBuf,
}

/// Return the calling process's effective UID.
pub fn effective_uid() -> u32 {
    // SAFETY: `libc::geteuid()` is infallible and thread-safe.
    unsafe { libc::geteuid() }
}

/// Resolve the calling effective user's `(pw_name, pw_dir)` strictly via `getpwuid_r`
/// with POSIX `ERANGE` retry up to 1 MiB — never reading untrusted `$USER`/`$LOGNAME`.
pub fn lookup_effective_user_passwd() -> io::Result<TrustedPasswdInfo> {
    let uid = effective_uid();
    let mut buf_len = INITIAL_PASSWD_BUF_BYTES;

    loop {
        let mut pwd = libc::passwd {
            pw_name: ptr::null_mut(),
            pw_passwd: ptr::null_mut(),
            pw_uid: 0,
            pw_gid: 0,
            pw_gecos: ptr::null_mut(),
            pw_dir: ptr::null_mut(),
            pw_shell: ptr::null_mut(),
        };
        let mut result: *mut libc::passwd = ptr::null_mut();
        let mut buf = vec![0_u8; buf_len];

        // SAFETY: `pwd`, `buf`, and `result` are valid writable buffers owned by this frame.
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
            if buf_len >= MAX_PASSWD_BUF_BYTES {
                return Err(io::Error::new(
                    io::ErrorKind::OutOfMemory,
                    "getpwuid_r buffer exceeded 1 MiB limit",
                ));
            }
            buf_len = (buf_len * 2).min(MAX_PASSWD_BUF_BYTES);
            continue;
        }
        if rc != 0 {
            return Err(io::Error::from_raw_os_error(rc));
        }
        if result.is_null() || pwd.pw_name.is_null() || pwd.pw_dir.is_null() {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                format!("no passwd entry found for euid {uid}"),
            ));
        }

        // SAFETY: On `rc == 0` with non-null `result`, `pw_name` and `pw_dir` point to NUL-terminated
        // C strings inside `buf`.
        let username = unsafe { CStr::from_ptr(pwd.pw_name) }
            .to_string_lossy()
            .into_owned();
        // SAFETY: On `rc == 0` with non-null `result` and checked non-null `pw_dir`, `pwd.pw_dir`
        // points to a NUL-terminated C string inside `buf`.
        let home_bytes = unsafe { CStr::from_ptr(pwd.pw_dir) }.to_bytes();
        let home_dir = PathBuf::from(std::ffi::OsStr::from_bytes(home_bytes));

        if username.is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("empty pw_name for euid {uid}"),
            ));
        }
        return Ok(TrustedPasswdInfo { username, home_dir });
    }
}

/// Resolve the calling effective user's login name strictly from `getpwuid_r`.
pub fn current_username_trusted() -> io::Result<String> {
    lookup_effective_user_passwd().map(|info| info.username)
}

/// Resolve the user's home directory from absolute `$HOME`, falling back to `getpwuid_r`'s `pw_dir`.
/// Never falls back to world-writable `/tmp`.
pub fn resolve_home_dir_trusted() -> io::Result<PathBuf> {
    if let Some(home) = env::var_os("HOME").filter(|v| !v.is_empty()) {
        let p = PathBuf::from(home);
        if p.is_absolute() {
            return Ok(p);
        }
    }
    let info = lookup_effective_user_passwd()?;
    if info.home_dir.is_absolute() {
        Ok(info.home_dir)
    } else {
        Err(io::Error::new(
            io::ErrorKind::NotFound,
            "trusted passwd home directory is not absolute",
        ))
    }
}

/// Resolve an XDG base directory strictly: absolute `$<env_key>`, else `<trusted_home>/<home_rel>`.
/// Returns `Err` instead of falling back to shared `/tmp`.
pub fn resolve_xdg_dir_strict(env_key: &str, home_rel: &str) -> io::Result<PathBuf> {
    if let Some(val) = env::var_os(env_key).filter(|v| !v.is_empty()) {
        let p = PathBuf::from(val);
        if p.is_absolute() {
            return Ok(p);
        }
    }
    Ok(resolve_home_dir_trusted()?.join(home_rel))
}

/// Ensure `dir` exists as a real non-symlink directory owned by the effective UID with mode `0o700`.
pub fn ensure_owned_private_dir(dir: &Path) -> io::Result<()> {
    let euid = effective_uid();
    match fs::symlink_metadata(dir) {
        Ok(meta) => {
            if meta.file_type().is_symlink() || !meta.is_dir() {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    format!("refusing non-directory or symlink at {}", dir.display()),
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
                fs::set_permissions(dir, fs::Permissions::from_mode(0o700))?;
            }
            Ok(())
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
                Ok(()) => Ok(()),
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => ensure_owned_private_dir(dir),
                Err(e) => Err(e),
            }
        }
        Err(err) => Err(err),
    }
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
    fs::create_dir_all(parent)?;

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
                if let Err(err) = fs::rename(&tmp, target) {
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

/// Read up to `max_bytes` from a regular file without blocking on FIFOs/devices or following
/// symlinks (when `reject_symlink` is `true`).
///
/// Opens once with `O_NONBLOCK | (O_NOFOLLOW)` and inspects `file.metadata()` (`fstat`) on the
/// open descriptor so there is zero TOCTOU window between metadata checks and reading.
pub fn read_bytes_bounded_strict(
    path: &Path,
    max_bytes: usize,
    reject_symlink: bool,
) -> io::Result<Vec<u8>> {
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
    Ok(buf)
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

/// Verify leading magic bytes correspond to a supported raster image (`PNG`, `JPEG`, or `WebP`).
pub fn has_valid_image_magic(bytes: &[u8]) -> bool {
    const PNG_MAGIC: &[u8] = b"\x89PNG\r\n\x1a\n";
    const JPEG_MAGIC: &[u8] = b"\xFF\xD8\xFF";

    if bytes.len() >= PNG_MAGIC.len() && bytes[..PNG_MAGIC.len()] == *PNG_MAGIC {
        return true;
    }
    if bytes.len() >= JPEG_MAGIC.len() && bytes[..JPEG_MAGIC.len()] == *JPEG_MAGIC {
        return true;
    }
    if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        return true;
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    #[test]
    fn trusted_passwd_lookup_resolves_current_user() {
        let info = lookup_effective_user_passwd().expect("euid must exist in passwd");
        assert!(!info.username.is_empty());
        assert!(info.home_dir.is_absolute());
    }

    #[test]
    fn atomic_write_sets_exact_mode_and_rejects_symlink_target() {
        let dir = private_runtime_or_temp_dir("fs-safe-unit").unwrap();
        let target = dir.join("secret.json");
        let _ = fs::remove_file(&target);
        atomic_write_bytes_strict(&target, br#"{"k":"v"}"#, 0o600, true).unwrap();
        let meta = fs::symlink_metadata(&target).unwrap();
        assert_eq!(meta.permissions().mode() & 0o777, 0o600);
        assert_eq!(fs::read(&target).unwrap(), br#"{"k":"v"}"#);

        let link = dir.join("secret-link.json");
        let _ = fs::remove_file(&link);
        symlink(&target, &link).unwrap();
        let err = atomic_write_bytes_strict(&link, b"bad", 0o600, true).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::PermissionDenied);

        let _ = fs::remove_file(&link);
        let _ = fs::remove_file(&target);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn image_magic_accepts_png_jpeg_webp_and_rejects_spoofed_text() {
        assert!(has_valid_image_magic(b"\x89PNG\r\n\x1a\n\x00\x00\x00\r"));
        assert!(has_valid_image_magic(b"\xFF\xD8\xFF\xE0\x00\x10JFIF"));
        assert!(has_valid_image_magic(b"RIFF\x12\x34\x56\x78WEBP"));
        assert!(!has_valid_image_magic(b"#!/bin/sh\necho pwn\n"));
        assert!(!has_valid_image_magic(b"RIFF\x12\x34\x56\x78WAVE"));
        assert!(!has_valid_image_magic(b""));
    }

    #[test]
    fn private_dir_rejects_symlink_leaf() {
        let base = private_runtime_or_temp_dir("fs-safe-symdir").unwrap();
        let real_dir = base.join("real");
        let link_dir = base.join("link");
        let _ = fs::remove_file(&link_dir);
        let _ = fs::remove_dir_all(&real_dir);
        fs::create_dir_all(&real_dir).unwrap();
        symlink(&real_dir, &link_dir).unwrap();

        let err = ensure_owned_private_dir(&link_dir).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::PermissionDenied);

        let _ = fs::remove_file(&link_dir);
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn bounded_read_handles_regular_symlink_oversize_dir_and_dev_null() {
        let base = private_runtime_or_temp_dir("fs-safe-read").unwrap();
        let reg = base.join("ok.txt");
        let link = base.join("link.txt");
        let big = base.join("big.txt");
        let _ = fs::remove_file(&link);
        fs::write(&reg, "hello niridesk").unwrap();
        symlink(&reg, &link).unwrap();
        fs::write(&big, vec![b'a'; 65]).unwrap();

        assert_eq!(
            read_bytes_bounded_strict(&reg, 64, true).unwrap(),
            b"hello niridesk"
        );
        assert_eq!(
            read_string_bounded_strict(&reg, 64, true).unwrap(),
            "hello niridesk"
        );
        assert_eq!(
            read_bytes_bounded_strict(&link, 64, true)
                .unwrap_err()
                .kind(),
            io::ErrorKind::PermissionDenied
        );
        assert_eq!(
            read_string_bounded_strict(&link, 64, false).unwrap(),
            "hello niridesk"
        );
        assert_eq!(
            read_bytes_bounded_strict(&big, 64, true)
                .unwrap_err()
                .kind(),
            io::ErrorKind::InvalidData
        );
        assert_eq!(
            read_bytes_bounded_strict(&base, 64, true)
                .unwrap_err()
                .kind(),
            io::ErrorKind::PermissionDenied
        );
        assert_eq!(
            read_bytes_bounded_strict(Path::new("/dev/null"), 64, true)
                .unwrap_err()
                .kind(),
            io::ErrorKind::PermissionDenied
        );

        let _ = fs::remove_file(&link);
        let _ = fs::remove_file(&reg);
        let _ = fs::remove_file(&big);
        let _ = fs::remove_dir_all(&base);
    }
}
