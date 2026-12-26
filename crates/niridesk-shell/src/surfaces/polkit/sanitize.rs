//! Text sanitization for untrusted Polkit authentication prompt fields.
//!
//! Strips control characters (NUL, C0/C1) and Unicode Bidi overrides/isolates/marks that
//! could spoof dialog wording or layout, collapses whitespace, trims leading/trailing spaces,
//! and truncates to a bounded character count with `'…'`.
//!
//! Safety boundary: only used for UI display labels/tooltips/dropdown display entries.
//! Callers MUST retain the raw `PolkitAuthPrompt` for `SubmitPolkitAuth` so PAM/polkitd
//! receives verbatim cookies and usernames.

use niridesk_sys::text_sanitize::sanitize_single_line;

pub(super) const MAX_POLKIT_MESSAGE_CHARS: usize = 320;
pub(super) const MAX_POLKIT_ACTION_ID_CHARS: usize = 160;
pub(super) const MAX_POLKIT_USERNAME_CHARS: usize = 64;
pub(super) const MAX_POLKIT_ERROR_CHARS: usize = 240;

/// Sanitize untrusted Polkit text for safe single-line/wrapped GTK label display.
///
/// - Strips C0/C1 control characters (`\0`, ESC, DEL, C1) and Unicode Bidi formatting marks.
/// - Converts `\r`, `\n`, `\t`, and Unicode whitespace runs into a single ASCII space.
/// - Trims leading and trailing whitespace.
/// - Truncates to at most `max_chars` Unicode scalar values, appending `'…'` when truncated.
pub(super) fn sanitize_polkit_text(raw: &str, max_chars: usize) -> String {
    sanitize_single_line(raw, max_chars)
}
