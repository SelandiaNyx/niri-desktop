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

pub(super) use crate::domains::sanitize::sanitize_single_line as sanitize_display_text;

/// Validate an XDG `.desktop` identifier before invoking backend autostart, GPU, or CPU APIs.
pub(super) fn validate_app_desktop_id(desktop_id: &str) -> Result<(), String> {
    if desktop_id.chars().count() > MAX_DESKTOP_ID_CHARS {
        return Err(format!(
            "desktop_id exceeds maximum length of {MAX_DESKTOP_ID_CHARS} characters"
        ));
    }
    validate_desktop_id(desktop_id).map_err(|e| e.to_string())
}
