//! Trusted POSIX identity lookup (`getpwuid_r`) and strict XDG base directory resolution.
//!
//! - **What this file owns**:
//!   - `effective_uid()` wrapper around `libc::geteuid()`.
//!   - `lookup_effective_user_passwd()` and `current_username_trusted()` via `getpwuid_r` with
//!     POSIX `ERANGE` retry bounded at 1 MiB (never trusting `$USER` / `$LOGNAME`).
//!   - `resolve_home_dir_trusted()` and `resolve_xdg_dir_strict()` (strictly absolute paths,
//!     never falling back to world-writable `/tmp`).
//! - **Explicitly does NOT touch**: Directory creation (`private_dirs.rs`), file I/O (`io.rs`),
//!   or privilege elevation (`polkit.rs`).
//! - **Safety & fault-isolation invariants**: Every `unsafe` block is confined here with exact
//!   `// SAFETY:` proofs; rejects empty `pw_name`, null passwd pointers, and relative home paths.

use std::env;
use std::ffi::CStr;
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::path::PathBuf;
use std::ptr;

const MAX_PASSWD_BUF_BYTES: usize = 1024 * 1024;
const INITIAL_PASSWD_BUF_BYTES: usize = 4096;

/// Resolved trusted POSIX passwd entry fields for the calling effective UID.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrustedPasswdInfo {
    pub username: String,
    pub home_dir: PathBuf,
    pub primary_gid: u32,
    pub gecos: String,
    pub login_shell: PathBuf,
}

/// Real UID for matching Unix socket credentials and looking up the login user.
/// This may differ from the effective UID. Never use it for privileged writes.
pub fn real_uid() -> u32 {
    // SAFETY: getuid takes no arguments and cannot fail.
    unsafe { libc::getuid() }
}

/// Return the calling process's effective UID.
pub fn effective_uid() -> u32 {
    // SAFETY: `libc::geteuid()` is infallible and thread-safe.
    unsafe { libc::geteuid() }
}

/// Resolve the calling effective user's `(pw_name, pw_dir)` strictly via `getpwuid_r`
/// with POSIX `ERANGE` retry up to 1 MiB — never reading untrusted `$USER`/`$LOGNAME`.
pub fn lookup_effective_user_passwd() -> io::Result<TrustedPasswdInfo> {
    lookup_user_passwd(effective_uid())
}

/// Resolve the specified account without consulting environment identity strings.
pub fn lookup_user_passwd(uid: u32) -> io::Result<TrustedPasswdInfo> {
    lookup_with_capacity(uid, INITIAL_PASSWD_BUF_BYTES)
}

fn lookup_with_capacity(uid: u32, mut buf_len: usize) -> io::Result<TrustedPasswdInfo> {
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
                format!("no passwd entry found for uid {uid}"),
            ));
        }

        // SAFETY: On `rc == 0` with non-null `result`, `pw_name` and `pw_dir` point to NUL-terminated
        // C strings inside `buf`.
        let username = unsafe { CStr::from_ptr(pwd.pw_name) }
            .to_str()
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "non-UTF-8 login name"))?
            .to_owned();
        // SAFETY: On `rc == 0` with non-null `result` and checked non-null `pw_dir`, `pwd.pw_dir`
        // points to a NUL-terminated C string inside `buf`.
        let home_bytes = unsafe { CStr::from_ptr(pwd.pw_dir) }.to_bytes();
        let home_dir = PathBuf::from(std::ffi::OsStr::from_bytes(home_bytes));

        if pwd.pw_uid != uid || username.is_empty() || username.chars().any(char::is_control) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("invalid passwd identity for uid {uid}"),
            ));
        }
        let gecos = if pwd.pw_gecos.is_null() {
            String::new()
        } else {
            // SAFETY: Successful getpwuid_r and the null check guarantee a live
            // NUL-terminated string until buf is dropped at the end of this loop.
            unsafe { CStr::from_ptr(pwd.pw_gecos) }.to_string_lossy().into_owned()
        };
        let login_shell = if pwd.pw_shell.is_null() {
            PathBuf::new()
        } else {
            // SAFETY: The checked shell pointer is valid inside the live passwd buffer.
            let bytes = unsafe { CStr::from_ptr(pwd.pw_shell) }.to_bytes();
            PathBuf::from(std::ffi::OsStr::from_bytes(bytes))
        };
        return Ok(TrustedPasswdInfo {
            username,
            home_dir,
            primary_gid: pwd.pw_gid,
            gecos,
            login_shell,
        });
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn getpwuid_r_retries_cleanly_on_erange() {
        let uid = real_uid();
        let expected = lookup_user_passwd(uid).unwrap();
        assert_eq!(lookup_with_capacity(uid, 2).unwrap(), expected);
        assert!(!expected.username.is_empty());
    }
}
