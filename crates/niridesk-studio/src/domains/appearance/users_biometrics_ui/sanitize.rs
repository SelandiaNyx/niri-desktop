//! Whitespace-first bounded Bidi/invisible/control-character sanitization helpers for
//! `appearance::users_biometrics_ui`.
//!
//! - **What this file owns**: The canonical 17-character Unicode Bidi/BOM/ZWSP format detector,
//!   [`sanitize_display_text`], [`sanitize_field_or_fallback`] and label limits.
//! - **Explicitly does NOT own**: GTK widgets, backend validation, or Polkit execution.
//! - **Safety & degradation boundaries**: Pure, side-effect-free, zero `unsafe`, zero panicking
//!   paths. Collapses `\r`, `\n`, `\t`, and non-control Unicode whitespace *before* stripping
//!   control and Bidi/format characters so neighboring tokens never fuse while preventing visual
//!   order spoofing in GTK labels, tooltips, dialogs, and toast banners. Raw backend inputs
//!   (such as usernames passed to Polkit) must never be replaced with sanitized output.

/// Maximum displayed scalar count (including trailing `'…'`) for local usernames.
pub(super) const MAX_USERNAME_CHARS: usize = 128;

/// Maximum displayed scalar count (including trailing `'…'`) for group labels.
pub(super) const MAX_GROUP_CHARS: usize = 64;

/// Maximum displayed scalar count (including trailing `'…'`) for login shell paths.
pub(super) const MAX_SHELL_CHARS: usize = 160;

/// Neutral fallback marker when a displayed field becomes empty after sanitization.
pub(super) const EMPTY_FIELD_FALLBACK: &str = "—";

/// Re-export canonical whitespace-first Bidi/control single-line sanitizer for user/biometrics UI.
pub(super) use crate::domains::sanitize::sanitize_single_line as sanitize_display_text;

/// Sanitize a required display field, returning [`EMPTY_FIELD_FALLBACK`] when nothing remains.
pub(super) fn sanitize_field_or_fallback(raw: &str, max_chars: usize) -> String {
    let safe = sanitize_display_text(raw, max_chars);
    if safe.is_empty() {
        EMPTY_FIELD_FALLBACK.to_string()
    } else {
        safe
    }
}
