//! Linux-PAM conversation callback trampoline and `libc`-heap response management.
//!
//! Owns `ConvContext`, `malloc_secret_cstr`, `password_conv_trampoline`, and `free_partial_responses`,
//! matching Linux-PAM's contract that `resp` arrays and `.resp` strings are allocated via `calloc`/
//! `malloc` and freed by `libpam` (or wiped and freed here on partial failure).
//! Does NOT drive PAM session lifecycle (`auth.rs`) or define ABI declarations (`ffi.rs`).
//! Security invariants: strips embedded NULs before copying secrets, caps `num_msg` to `1..=32`,
//! answers only `PAM_PROMPT_ECHO_OFF` (never leaking secrets to `PAM_PROMPT_ECHO_ON`), initializes
//! `*resp = NULL` on entry, bounds/sanitizes informational PAM messages (canonical 17-char Bidi +
//! control stripping), and volatile-zeroes partial secret copies via `secure_zero_slice` before
//! `libc::free`.

use std::ffi::{c_char, c_int, c_void};
use std::ptr;

use super::ffi::{
    PAM_BUF_ERR, PAM_CONV_ERR, PAM_ERROR_MSG, PAM_PROMPT_ECHO_OFF, PAM_SUCCESS, PAM_TEXT_INFO,
    pam_message, pam_response,
};
use super::secret::secure_zero_slice;

const MAX_PAM_MESSAGES: usize = 32;
const MAX_PAM_MSG_BYTES: usize = 1024;

fn is_bidi_format(ch: char) -> bool {
    matches!(
        ch,
        '\u{061C}'
            | '\u{200B}'..='\u{200F}'
            | '\u{202A}'..='\u{202E}'
            | '\u{2060}'
            | '\u{2066}'..='\u{2069}'
            | '\u{FEFF}'
    )
}

fn sanitize_pam_message(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        if ch == '\n' || ch == '\r' || ch == '\t' {
            out.push(' ');
        } else if ch.is_control() || is_bidi_format(ch) {
            continue;
        } else {
            out.push(ch);
        }
    }
    out.trim().to_string()
}

pub(super) struct ConvContext<'a> {
    pub(super) secret: &'a [u8],
    pub(super) messages: Vec<String>,
}

fn malloc_secret_cstr(secret: &[u8]) -> *mut c_char {
    // Strip any embedded NUL so the C string stays well-formed; allocate len + 1 on libc heap for libpam `free()`.
    let clean_len = secret.iter().position(|&b| b == 0).unwrap_or(secret.len());
    let Some(alloc_len) = clean_len.checked_add(1) else {
        return ptr::null_mut();
    };
    // SAFETY: `libc::malloc` with `alloc_len >= 1` allocates uninitialized heap memory owned by caller/libpam.
    let buf = unsafe { libc::malloc(alloc_len) }.cast::<u8>();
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

pub(super) unsafe extern "C" fn password_conv_trampoline(
    num_msg: c_int,
    msg: *mut *const pam_message,
    resp: *mut *mut pam_response,
    appdata_ptr: *mut c_void,
) -> c_int {
    if !resp.is_null() {
        // SAFETY: `resp` was verified non-null; initialize to NULL so error paths never leave stale pointers.
        unsafe {
            *resp = ptr::null_mut();
        }
    }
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
            PAM_PROMPT_ECHO_OFF => {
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
                if !item.msg.is_null() && ctx.messages.len() < MAX_PAM_MESSAGES {
                    // SAFETY: Non-null `item.msg` is a valid C string supplied by the PAM module;
                    // `strnlen` bounds inspection to `MAX_PAM_MSG_BYTES`.
                    let len = unsafe { libc::strnlen(item.msg, MAX_PAM_MSG_BYTES) };
                    // SAFETY: `item.msg` has at least `len` readable non-NUL bytes.
                    let bytes = unsafe { std::slice::from_raw_parts(item.msg.cast::<u8>(), len) };
                    let text = sanitize_pam_message(&String::from_utf8_lossy(bytes));
                    if !text.is_empty() && ctx.messages.try_reserve(1).is_ok() {
                        ctx.messages.push(text);
                    }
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
pub(super) unsafe fn free_partial_responses(replies: *mut pam_response, count: usize) {
    if replies.is_null() {
        return;
    }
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
