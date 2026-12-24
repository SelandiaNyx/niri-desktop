//! Trusted host identity resolution (`getpwuid_r`, `$HOME`, `/proc/sys/kernel/hostname`) for
//! `doctor::redact`.

use std::env;
use std::ffi::CStr;
use std::fs;
use std::ptr;

/// Host identity tokens dynamically resolved for deterministic PII redaction.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RedactionContext {
    pub username: Option<String>,
    pub home_dir: Option<String>,
    pub hostname: Option<String>,
}

impl RedactionContext {
    /// Build a redaction context from the live host (`getpwuid_r`, `HOME`, `/proc/sys/kernel/hostname`).
    pub fn from_host() -> Self {
        let (pw_user, pw_home) = resolve_trusted_passwd_entry();
        let username = pw_user
            .or_else(|| env::var("USER").ok().filter(|s| !s.trim().is_empty()))
            .or_else(|| env::var("LOGNAME").ok().filter(|s| !s.trim().is_empty()))
            .map(|s| s.trim().to_string());
        let home_dir = env::var("HOME")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .or(pw_home)
            .map(|s| s.trim().trim_end_matches('/').to_string())
            .filter(|s| !s.is_empty());
        let hostname = fs::read_to_string("/proc/sys/kernel/hostname")
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| {
                s.len() >= 3
                    && !s.eq_ignore_ascii_case("localhost")
                    && !s.eq_ignore_ascii_case("archlinux")
            });
        Self {
            username,
            home_dir,
            hostname,
        }
    }
}

fn resolve_trusted_passwd_entry() -> (Option<String>, Option<String>) {
    // SAFETY: `getuid` takes no arguments and cannot fail or cause UB.
    let uid = unsafe { libc::getuid() };
    let mut buf_len = 1024_usize;
    for _ in 0..5 {
        let mut pwd = std::mem::MaybeUninit::<libc::passwd>::uninit();
        let mut buf = vec![0_u8; buf_len];
        let mut result: *mut libc::passwd = ptr::null_mut();
        // SAFETY: `pwd` is valid stack storage, `buf` is a live writable buffer of `buf_len` bytes,
        // and `result` is a valid out-pointer; `getpwuid_r` only initializes `pwd` and writes
        // strings inside `buf` on success (`rc == 0 && !result.is_null()`).
        let rc = unsafe {
            libc::getpwuid_r(
                uid,
                pwd.as_mut_ptr(),
                buf.as_mut_ptr().cast::<libc::c_char>(),
                buf.len(),
                &mut result,
            )
        };
        if rc == libc::ERANGE {
            buf_len = buf_len.saturating_mul(2);
            continue;
        }
        if rc == 0 && !result.is_null() {
            // SAFETY: `getpwuid_r` succeeded with non-null `result`, so `pwd` is initialized and
            // its `pw_name` / `pw_dir` pointers point to NUL-terminated strings within `buf`.
            let pwd = unsafe { pwd.assume_init() };
            let name = (!pwd.pw_name.is_null())
                // SAFETY: `pw_name` was checked non-null and points to a NUL-terminated string in `buf`.
                .then(|| unsafe { CStr::from_ptr(pwd.pw_name).to_string_lossy().into_owned() })
                .filter(|s| !s.trim().is_empty());
            let dir = (!pwd.pw_dir.is_null())
                // SAFETY: `pw_dir` was checked non-null and points to a NUL-terminated string in `buf`.
                .then(|| unsafe { CStr::from_ptr(pwd.pw_dir).to_string_lossy().into_owned() })
                .filter(|s| !s.trim().is_empty());
            return (name, dir);
        }
        break;
    }
    (None, None)
}
