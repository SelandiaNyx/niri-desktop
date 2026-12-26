//! High-level PAM service resolution, trusted username lookup, and sync/async authentication.
//!
//! Owns `PAM_SERVICE_CANDIDATES`, `PamError`, `verify_user_password` / `verify_user_password_async`,
//! `resolve_pam_service` / `resolve_pam_service_in`, `current_username`, and
//! `authenticate_current_user` / `authenticate_current_user_async`.
//! Does NOT own raw C ABI declarations (`ffi.rs`), conversation callbacks (`conv.rs`), or buffer
//! zeroization primitives (`secret.rs`).
//! Security invariants: resolves the calling user strictly via `crate::fs_safe::current_username_trusted`
//! (`getpwuid_r`, never `$USER`/`$LOGNAME`), always closes PAM handles via `pam_end`, and wipes
//! owned secret buffers even on early error or task cancellation.

use std::ffi::{CString, c_void};
use std::path::Path;
use std::ptr;

use thiserror::Error;

use super::conv::{ConvContext, password_conv_trampoline};
use super::ffi::{
    PAM_CONV_ERR, PAM_PERM_DENIED, PAM_REFRESH_CRED, PAM_SUCCESS, pam_acct_mgmt, pam_authenticate,
    pam_conv, pam_end, pam_handle_t, pam_setcred, pam_start, strerror_with_handle,
};
use super::secret::ZeroizingBytes;

/// Ordered PAM service candidates probed by `niridesk-lock`.
/// Falls back to `"login"` (`util-linux`) so removing the legacy `swaylock` package never breaks unlock.
pub const PAM_SERVICE_CANDIDATES: [&str; 3] = ["niridesk-lock", "swaylock", "login"];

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

struct PamHandleGuard {
    handle: *mut pam_handle_t,
    status: i32,
}

impl Drop for PamHandleGuard {
    fn drop(&mut self) {
        if !self.handle.is_null() {
            // SAFETY: `self.handle` is non-null, originated from `pam_start`, and has not yet
            // been passed to `pam_end`.
            unsafe {
                let _ = pam_end(self.handle, self.status);
            }
        }
    }
}

fn is_valid_service_name(service: &str) -> bool {
    !service.is_empty()
        && service != "."
        && service != ".."
        && !service.contains('/')
        && !service.contains('\\')
}

/// Perform synchronous PAM password verification (intended to run inside `tokio::task::spawn_blocking`
/// for `niridesk-lock` / Polkit agent).
pub fn verify_user_password(
    service: &str,
    username: &str,
    password: &[u8],
) -> Result<Vec<String>, PamError> {
    if !is_valid_service_name(service) || username.is_empty() {
        return Err(PamError::InvalidInput);
    }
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
    // SAFETY: Valid C strings, stack-pinned `conv` and `ctx` outliving `PamHandleGuard` (`pam_end`).
    let start_rc =
        unsafe { pam_start(c_service.as_ptr(), c_user.as_ptr(), &raw const conv, &raw mut handle) };
    // Declared after `ctx` and `conv` so `pam_end` always runs before stack-pinned pointers drop.
    let mut guard = PamHandleGuard {
        handle,
        status: start_rc,
    };
    if start_rc != PAM_SUCCESS || guard.handle.is_null() {
        // SAFETY: `guard.handle` came directly from `pam_start` (NULL or live handle prior to `pam_end`).
        let msg = unsafe { strerror_with_handle(guard.handle, start_rc) };
        drop(guard);
        return Err(PamError::Rejected {
            code: start_rc,
            message: msg,
            prompts_info: ctx.messages,
        });
    }

    // SAFETY: `guard.handle` is non-null and initialized by `pam_start`.
    let mut rc = unsafe { pam_authenticate(guard.handle, 0) };
    if rc == PAM_SUCCESS {
        // SAFETY: `guard.handle` is live and authenticated prior to `pam_end`.
        rc = unsafe { pam_acct_mgmt(guard.handle, 0) };
    }
    if rc == PAM_SUCCESS {
        // SAFETY: `guard.handle` is live and passed account management prior to `pam_end`.
        let _ = unsafe { pam_setcred(guard.handle, PAM_REFRESH_CRED) };
    }

    guard.status = rc;
    let err_text = if rc == PAM_SUCCESS {
        String::new()
    } else {
        // SAFETY: `guard.handle` is live prior to `pam_end`.
        unsafe { strerror_with_handle(guard.handle, rc) }
    };

    drop(guard);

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
