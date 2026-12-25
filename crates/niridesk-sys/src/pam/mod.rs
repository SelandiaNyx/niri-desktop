//! Direct C ABI bindings and safe sync/async wrappers for Linux-PAM (`libpam.so`).
//!
//! Thin facade re-exporting the cohesive PAM submodules:
//! - `ffi`: raw `libpam.so` constants, `#[repr(C)]` ABI types, `extern "C"` bindings, and `strerror`.
//! - `secret`: volatile buffer zeroization (`secure_zero_slice`) and redacted `ZeroizingBytes`.
//! - `conv`: `libc`-heap conversation trampoline and partial response cleanup.
//! - `auth`: service probing (`niridesk-lock` -> `swaylock` -> `login`), trusted user lookup,
//!   and sync/async authentication entrypoints for `niridesk-lock` and the Polkit agent.
//!
//! Does NOT own Wayland lock surfaces (`niridesk-lock`) or D-Bus Polkit agent registration
//! (`dbus_services.rs`).
//! Security invariants: `ZeroizingBytes` and `secure_zero_slice` wipe secret buffers with volatile
//! writes + `SeqCst` fences on drop/error, strip embedded NULs, and redact `Debug` output.

mod auth;
mod conv;
mod ffi;
mod secret;

#[cfg(test)]
mod tests;

pub use auth::{
    PAM_SERVICE_CANDIDATES, PamError, authenticate_current_user, authenticate_current_user_async,
    current_username, resolve_pam_service, resolve_pam_service_in, verify_user_password,
    verify_user_password_async,
};
pub use ffi::{
    PAM_ACCT_EXPIRED, PAM_AUTH_ERR, PAM_BUF_ERR, PAM_CONV_ERR, PAM_ERROR_MSG, PAM_MAXTRIES,
    PAM_PERM_DENIED, PAM_PROMPT_ECHO_OFF, PAM_PROMPT_ECHO_ON, PAM_REFRESH_CRED, PAM_SUCCESS,
    PAM_TEXT_INFO, PamConvFn, pam_acct_mgmt, pam_authenticate, pam_conv, pam_end, pam_fail_delay,
    pam_handle_t, pam_message, pam_response, pam_setcred, pam_start, pam_strerror, strerror,
};
pub(crate) use secret::ZeroizingBytes;
