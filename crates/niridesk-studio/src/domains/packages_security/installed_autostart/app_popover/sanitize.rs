//! Display-text sanitization and desktop ID validation helpers for `app_popover`.
//!
//! - **Owns**: Stripping Unicode Bidi formatting and control characters while collapsing
//!   `\r`/`\n`/`\t` and whitespace runs *before* `char::is_control()`, safe ellipsis truncation
//!   with trailing-space trimming, and defense-in-depth `validate_desktop_id` wrapping.
//! - **Does NOT own**: Backend filesystem writes or GTK widget construction.
//! - **Safety**: Raw untrusted `.desktop` metadata and backend error strings must pass through
//!   `sanitize_display_text` before rendering in labels or toasts; raw `desktop_id` values must
//!   pass `validate_app_desktop_id` before any backend persistence call.

use niridesk_sys::validate_desktop_id;

pub(super) const MAX_APP_TITLE_CHARS: usize = 128;
pub(super) const MAX_DESKTOP_ID_CHARS: usize = 128;
pub(super) const MAX_ERROR_CHARS: usize = 200;

fn is_bidi_format_char(c: char) -> bool {
    matches!(
        c,
        '\u{061C}'
            | '\u{200B}'..='\u{200F}'
            | '\u{202A}'..='\u{202E}'
            | '\u{2060}'
            | '\u{2066}'..='\u{2069}'
            | '\u{FEFF}'
    )
}

/// Sanitize untrusted single-line UI text: collapse `\r`, `\n`, `\t`, and Unicode whitespace runs
/// to a single ASCII space *before* filtering `char::is_control()`, strip Unicode Bidi formatting
/// characters and remaining control characters, trim leading/trailing spaces, and truncate to at
/// most `max_chars` Unicode scalar values (trimming any trailing space immediately before `'…'`).
pub(super) fn sanitize_display_text(raw: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }

    let mut out = String::new();
    let mut out_len = 0_usize;
    let mut pending_space = false;
    let mut truncated = false;

    for ch in raw.chars() {
        // Collapse CR/LF/TAB and all Unicode whitespace BEFORE `is_control()` so line breaks and
        // tabs become word separators instead of gluing adjacent tokens together.
        if matches!(ch, '\r' | '\n' | '\t') || ch.is_whitespace() {
            if out_len > 0 {
                pending_space = true;
            }
            continue;
        }
        if is_bidi_format_char(ch) || ch.is_control() {
            continue;
        }

        let need = usize::from(pending_space) + 1;
        if out_len + need > max_chars {
            truncated = true;
            break;
        }
        if pending_space {
            out.push(' ');
            out_len += 1;
            pending_space = false;
        }
        out.push(ch);
        out_len += 1;
    }

    if truncated {
        if max_chars == 1 {
            out.clear();
            out.push('…');
        } else {
            while out_len >= max_chars && out.pop().is_some() {
                out_len -= 1;
            }
            while out.ends_with(' ') {
                out.pop();
            }
            out.push('…');
        }
    }

    out
}

/// Validate an XDG `.desktop` identifier before invoking backend autostart, GPU, or CPU APIs.
pub(super) fn validate_app_desktop_id(desktop_id: &str) -> Result<(), String> {
    validate_desktop_id(desktop_id).map_err(|e| e.to_string())
}
