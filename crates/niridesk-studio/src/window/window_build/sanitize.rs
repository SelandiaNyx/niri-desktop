//! Whitespace-first Bidi and control-character sanitization for external strings rendered
//! inside Studio's window chrome (e.g. the headerbar `niri --version` badge).
//!
//! - **Owns**: Pure text normalization separating untrusted subprocess output from GTK labels.
//! - **Does NOT own**: Locale validation (`niridesk_design::validate_single_language_copy`) or
//!   badge phrasing (`nav_history::format_niri_version_badge`).
//! - **Safety invariant**: All whitespace (including `\r`, `\n`, `\t`, and non-ASCII spaces) is
//!   collapsed to single ASCII `' '` *before* `char::is_control()` runs, so line breaks and tabs
//!   never fuse adjacent tokens into a single spoofed identifier.

use niridesk_sys::text_sanitize::sanitize_single_line;

/// Upper bound on normalized `niri --version` characters rendered in the headerbar badge.
const MAX_NIRI_VERSION_CHARS: usize = 64;

/// Normalize external version output for display in the headerbar badge via the canonical
/// `niridesk_sys::text_sanitize::sanitize_single_line` bounded to `MAX_NIRI_VERSION_CHARS`.
pub(in crate::window) fn sanitize_niri_version_input(raw: &str) -> String {
    sanitize_single_line(raw, MAX_NIRI_VERSION_CHARS)
}
