//! Whitespace-first bounded Bidi/control sanitization for Polkit toast error messages.
//!
//! - **Owns**: Normalizing untrusted error details emitted by `SystemOpsError` before displaying
//!   them inside Studio toast notifications, while reusing `hwmon_usb_power::format_polkit_err`
//!   for `PermissionDenied` cancellation copy.
//! - **Does NOT own**: Locale validation (`niridesk_design::validate_single_language_copy`) or
//!   device-row rendering (`super::super::snapshot_render`).
//! - **Safety invariant**: All whitespace (including `\r`, `\n`, `\t`, and non-ASCII spaces) is
//!   collapsed to single ASCII `' '` *before* `char::is_control()` runs, so line breaks and tabs
//!   never fuse adjacent tokens into a spoofed string. Output length is bounded inside the loop
//!   with `'…'` reserved on truncation.

use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::SystemOpsError;

use super::super::super::hwmon_usb_power::format_polkit_err;

/// Maximum characters preserved from an untrusted Polkit error payload in a toast message.
pub(super) const MAX_TOAST_ERR_CHARS: usize = 200;

/// Returns `true` for Unicode Bidi override/isolate/mark and zero-width format characters that
/// can reorder or hide glyphs in single-line toast notifications.
fn is_bidi_or_invisible_format(ch: char) -> bool {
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

/// Whitespace-first, in-loop bounded Bidi/control sanitizer for toast error text:
/// 1. Collapse `\r`, `\n`, `\t`, and Unicode whitespace into single ASCII `' '` first.
/// 2. Drop remaining control characters and Bidi/zero-width format characters.
/// 3. Bound allocation inside the loop to `max_chars` (reserving `'…'` on truncation).
pub(super) fn sanitize_toast_error_text(raw: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }
    let mut out = String::with_capacity(raw.len().min(max_chars.saturating_mul(4)));
    let mut out_len = 0_usize;
    let mut pending_space = false;
    let mut truncated = false;

    for ch in raw.chars() {
        // Collapse whitespace (including \r, \n, \t, NBSP) BEFORE is_control() so line breaks
        // separate tokens cleanly instead of fusing them together.
        if ch.is_whitespace() {
            if !out.is_empty() {
                pending_space = true;
            }
            continue;
        }
        if ch.is_control() || is_bidi_or_invisible_format(ch) {
            continue;
        }
        let need = usize::from(pending_space) + 1;
        if out_len.saturating_add(need) > max_chars {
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
        while out_len >= max_chars && out.pop().is_some() {
            out_len -= 1;
        }
        while out.ends_with(' ') {
            out.pop();
        }
        out.push('…');
    }
    out
}

/// Format a Polkit error for toast display:
/// - `PermissionDenied` delegates directly to `hwmon_usb_power::format_polkit_err`.
/// - All other variants sanitize `err.to_string()` via [`sanitize_toast_error_text`] before
///   attaching the localized single-language prefix, avoiding dangling separators when empty.
pub(super) fn format_safe_polkit_err(
    err: &SystemOpsError,
    cancel_zh: &'static str,
    cancel_en: &'static str,
    fail_zh: &'static str,
    fail_en: &'static str,
    loc: UiLocale,
) -> String {
    match err {
        SystemOpsError::PermissionDenied(_) => {
            format_polkit_err(err, cancel_zh, cancel_en, fail_zh, fail_en, loc)
        }
        other => {
            let detail = sanitize_toast_error_text(&other.to_string(), MAX_TOAST_ERR_CHARS);
            let prefix = tr(loc, fail_zh, fail_en);
            if detail.is_empty() {
                prefix.to_string()
            } else {
                match loc {
                    UiLocale::ZhCn => format!("{prefix}：{detail}"),
                    UiLocale::EnUs => format!("{prefix}: {detail}"),
                }
            }
        }
    }
}
