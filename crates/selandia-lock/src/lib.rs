//! Native `ext-session-lock-v1` + Linux-PAM (`libpam.so`) + GTK4 Wayland session locker foundation.

use std::ffi::CStr;
use std::path::Path;

use selandia_sys::pam_strerror;
use selandia_wayland::Proxy;
use selandia_wayland::official::ext_session_lock_v1::ext_session_lock_manager_v1::ExtSessionLockManagerV1;

/// Verified toolkit & protocol re-exports for `selandia-lock` Wave 2 implementation.
pub mod deps {
    pub use {gtk4, selandia_design, selandia_ipc, tokio, wayland_client, wayland_protocols};
}

/// Ordered fallback list of `/etc/pam.d` service definitions for session unlock.
pub const PAM_SERVICE_CANDIDATES: [&str; 4] = ["selandia-lock", "swaylock", "login", "system-login"];

/// Select the most specific installed PAM service file under `/etc/pam.d`.
pub fn resolve_pam_service() -> &'static str {
    for candidate in PAM_SERVICE_CANDIDATES {
        if Path::new("/etc/pam.d").join(candidate).is_file() {
            return candidate;
        }
    }
    "login"
}

/// Resolve the current POSIX username via `getuid()` + `getpwuid_r` (never trusting mutable `$USER` alone).
pub fn current_unix_username() -> Option<String> {
    // SAFETY: `getuid()` is thread-safe and infallible.
    let uid = unsafe { libc::getuid() };
    let mut pwd = unsafe { std::mem::zeroed::<libc::passwd>() };
    let mut result: *mut libc::passwd = std::ptr::null_mut();
    let mut buf = vec![0_u8; 4096];

    // SAFETY: `pwd`, `buf`, and `result` are valid stack/heap allocations for reentrant `getpwuid_r`.
    let rc = unsafe {
        libc::getpwuid_r(
            uid,
            &raw mut pwd,
            buf.as_mut_ptr().cast::<libc::c_char>(),
            buf.len(),
            &raw mut result,
        )
    };
    if rc != 0 || result.is_null() || pwd.pw_name.is_null() {
        return None;
    }
    // SAFETY: `pwd.pw_name` points into `buf` as a NUL-terminated username string.
    Some(
        unsafe { CStr::from_ptr(pwd.pw_name) }
            .to_string_lossy()
            .into_owned(),
    )
}

/// Return the exact Wayland global name used to lock the session (`"ext_session_lock_manager_v1"`).
pub fn session_lock_protocol_name() -> &'static str {
    ExtSessionLockManagerV1::interface().name
}

/// Verify `libpam` linkage from `selandia-lock`.
pub fn pam_ready_banner() -> String {
    pam_strerror(selandia_sys::pam::PAM_SUCCESS)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_lock_protocol_username_and_pam_service() {
        assert_eq!(session_lock_protocol_name(), "ext_session_lock_manager_v1");
        let user = current_unix_username().expect("must resolve current uid username");
        assert!(!user.is_empty());

        let service = resolve_pam_service();
        assert!(PAM_SERVICE_CANDIDATES.contains(&service));
        assert!(pam_ready_banner().to_ascii_lowercase().contains("success"));
    }
}
