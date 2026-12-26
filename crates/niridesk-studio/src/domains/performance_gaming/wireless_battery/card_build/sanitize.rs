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

/// Re-export the canonical single-line whitespace-first bounded Bidi/control error sanitizer.
pub(super) use crate::domains::sanitize::sanitize_error_text as sanitize_toast_error_text;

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
