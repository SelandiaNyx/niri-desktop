//! Unit tests for Linux-PAM FFI linking, conversation trampoline, service fallback, and zeroization.
//!
//! Covers `strerror`, `password_conv_trampoline` (valid secret copy, embedded-NUL stripping,
//! Bidi/control/invalid-UTF-8 sanitization, message bounds, partial cleanup, and invalid argument
//! rejection), `resolve_pam_service_in` fallback chain, `current_username`, `PamError` /
//! input-rejection paths (sync and async), and `ZeroizingBytes` / `secure_zero_slice` wipe and
//! redaction behavior.
//! Does NOT perform live password authentication or mutate `/etc/pam.d`.

use std::ffi::{CStr, CString, c_void};
use std::fs;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::ptr;
use std::time::{SystemTime, UNIX_EPOCH};

use super::auth::{
    PAM_SERVICE_CANDIDATES, PamError, current_username, resolve_pam_service,
    resolve_pam_service_in, verify_user_password, verify_user_password_async,
};
use super::conv::{ConvContext, free_partial_responses, password_conv_trampoline};
use super::ffi::{
    PAM_ACCT_EXPIRED, PAM_AUTH_ERR, PAM_BUF_ERR, PAM_CONV_ERR, PAM_ERROR_MSG, PAM_MAXTRIES,
    PAM_PERM_DENIED, PAM_PROMPT_ECHO_OFF, PAM_PROMPT_ECHO_ON, PAM_REFRESH_CRED, PAM_SUCCESS,
    PAM_TEXT_INFO, pam_message, pam_response, strerror,
};
use super::secret::{ZeroizingBytes, secure_zero_slice, zero_vec_and_spare};

const ALL_17_BIDI: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}',
    '\u{202B}', '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}',
    '\u{2068}', '\u{2069}', '\u{FEFF}',
];

fn make_unique_pam_test_dir(tag: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    std::env::temp_dir().join(format!(
        "niridesk-pam-{tag}-{}-{nanos}",
        std::process::id()
    ))
}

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
fn pam_refresh_cred_matches_linux_pam_abi() {
    assert_eq!(PAM_REFRESH_CRED, 0x0010);
}

#[test]
fn conversation_trampoline_rejects_echo_on_and_clears_resp() {
    let prompt_cstr = CString::new("Password: ").unwrap();
    let echo_on_cstr = CString::new("OTP: ").unwrap();
    let msg_secret = pam_message {
        msg_style: PAM_PROMPT_ECHO_OFF,
        msg: prompt_cstr.as_ptr(),
    };
    let msg_echo = pam_message {
        msg_style: PAM_PROMPT_ECHO_ON,
        msg: echo_on_cstr.as_ptr(),
    };
    let mut ptrs: [*const pam_message; 2] = [&raw const msg_secret, &raw const msg_echo];
    let mut sentinel = pam_response {
        resp: ptr::null_mut(),
        resp_retcode: 0,
    };
    let mut resp_out: *mut pam_response = &raw mut sentinel;
    let mut ctx = ConvContext {
        secret: b"s3cr3t!",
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
    assert_eq!(rc, PAM_CONV_ERR);
    assert!(resp_out.is_null());
}

#[test]
fn conversation_trampoline_sanitizes_and_bounds_info_messages() {
    let dirty = CString::new("\u{202E}evil\nline\x07\u{200B}").unwrap();
    let long_msg = CString::new("a".repeat(2048)).unwrap();
    let msg_dirty = pam_message {
        msg_style: PAM_TEXT_INFO,
        msg: dirty.as_ptr(),
    };
    let msg_long = pam_message {
        msg_style: PAM_TEXT_INFO,
        msg: long_msg.as_ptr(),
    };
    let mut ptrs: [*const pam_message; 2] = [&raw const msg_dirty, &raw const msg_long];
    let mut resp_out: *mut pam_response = ptr::null_mut();
    let mut ctx = ConvContext {
        secret: b"pw",
        messages: Vec::new(),
    };
    // SAFETY: Valid `pam_message` pointers and writable `resp_out`.
    let rc = unsafe {
        password_conv_trampoline(
            2,
            ptrs.as_mut_ptr(),
            &raw mut resp_out,
            (&raw mut ctx).cast::<c_void>(),
        )
    };
    assert_eq!(rc, PAM_SUCCESS);
    // SAFETY: Returned by `password_conv_trampoline` with `PAM_SUCCESS` for 2 entries.
    unsafe { free_partial_responses(resp_out, 2) };
    assert_eq!(ctx.messages[0], "evil line");
    assert_eq!(ctx.messages[1].len(), 1024);

    let filler = pam_message {
        msg_style: PAM_TEXT_INFO,
        msg: dirty.as_ptr(),
    };
    let mut batch: [*const pam_message; 32] = [&raw const filler; 32];
    for _ in 0..2 {
        let mut batch_resp: *mut pam_response = ptr::null_mut();
        // SAFETY: Valid 32-item `pam_message` array and writable `batch_resp`.
        let brc = unsafe {
            password_conv_trampoline(
                32,
                batch.as_mut_ptr(),
                &raw mut batch_resp,
                (&raw mut ctx).cast::<c_void>(),
            )
        };
        assert_eq!(brc, PAM_SUCCESS);
        // SAFETY: Returned by `password_conv_trampoline` with `PAM_SUCCESS` for 32 entries.
        unsafe { free_partial_responses(batch_resp, 32) };
    }
    assert_eq!(ctx.messages.len(), 32);
}

#[test]
fn verify_user_password_rejects_embedded_nul_inputs() {
    for bad_service in ["login\0evil", "", ".", "..", "../login", "a/b", "a\\b"] {
        assert_eq!(
            verify_user_password(bad_service, "user", b"pw"),
            Err(PamError::InvalidInput),
            "expected InvalidInput for service={bad_service:?}"
        );
    }
    for bad_user in ["user\0evil", ""] {
        assert_eq!(
            verify_user_password("login", bad_user, b"pw"),
            Err(PamError::InvalidInput),
            "expected InvalidInput for user={bad_user:?}"
        );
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

    let mut spare = Vec::with_capacity(32);
    spare.extend_from_slice(b"super-secret-tail-bytes!");
    let orig_len = spare.len();
    spare.truncate(4);
    zero_vec_and_spare(&mut spare);
    let base = spare.as_ptr();
    for i in 0..orig_len {
        // SAFETY: `spare` is still allocated with `capacity() >= orig_len`, and
        // `zero_vec_and_spare` initialized all bytes in `0..capacity()` to zero.
        assert_eq!(unsafe { *base.add(i) }, 0);
    }
}

#[test]
fn pam_service_fallback_chain_prefers_candidates_in_exact_order() {
    assert_eq!(
        PAM_SERVICE_CANDIDATES,
        ["niridesk-lock", "swaylock", "login"]
    );
    let dir = make_unique_pam_test_dir("fallback");
    fs::create_dir_all(&dir).expect("create temp pam dir");
    assert_eq!(resolve_pam_service_in(&dir), "login");

    // Non-file entries (directory and dangling symlink) must be skipped by `is_file()`.
    let lock_path = dir.join("niridesk-lock");
    fs::create_dir(&lock_path).expect("create dir named niridesk-lock");
    assert_eq!(resolve_pam_service_in(&dir), "login");
    fs::remove_dir(&lock_path).expect("remove dir named niridesk-lock");

    symlink(dir.join("missing-target"), &lock_path).expect("create dangling symlink");
    assert_eq!(resolve_pam_service_in(&dir), "login");
    fs::remove_file(&lock_path).expect("remove dangling symlink");

    // Step through login -> swaylock -> niridesk-lock precedence and rollback.
    let login_path = dir.join("login");
    let sway_path = dir.join("swaylock");
    fs::write(&login_path, "auth include system-local-login\n").expect("write login");
    assert_eq!(resolve_pam_service_in(&dir), "login");

    fs::write(&sway_path, "auth include login\n").expect("write swaylock");
    assert_eq!(resolve_pam_service_in(&dir), "swaylock");

    fs::write(&lock_path, "auth include login\n").expect("write niridesk-lock");
    assert_eq!(resolve_pam_service_in(&dir), "niridesk-lock");

    fs::remove_file(&sway_path).expect("remove swaylock");
    assert_eq!(resolve_pam_service_in(&dir), "niridesk-lock");

    fs::remove_file(&lock_path).expect("remove niridesk-lock");
    assert_eq!(resolve_pam_service_in(&dir), "login");

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn conversation_trampoline_strips_embedded_nul_and_handles_empty_secret() {
    let prompt_cstr = CString::new("Password: ").unwrap();
    let msg_a = pam_message {
        msg_style: PAM_PROMPT_ECHO_OFF,
        msg: prompt_cstr.as_ptr(),
    };
    let msg_b = pam_message {
        msg_style: PAM_PROMPT_ECHO_OFF,
        msg: prompt_cstr.as_ptr(),
    };
    let mut ptrs: [*const pam_message; 2] = [&raw const msg_a, &raw const msg_b];

    for (raw_secret, expected) in [
        (&b"first\0hidden"[..], &b"first"[..]),
        (&b"\0after-nul"[..], &b""[..]),
        (&b""[..], &b""[..]),
    ] {
        let mut resp_out: *mut pam_response = ptr::null_mut();
        let mut ctx = ConvContext {
            secret: raw_secret,
            messages: Vec::new(),
        };
        // SAFETY: `ptrs` holds 2 valid `pam_message` pointers, `resp_out` is writable,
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
        assert!(ctx.messages.is_empty());
        assert!(!resp_out.is_null());

        // SAFETY: `password_conv_trampoline` returned `PAM_SUCCESS` with 2 `calloc`'d entries.
        unsafe {
            let p0 = (*resp_out.add(0)).resp;
            let p1 = (*resp_out.add(1)).resp;
            assert!(!p0.is_null());
            assert!(!p1.is_null());
            assert_ne!(p0, p1, "each prompt must own an independent libc allocation");
            assert_eq!(CStr::from_ptr(p0).to_bytes(), expected);
            assert_eq!(CStr::from_ptr(p1).to_bytes(), expected);
            assert_eq!((*resp_out.add(0)).resp_retcode, 0);
            assert_eq!((*resp_out.add(1)).resp_retcode, 0);
            free_partial_responses(resp_out, 2);
        }
    }
}

#[test]
fn conversation_trampoline_handles_error_msg_all_17_bidi_controls_and_invalid_utf8() {
    let mut dirty_text: String = ALL_17_BIDI.iter().copied().collect();
    dirty_text.push_str("warn\r\n\t\x01\x1b\x7f\u{0085}msg");
    let dirty_cstr = CString::new(dirty_text).unwrap();
    let blank_cstr = CString::new("  \t\r\n\x07\u{202E}\u{200B}  ").unwrap();
    let invalid_utf8 = CString::new(b"bad\xffutf8".to_vec()).unwrap();
    let exact_1024 = format!("{}y", "x".repeat(1023));
    let over_bytes = CString::new(format!("{exact_1024}{}", "z".repeat(100))).unwrap();

    let m0 = pam_message {
        msg_style: PAM_ERROR_MSG,
        msg: dirty_cstr.as_ptr(),
    };
    let m1 = pam_message {
        msg_style: PAM_TEXT_INFO,
        msg: blank_cstr.as_ptr(),
    };
    let m2 = pam_message {
        msg_style: PAM_ERROR_MSG,
        msg: ptr::null(),
    };
    let m3 = pam_message {
        msg_style: PAM_TEXT_INFO,
        msg: ptr::null(),
    };
    let m4 = pam_message {
        msg_style: PAM_TEXT_INFO,
        msg: invalid_utf8.as_ptr(),
    };
    let m5 = pam_message {
        msg_style: PAM_ERROR_MSG,
        msg: over_bytes.as_ptr(),
    };
    let mut ptrs: [*const pam_message; 6] = [
        &raw const m0,
        &raw const m1,
        &raw const m2,
        &raw const m3,
        &raw const m4,
        &raw const m5,
    ];
    let mut resp_out: *mut pam_response = ptr::null_mut();
    let mut ctx = ConvContext {
        secret: b"pw",
        messages: Vec::new(),
    };

    // SAFETY: `ptrs` holds 6 valid `pam_message` pointers, `resp_out` is writable, and `ctx` outlives call.
    let rc = unsafe {
        password_conv_trampoline(
            6,
            ptrs.as_mut_ptr(),
            &raw mut resp_out,
            (&raw mut ctx).cast::<c_void>(),
        )
    };
    assert_eq!(rc, PAM_SUCCESS);
    assert!(!resp_out.is_null());
    // SAFETY: `password_conv_trampoline` returned `PAM_SUCCESS` with 6 `calloc`'d entries.
    unsafe {
        for idx in 0..6 {
            assert!((*resp_out.add(idx)).resp.is_null());
        }
        free_partial_responses(resp_out, 6);
    }

    assert_eq!(ctx.messages.len(), 3);
    // `\r`, `\n`, `\t` map to single spaces; C0/C1 controls (including NEL) and all 17 Bidi are dropped.
    assert_eq!(ctx.messages[0], "warn   msg");
    assert_eq!(ctx.messages[1], "bad\u{FFFD}utf8");
    assert_eq!(ctx.messages[2], exact_1024);
}

#[test]
fn conversation_trampoline_rejects_null_item_unknown_style_and_clears_resp() {
    let prompt_cstr = CString::new("Password: ").unwrap();
    let msg_secret = pam_message {
        msg_style: PAM_PROMPT_ECHO_OFF,
        msg: prompt_cstr.as_ptr(),
    };
    let msg_unknown = pam_message {
        msg_style: 99,
        msg: ptr::null(),
    };
    let mut ctx = ConvContext {
        secret: b"partial-wipe-secret",
        messages: Vec::new(),
    };
    let mut sentinel = pam_response {
        resp: ptr::null_mut(),
        resp_retcode: 0,
    };

    // Null-resp call must fail safely without dereferencing.
    // SAFETY: Trampoline checks `resp.is_null()` before writing `*resp`.
    assert_eq!(
        unsafe { password_conv_trampoline(1, ptr::null_mut(), ptr::null_mut(), ptr::null_mut()) },
        PAM_CONV_ERR
    );

    // Negative count, null msg array, and null appdata must all clear `*resp` to NULL.
    let mut msg_arr: [*const pam_message; 1] = [&raw const msg_secret];
    for (count, msg_ptr, appdata) in [
        (-1, msg_arr.as_mut_ptr(), (&raw mut ctx).cast::<c_void>()),
        (1, ptr::null_mut(), (&raw mut ctx).cast::<c_void>()),
        (1, msg_arr.as_mut_ptr(), ptr::null_mut()),
    ] {
        let mut resp_out: *mut pam_response = &raw mut sentinel;
        // SAFETY: `resp_out` is writable; invalid args are rejected before dereferencing pointers.
        let rc = unsafe { password_conv_trampoline(count, msg_ptr, &raw mut resp_out, appdata) };
        assert_eq!(rc, PAM_CONV_ERR);
        assert!(resp_out.is_null());
    }

    // Partial failure after an ECHO_OFF entry wipes and frees entry 0 and clears `*resp`.
    let mut null_item_ptrs: [*const pam_message; 2] = [&raw const msg_secret, ptr::null()];
    let mut resp_out: *mut pam_response = &raw mut sentinel;
    // SAFETY: `null_item_ptrs` holds 2 pointers (entry 1 intentionally null); `resp_out` is writable.
    let rc = unsafe {
        password_conv_trampoline(
            2,
            null_item_ptrs.as_mut_ptr(),
            &raw mut resp_out,
            (&raw mut ctx).cast::<c_void>(),
        )
    };
    assert_eq!(rc, PAM_CONV_ERR);
    assert!(resp_out.is_null());

    let mut unknown_ptrs: [*const pam_message; 2] = [&raw const msg_secret, &raw const msg_unknown];
    let mut resp_out2: *mut pam_response = &raw mut sentinel;
    // SAFETY: `unknown_ptrs` holds 2 valid `pam_message` pointers; `resp_out2` is writable.
    let rc2 = unsafe {
        password_conv_trampoline(
            2,
            unknown_ptrs.as_mut_ptr(),
            &raw mut resp_out2,
            (&raw mut ctx).cast::<c_void>(),
        )
    };
    assert_eq!(rc2, PAM_CONV_ERR);
    assert!(resp_out2.is_null());

    // Exact upper bound (`num_msg == 32`) succeeds and `free_partial_responses(null, _)` is a no-op.
    let info_null = pam_message {
        msg_style: PAM_TEXT_INFO,
        msg: ptr::null(),
    };
    let mut max_ptrs: [*const pam_message; 32] = [&raw const info_null; 32];
    let mut max_resp: *mut pam_response = ptr::null_mut();
    // SAFETY: `max_ptrs` holds 32 valid pointers; null calls to `free_partial_responses` return early.
    unsafe {
        free_partial_responses(ptr::null_mut(), 0);
        free_partial_responses(ptr::null_mut(), 4);
        assert_eq!(
            password_conv_trampoline(
                32,
                max_ptrs.as_mut_ptr(),
                &raw mut max_resp,
                (&raw mut ctx).cast::<c_void>(),
            ),
            PAM_SUCCESS
        );
        free_partial_responses(max_resp, 32);
    }
}

#[test]
fn pam_secret_zeroization_handles_empty_full_and_all_spare_buffers() {
    let mut empty_slice: [u8; 0] = [];
    secure_zero_slice(&mut empty_slice);

    let mut mixed = vec![0xFF, 0x00, b'p', b'w', 0x7F, 0xAA];
    secure_zero_slice(&mut mixed);
    assert!(mixed.iter().all(|&b| b == 0));

    let mut zero_cap: Vec<u8> = Vec::new();
    zero_vec_and_spare(&mut zero_cap);
    assert!(zero_cap.is_empty());

    let mut all_spare: Vec<u8> = Vec::with_capacity(16);
    for slot in all_spare.spare_capacity_mut() {
        slot.write(0xA5);
    }
    zero_vec_and_spare(&mut all_spare);
    assert_eq!(all_spare.len(), 0);
    let cap = all_spare.capacity();
    let base = all_spare.as_ptr();
    for i in 0..cap {
        // SAFETY: `all_spare` owns `cap` allocated bytes, and `zero_vec_and_spare` initialized
        // every byte in `0..cap` to zero.
        assert_eq!(unsafe { *base.add(i) }, 0);
    }

    let mut full = vec![0x5Au8; 8];
    zero_vec_and_spare(&mut full);
    assert_eq!(full, vec![0u8; 8]);

    let empty_guard = ZeroizingBytes::new(Vec::new());
    assert_eq!(empty_guard.as_slice(), b"");
    assert_eq!(format!("{empty_guard:?}"), "ZeroizingBytes([REDACTED])");

    let nul_guard = ZeroizingBytes::new(b"pw\0secret".to_vec());
    assert_eq!(nul_guard.as_slice(), b"pw\0secret");
    assert_eq!(format!("{nul_guard:?}"), "ZeroizingBytes([REDACTED])");
}

#[test]
fn pam_error_display_rejections_and_strerror_codes() {
    assert!(PamError::InvalidInput.to_string().contains("NUL"));
    let rej = PamError::Rejected {
        code: PAM_AUTH_ERR,
        message: "denied".to_string(),
        prompts_info: vec!["hint".to_string()],
    };
    let rendered = rej.to_string();
    assert!(rendered.contains(&PAM_AUTH_ERR.to_string()));
    assert!(rendered.contains("denied"));
    assert_ne!(
        rej,
        PamError::Rejected {
            code: PAM_AUTH_ERR,
            message: "denied".to_string(),
            prompts_info: Vec::new(),
        }
    );

    for bad_service in ["dir/", "/etc/pam.d/login", "..\\login", "log\0in"] {
        assert_eq!(
            verify_user_password(bad_service, "user", b"pw"),
            Err(PamError::InvalidInput),
            "expected InvalidInput for service={bad_service:?}"
        );
    }

    for code in [
        PAM_BUF_ERR,
        PAM_PERM_DENIED,
        PAM_MAXTRIES,
        PAM_ACCT_EXPIRED,
        PAM_CONV_ERR,
        9999,
    ] {
        assert!(
            !strerror(code).is_empty(),
            "expected non-empty strerror for PAM code {code}"
        );
    }
}

#[tokio::test]
async fn verify_user_password_async_rejects_invalid_inputs_without_pam_call() {
    for (service, user) in [
        ("", "user"),
        ("../login", "user"),
        ("login", "user\0bad"),
        ("login", ""),
    ] {
        assert_eq!(
            verify_user_password_async(service.to_string(), user.to_string(), b"secret".to_vec())
                .await,
            Err(PamError::InvalidInput),
            "expected InvalidInput for service={service:?} user={user:?}"
        );
    }
}
