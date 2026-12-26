//! Raw C ABI constants, structs, `extern "C"` bindings, and `strerror` helpers for `libpam.so`.
//!
//! Owns the Linux-PAM 1.7.3 `/usr/include/security/pam_appl.h` ABI declarations (`-lpam` via
//! `build.rs`) and safe/handle-scoped error string formatting.
//! Does NOT own secret zeroization (`secret.rs`), conversation callbacks (`conv.rs`), or session
//! authentication orchestration (`auth.rs`).
//! Safety invariants: ABI declarations must match `pam_appl.h` on x86_64 Linux; `strerror_with_handle`
//! accepts either NULL or a live `pam_handle_t*` prior to `pam_end`.

use std::ffi::{CStr, c_char, c_int, c_uint, c_void};
use std::ptr;

pub const PAM_SUCCESS: c_int = 0;
pub const PAM_BUF_ERR: c_int = 5;
pub const PAM_PERM_DENIED: c_int = 6;
pub const PAM_AUTH_ERR: c_int = 7;
pub const PAM_MAXTRIES: c_int = 11;
pub const PAM_ACCT_EXPIRED: c_int = 13;
pub const PAM_CONV_ERR: c_int = 19;

pub const PAM_PROMPT_ECHO_OFF: c_int = 1;
pub const PAM_PROMPT_ECHO_ON: c_int = 2;
pub const PAM_ERROR_MSG: c_int = 3;
pub const PAM_TEXT_INFO: c_int = 4;

/// Extend lifetime of user credentials (`_pam_types.h`: `0x0010U`; `0x0008U` is `PAM_REINITIALIZE_CRED`).
pub const PAM_REFRESH_CRED: c_int = 0x0010;

/// Opaque handle defined privately inside Linux-PAM (`libpam.so`).
#[repr(C)]
pub struct pam_handle_t {
    _private: [u8; 0],
}

/// Message passed from PAM modules to the application's conversation callback.
#[repr(C)]
pub struct pam_message {
    pub msg_style: c_int,
    pub msg: *const c_char,
}

/// Response allocated via `calloc`/`malloc` by the application and freed by `libpam`.
#[repr(C)]
pub struct pam_response {
    pub resp: *mut c_char,
    pub resp_retcode: c_int,
}

pub type PamConvFn = unsafe extern "C" fn(
    num_msg: c_int,
    msg: *mut *const pam_message,
    resp: *mut *mut pam_response,
    appdata_ptr: *mut c_void,
) -> c_int;

#[repr(C)]
pub struct pam_conv {
    pub conv: Option<PamConvFn>,
    pub appdata_ptr: *mut c_void,
}

// Raw FFI against Linux-PAM 1.7.3 (`-lpam` via build.rs).
// SAFETY: Declarations match `/usr/include/security/pam_appl.h` ABI on x86_64 Linux.
unsafe extern "C" {
    pub fn pam_start(
        service_name: *const c_char,
        user: *const c_char,
        pam_conversation: *const pam_conv,
        pamh: *mut *mut pam_handle_t,
    ) -> c_int;

    pub fn pam_end(pamh: *mut pam_handle_t, pam_status: c_int) -> c_int;
    pub fn pam_authenticate(pamh: *mut pam_handle_t, flags: c_int) -> c_int;
    pub fn pam_acct_mgmt(pamh: *mut pam_handle_t, flags: c_int) -> c_int;
    pub fn pam_setcred(pamh: *mut pam_handle_t, flags: c_int) -> c_int;
    pub fn pam_fail_delay(pamh: *mut pam_handle_t, musec_delay: c_uint) -> c_int;
    pub fn pam_strerror(pamh: *mut pam_handle_t, errnum: c_int) -> *const c_char;
}

/// Return the human-readable error message from `libpam.so` for `errnum` without requiring a handle.
pub fn strerror(errnum: c_int) -> String {
    // SAFETY: `pam_strerror` explicitly accepts a NULL `pam_handle_t*` and returns a static C string.
    unsafe { strerror_with_handle(ptr::null_mut(), errnum) }
}

pub(super) unsafe fn strerror_with_handle(pamh: *mut pam_handle_t, errnum: c_int) -> String {
    // SAFETY: Caller guarantees `pamh` is either NULL or a live `pam_handle_t*`.
    let raw = unsafe { pam_strerror(pamh, errnum) };
    if raw.is_null() {
        return format!("PAM error {errnum}");
    }
    // SAFETY: Non-null pointer returned by `pam_strerror` points to a valid NUL-terminated string.
    unsafe { CStr::from_ptr(raw) }
        .to_string_lossy()
        .into_owned()
}
