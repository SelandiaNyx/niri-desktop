//! Panic-payload extraction and bounded Unicode Bidi / control-character sanitization
//! for daemon error logs and IPC `ErrorCode::InternalError` responses.
//!
//! ## What This Module Owns
//! - [`extract_panic_message`]: safely downcasts `catch_unwind` panic payloads (`&str` / `String`)
//!   and routes them through [`sanitize_panic_message`] with a safe fallback when empty or opaque.
//! - [`sanitize_panic_message`]: collapses whitespace *before* stripping NUL, ASCII/C1 control
//!   characters, and Unicode Bidi override/isolate marks, then truncates on UTF-8 char boundaries.
//!
//! ## What This Module Does NOT Own
//! - User-facing UI translation strings (`niridesk_design::tr`) or notification/toast sanitization.
//!
//! ## Security Rationale
//! - Recovering from a panic inside a malformed IPC/UI handler must not emit raw terminal escape
//!   sequences, Trojan-Source Bidi overrides, or unbounded strings into journald or IPC clients.

use std::any::Any;

/// Maximum UTF-8 byte length retained for recovered panic messages in logs and IPC errors.
pub(super) const MAX_PANIC_MSG_BYTES: usize = 512;

/// Return `true` for Unicode bidirectional mark, embedding, override, or isolate characters
/// that can spoof rendered diagnostics or terminal logs (Trojan Source class).
const fn is_bidi_format_char(ch: char) -> bool {
    matches!(
        ch,
        '\u{061C}' | '\u{200B}'..='\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2060}' | '\u{2066}'..='\u{2069}' | '\u{FEFF}'
    )
}

/// Sanitize a raw diagnostic/panic string for safe logging and IPC reporting.
///
/// Whitespace collapsing intentionally runs *before* control/NUL/Bidi removal so tabs and
/// newlines become single spaces instead of concatenating adjacent words, while embedded Bidi
/// overrides and non-whitespace controls are dropped cleanly without inserting bogus spaces.
pub(super) fn sanitize_panic_message(raw: &str, max_bytes: usize) -> String {
    if max_bytes == 0 || raw.is_empty() {
        return String::new();
    }
    let mut out = String::with_capacity(raw.len().min(max_bytes));
    let mut pending_space = false;

    for ch in raw.chars() {
        // Collapse whitespace first (covers ASCII space, tab, CR/LF, and Unicode whitespace).
        if ch.is_whitespace() {
            if !out.is_empty() {
                pending_space = true;
            }
            continue;
        }
        if ch == '\0' || ch.is_control() || is_bidi_format_char(ch) {
            continue;
        }
        let ch_len = ch.len_utf8();
        let sep_len = usize::from(pending_space);
        if out.len().saturating_add(sep_len).saturating_add(ch_len) > max_bytes {
            break;
        }
        if pending_space {
            out.push(' ');
            pending_space = false;
        }
        out.push(ch);
    }

    out
}

/// Extract a sanitized, byte-bounded message from a `std::panic::catch_unwind` payload.
pub(super) fn extract_panic_message(payload: &(dyn Any + Send), fallback: &str) -> String {
    let raw = payload
        .downcast_ref::<&str>()
        .copied()
        .or_else(|| payload.downcast_ref::<String>().map(String::as_str));
    match raw {
        Some(text) => {
            let clean = sanitize_panic_message(text, MAX_PANIC_MSG_BYTES);
            if clean.is_empty() {
                fallback.to_string()
            } else {
                clean
            }
        }
        None => fallback.to_string(),
    }
}
