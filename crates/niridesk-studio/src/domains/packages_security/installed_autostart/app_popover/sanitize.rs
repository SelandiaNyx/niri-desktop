//! Visible application identity limits for the compact editor header. These
//! are display limits only. Always pass the original ID to the backend, which
//! owns the distinct XDG filename and preference key checks.
pub(super) const MAX_APP_TITLE_CHARS: usize = 128;
pub(super) const MAX_DESKTOP_ID_CHARS: usize = 128;
pub(super) use crate::domains::sanitize::sanitize_single_line as sanitize_display_text;
