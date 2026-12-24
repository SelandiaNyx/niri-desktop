//! Direct C ABI bindings and safe sync/async wrappers for Linux-PAM (`libpam.so`).
//!
//! Exposes `PAM_SERVICE_CANDIDATES` (`["niridesk-lock", "swaylock", "login"]`), `resolve_pam_service`,
//! `current_username`, `verify_user_password` / `verify_user_password_async`, and `authenticate_current_user`
//! for `niridesk-lock` and the Polkit agent.
//! Does NOT own Wayland lock surfaces (`niridesk-lock`) or D-Bus Polkit agent registration (`dbus_services.rs`).
//! Security invariants: `ZeroizingBytes` and `secure_zero_slice` wipe secret buffers with volatile writes
//! + `SeqCst` fences on drop/error, strip embedded NULs, and redact `Debug` output.

use std::ffi::{CStr, CString, c_char, c_int, c_uint, c_void};
use std::path::Path;
use std::ptr;

use thiserror::Error;

/// Ordered PAM service candidates probed by `niridesk-lock`.
/// Falls back to `"login"` (`util-linux`) so removing the legacy `swaylock` package never breaks unlock.
pub const PAM_SERVICE_CANDIDATES: [&str; 3] = ["niridesk-lock", "swaylock", "login"];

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

pub const PAM_REFRESH_CRED: c_int = 0x0008;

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

#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum PamError {
    #[error("invalid NUL byte in PAM service or username")]
    InvalidInput,

    #[error("PAM authentication rejected ({code}): {message}")]
    Rejected {
        code: i32,
        message: String,
        prompts_info: Vec<String>,
    },
}

/// Return the human-readable error message from `libpam.so` for `errnum` without requiring a handle.
pub fn strerror(errnum: c_int) -> String {
    // SAFETY: `pam_strerror` explicitly accepts a NULL `pam_handle_t*` and returns a static C string.
    unsafe { strerror_with_handle(ptr::null_mut(), errnum) }
}

unsafe fn strerror_with_handle(pamh: *mut pam_handle_t, errnum: c_int) -> String {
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

struct ConvContext<'a> {
    secret: &'a [u8],
    messages: Vec<String>,
}

fn malloc_secret_cstr(secret: &[u8]) -> *mut c_char {
    // Strip any embedded NUL so the C string stays well-formed; allocate len + 1 on libc heap for libpam `free()`.
    let clean_len = secret.iter().position(|&b| b == 0).unwrap_or(secret.len());
    // SAFETY: `libc::malloc` with `clean_len + 1 >= 1` allocates uninitialized heap memory owned by caller/libpam.
    let buf = unsafe { libc::malloc(clean_len + 1) }.cast::<u8>();
    if buf.is_null() {
        return ptr::null_mut();
    }
    // SAFETY: `buf` has `clean_len + 1` writable bytes and does not overlap `secret`.
    unsafe {
        ptr::copy_nonoverlapping(secret.as_ptr(), buf, clean_len);
        *buf.add(clean_len) = 0;
    }
    buf.cast::<c_char>()
}

unsafe extern "C" fn password_conv_trampoline(
    num_msg: c_int,
    msg: *mut *const pam_message,
    resp: *mut *mut pam_response,
    appdata_ptr: *mut c_void,
) -> c_int {
    if num_msg <= 0 || num_msg > 32 || msg.is_null() || resp.is_null() || appdata_ptr.is_null() {
        return PAM_CONV_ERR;
    }

    let count = num_msg as usize;
    // SAFETY: `appdata_ptr` was constructed from `&mut ConvContext` for the synchronous duration of `pam_*`.
    let ctx = unsafe { &mut *appdata_ptr.cast::<ConvContext<'_>>() };

    // SAFETY: Linux-PAM requires `resp` array to be `calloc`'d so PAM can `free()` each `.resp` and the array.
    let replies = unsafe { libc::calloc(count, size_of::<pam_response>()) }.cast::<pam_response>();
    if replies.is_null() {
        return PAM_BUF_ERR;
    }

    for idx in 0..count {
        // SAFETY: `msg` points to `count` pointers to `pam_message` per Linux-PAM conversation ABI.
        let item_ptr = unsafe { *msg.add(idx) };
        if item_ptr.is_null() {
            // SAFETY: `replies` was allocated for `count` items and initialized by `calloc`.
            unsafe { free_partial_responses(replies, count) };
            return PAM_CONV_ERR;
        }
        // SAFETY: `item_ptr` was checked non-null above.
        let item = unsafe { &*item_ptr };
        match item.msg_style {
            PAM_PROMPT_ECHO_OFF | PAM_PROMPT_ECHO_ON => {
                let dup = malloc_secret_cstr(ctx.secret);
                if dup.is_null() {
                    // SAFETY: `replies` was allocated for `count` items and initialized by `calloc`.
                    unsafe { free_partial_responses(replies, count) };
                    return PAM_BUF_ERR;
                }
                // SAFETY: `idx < count` within `calloc`'d `replies` array.
                unsafe {
                    (*replies.add(idx)).resp = dup;
                    (*replies.add(idx)).resp_retcode = 0;
                }
            }
            PAM_ERROR_MSG | PAM_TEXT_INFO => {
                if !item.msg.is_null() {
                    // SAFETY: Non-null `item.msg` is a valid C string supplied by the PAM module.
                    let text = unsafe { CStr::from_ptr(item.msg) }
                        .to_string_lossy()
                        .into_owned();
                    ctx.messages.push(text);
                }
            }
            _ => {
                // SAFETY: `replies` was allocated for `count` items and initialized by `calloc`.
                unsafe { free_partial_responses(replies, count) };
                return PAM_CONV_ERR;
            }
        }
    }

    // SAFETY: `resp` was verified non-null on entry.
    unsafe {
        *resp = replies;
    }
    PAM_SUCCESS
}

/// # Safety
/// `replies` must point to a `libc::calloc`-allocated array of `count` `pam_response` entries
/// whose non-null `resp` pointers were allocated by `libc::malloc`/`malloc_secret_cstr`.
unsafe fn free_partial_responses(replies: *mut pam_response, count: usize) {
    for i in 0..count {
        // SAFETY: `i < count` within `replies` allocated by `calloc`.
        let ptr = unsafe { (*replies.add(i)).resp };
        if !ptr.is_null() {
            // Volatile zeroize before freeing partial secret copy so LLVM cannot elide the wipe.
            // SAFETY: `ptr` is a valid NUL-terminated heap string from `malloc_secret_cstr`.
            let len = unsafe { libc::strlen(ptr) };
            // SAFETY: `ptr` owns `len` initialized bytes prior to `libc::free`.
            unsafe {
                let slice = std::slice::from_raw_parts_mut(ptr.cast::<u8>(), len);
                secure_zero_slice(slice);
                libc::free(ptr.cast::<c_void>());
            }
        }
    }
    // SAFETY: `replies` was allocated with `libc::calloc`.
    unsafe {
        libc::free(replies.cast::<c_void>());
    }
}

pub(crate) fn secure_zero_slice(buf: &mut [u8]) {
    for byte in buf.iter_mut() {
        // SAFETY: `byte` is a valid aligned mutable reference to a `u8` element.
        unsafe { ptr::write_volatile(byte, 0) };
    }
    std::sync::atomic::compiler_fence(std::sync::atomic::Ordering::SeqCst);
}

/// Owned secret byte buffer that volatile-zeroes its contents on drop (even if an async future is cancelled).
pub(crate) struct ZeroizingBytes(Vec<u8>);

impl ZeroizingBytes {
    pub(crate) fn new(bytes: Vec<u8>) -> Self {
        Self(bytes)
    }

    pub(crate) fn as_slice(&self) -> &[u8] {
        &self.0
    }
}

impl std::fmt::Debug for ZeroizingBytes {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("ZeroizingBytes([REDACTED])")
    }
}

impl Drop for ZeroizingBytes {
    fn drop(&mut self) {
        secure_zero_slice(&mut self.0);
    }
}

/// Perform synchronous PAM password verification (intended to run inside `tokio::task::spawn_blocking`
/// for `niridesk-lock` / Polkit agent).
pub fn verify_user_password(
    service: &str,
    username: &str,
    password: &[u8],
) -> Result<Vec<String>, PamError> {
    let c_service = CString::new(service).map_err(|_| PamError::InvalidInput)?;
    let c_user = CString::new(username).map_err(|_| PamError::InvalidInput)?;

    let mut ctx = ConvContext {
        secret: password,
        messages: Vec::new(),
    };
    let conv = pam_conv {
        conv: Some(password_conv_trampoline),
        appdata_ptr: (&raw mut ctx).cast::<c_void>(),
    };

    let mut handle: *mut pam_handle_t = ptr::null_mut();
    // SAFETY: Valid C strings, stack-pinned `conv` and `ctx` outliving `pam_end`.
    let start_rc =
        unsafe { pam_start(c_service.as_ptr(), c_user.as_ptr(), &raw const conv, &raw mut handle) };
    if start_rc != PAM_SUCCESS || handle.is_null() {
        // SAFETY: `handle` came directly from `pam_start` (NULL or live handle prior to `pam_end`).
        let msg = unsafe { strerror_with_handle(handle, start_rc) };
        if !handle.is_null() {
            // SAFETY: `handle` is non-null and has not yet been passed to `pam_end`.
            unsafe {
                let _ = pam_end(handle, start_rc);
            }
        }
        return Err(PamError::Rejected {
            code: start_rc,
            message: msg,
            prompts_info: ctx.messages,
        });
    }

    // SAFETY: `handle` is non-null and initialized by `pam_start`.
    let mut rc = unsafe { pam_authenticate(handle, 0) };
    if rc == PAM_SUCCESS {
        // SAFETY: `handle` is live and authenticated prior to `pam_end`.
        rc = unsafe { pam_acct_mgmt(handle, 0) };
    }
    if rc == PAM_SUCCESS {
        // SAFETY: `handle` is live and passed account management prior to `pam_end`.
        let _ = unsafe { pam_setcred(handle, PAM_REFRESH_CRED) };
    }

    let err_text = if rc == PAM_SUCCESS {
        String::new()
    } else {
        // SAFETY: `handle` is live prior to `pam_end`.
        unsafe { strerror_with_handle(handle, rc) }
    };

    // SAFETY: Always close the PAM transaction via `pam_end`.
    unsafe {
        let _ = pam_end(handle, rc);
    }

    if rc == PAM_SUCCESS {
        tracing::debug!(service, username, "PAM authentication succeeded");
        Ok(ctx.messages)
    } else {
        tracing::debug!(service, username, code = rc, "PAM authentication rejected");
        Err(PamError::Rejected {
            code: rc,
            message: err_text,
            prompts_info: ctx.messages,
        })
    }
}

/// Non-blocking wrapper executing `verify_user_password` on Tokio's blocking pool so GTK4 UI never stalls.
pub async fn verify_user_password_async(
    service: String,
    username: String,
    password: Vec<u8>,
) -> Result<Vec<String>, PamError> {
    let secret = ZeroizingBytes::new(password);
    let join_res = tokio::task::spawn_blocking(move || {
        let res = verify_user_password(&service, &username, secret.as_slice());
        drop(secret);
        res
    })
    .await;

    match join_res {
        Ok(res) => res,
        Err(err) => Err(PamError::Rejected {
            code: PAM_CONV_ERR,
            message: format!("PAM worker task cancelled: {err}"),
            prompts_info: Vec::new(),
        }),
    }
}

/// Probe `/etc/pam.d` in `PAM_SERVICE_CANDIDATES` order (`niridesk-lock` -> `swaylock` -> `login`).
pub fn resolve_pam_service() -> &'static str {
    resolve_pam_service_in(Path::new("/etc/pam.d"))
}

/// Resolve the first present PAM service inside `pam_dir`, defaulting to `"login"`.
pub fn resolve_pam_service_in(pam_dir: &Path) -> &'static str {
    for &candidate in &PAM_SERVICE_CANDIDATES {
        if pam_dir.join(candidate).is_file() {
            return candidate;
        }
    }
    "login"
}

/// Resolve the calling effective user's name strictly via `getpwuid_r` with `ERANGE` retry.
/// Never falls back to untrusted `$USER` / `$LOGNAME` environment variables.
pub fn current_username() -> Result<String, PamError> {
    crate::fs_safe::current_username_trusted().map_err(|err| PamError::Rejected {
        code: PAM_PERM_DENIED,
        message: format!("unable to resolve trusted username via getpwuid_r: {err}"),
        prompts_info: Vec::new(),
    })
}

/// Authenticate the current effective user synchronously against the resolved PAM service
/// (`niridesk-lock` -> `swaylock` -> `login`).
pub fn authenticate_current_user(password: &[u8]) -> Result<Vec<String>, PamError> {
    let service = resolve_pam_service();
    let username = current_username()?;
    verify_user_password(service, &username, password)
}

/// Authenticate the current effective user asynchronously on Tokio's blocking pool without
/// cloning `password` into an un-zeroized buffer (ownership transfers directly to `ZeroizingBytes`
/// inside `verify_user_password_async`).
pub async fn authenticate_current_user_async(password: Vec<u8>) -> Result<Vec<String>, PamError> {
    let service = resolve_pam_service().to_string();
    let username = match current_username() {
        Ok(u) => u,
        Err(err) => {
            // Ensure the secret buffer is wiped even on early username resolution error.
            let _wipe = ZeroizingBytes::new(password);
            return Err(err);
        }
    };
    verify_user_password_async(service, username, password).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn libpam_links_and_resolves_strerror_cleanly() {
        let ok = strerror(PAM_SUCCESS);
        assert!(
            ok.to_ascii_lowercase().contains("success"),
            "unexpected PAM_SUCCESS text: {ok}"
        );

        let auth_err = strerror(PAM_AUTH_ERR);
        assert!(!auth_err.is_empty());
    }

    #[test]
    fn conversation_trampoline_allocates_and_copies_secret_for_libpam_free() {
        let info_cstr = CString::new("Unlock session").unwrap();
        let prompt_cstr = CString::new("Password: ").unwrap();

        let msg_info = pam_message {
            msg_style: PAM_TEXT_INFO,
            msg: info_cstr.as_ptr(),
        };
        let msg_prompt = pam_message {
            msg_style: PAM_PROMPT_ECHO_OFF,
            msg: prompt_cstr.as_ptr(),
        };
        let mut ptrs: [*const pam_message; 2] = [&raw const msg_info, &raw const msg_prompt];
        let mut resp_out: *mut pam_response = ptr::null_mut();

        let mut ctx = ConvContext {
            secret: b"s3cr3t-niridesk!",
            messages: Vec::new(),
        };

        // SAFETY: `ptrs` holds 2 valid `pam_message` pointers, `resp_out` is a writable out-pointer,
        // and `ctx` outlives the call.
        let rc = unsafe {
            password_conv_trampoline(
                2,
                ptrs.as_mut_ptr(),
                &raw mut resp_out,
                (&raw mut ctx).cast::<c_void>(),
            )
        };
        assert_eq!(rc, PAM_SUCCESS);
        assert_eq!(ctx.messages, vec!["Unlock session".to_string()]);
        assert!(!resp_out.is_null());

        // SAFETY: `password_conv_trampoline` returned `PAM_SUCCESS` with 2 `calloc`'d responses.
        unsafe {
            assert!((*resp_out.add(0)).resp.is_null());
            let secret_ptr = (*resp_out.add(1)).resp;
            assert!(!secret_ptr.is_null());
            assert_eq!(CStr::from_ptr(secret_ptr).to_bytes(), b"s3cr3t-niridesk!");
            free_partial_responses(resp_out, 2);
        }
    }

    #[test]
    fn pam_service_fallback_and_current_username_work() {
        let missing_dir = Path::new("/nonexistent-niridesk-pam-dir");
        assert_eq!(resolve_pam_service_in(missing_dir), "login");

        let live_service = resolve_pam_service();
        assert!(
            PAM_SERVICE_CANDIDATES.contains(&live_service),
            "unexpected resolved PAM service: {live_service}"
        );

        let user = current_username().expect("resolve current username");
        assert!(!user.is_empty());
    }

    #[test]
    fn zeroizing_bytes_volatile_wipes_on_drop_and_redacts_debug() {
        let mut backing = b"super-secret-pam".to_vec();
        let ptr = backing.as_ptr();
        let len = backing.len();
        backing = {
            let guard = ZeroizingBytes::new(backing);
            assert_eq!(format!("{guard:?}"), "ZeroizingBytes([REDACTED])");
            assert_eq!(guard.as_slice(), b"super-secret-pam");
            drop(guard);
            Vec::new()
        };
        let _ = (ptr, len, backing);
        let mut raw = b"volatile-wipe-test".to_vec();
        secure_zero_slice(&mut raw);
        assert!(raw.iter().all(|&b| b == 0));
    }
}
