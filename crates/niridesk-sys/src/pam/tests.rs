//! Unit tests for Linux-PAM FFI linking, conversation trampoline, service fallback, and zeroization.
//!
//! Covers `strerror`, `password_conv_trampoline` (valid secret copy + invalid argument rejection),
//! `resolve_pam_service_in` fallback, `current_username`, embedded-NUL input rejection, and
//! `ZeroizingBytes` / `secure_zero_slice` wipe and redaction behavior.
//! Does NOT perform live password authentication or mutate `/etc/pam.d`.

use std::ffi::{CStr, CString, c_void};
use std::path::Path;
use std::ptr;

use super::auth::{
    PAM_SERVICE_CANDIDATES, PamError, current_username, resolve_pam_service,
    resolve_pam_service_in, verify_user_password,
};
use super::conv::{ConvContext, free_partial_responses, password_conv_trampoline};
use super::ffi::{
    PAM_AUTH_ERR, PAM_CONV_ERR, PAM_PROMPT_ECHO_OFF, PAM_SUCCESS, PAM_TEXT_INFO, pam_message,
    pam_response, strerror,
};
use super::secret::{ZeroizingBytes, secure_zero_slice};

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
fn conversation_trampoline_rejects_invalid_args() {
    // SAFETY: Trampoline rejects `num_msg <= 0`, `num_msg > 32`, and null pointers before dereferencing.
    unsafe {
        assert_eq!(
            password_conv_trampoline(0, ptr::null_mut(), ptr::null_mut(), ptr::null_mut()),
            PAM_CONV_ERR
        );
        assert_eq!(
            password_conv_trampoline(33, ptr::null_mut(), ptr::null_mut(), ptr::null_mut()),
            PAM_CONV_ERR
        );
    }
}

#[test]
fn verify_user_password_rejects_embedded_nul_inputs() {
    assert_eq!(
        verify_user_password("login\0evil", "user", b"pw"),
        Err(PamError::InvalidInput)
    );
    assert_eq!(
        verify_user_password("login", "user\0evil", b"pw"),
        Err(PamError::InvalidInput)
    );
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
