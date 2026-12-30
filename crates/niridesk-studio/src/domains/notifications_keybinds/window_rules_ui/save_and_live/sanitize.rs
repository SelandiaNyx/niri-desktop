//! Pure Bidi/control display sanitization, and live
//! Niri window filtering/sorting for `window_rules_ui::save_and_live`.
//!
//! - **Safety boundary**: [`sanitize_display_text`] is strictly for rendered labels, tooltips,
//!   toasts, and pre-filled display names. Raw `app_id` strings passed to regex anchoring stay
//!   unmodified so exact `^app_id$` matching semantics are preserved.
//! - **No GTK dependency**: All functions are pure Rust so they are unit-testable without a
//!   Wayland/GTK display server.

use niridesk_sys::NiriWindow;

pub(super) use crate::domains::sanitize::sanitize_single_line as sanitize_display_text;

/// Character cap for displayed live window `app_id` labels and pre-filled rule names.
pub(super) const WINDOW_APP_ID_MAX_CHARS: usize = 128;
/// Character cap for displayed live window titles and tooltips.
pub(super) const WINDOW_TITLE_MAX_CHARS: usize = 256;

/// Drop live windows without a visible `app_id` (blank, whitespace-only, or pure Bidi/control)
/// and sort focused windows first, then lexicographically by `app_id`, then by window `id`.
pub(super) fn filter_and_sort_live_windows(mut windows: Vec<NiriWindow>) -> Vec<NiriWindow> {
    windows.retain(|w| {
        w.app_id
            .as_deref()
            .is_some_and(|s| !sanitize_display_text(s, WINDOW_APP_ID_MAX_CHARS).is_empty())
    });
    windows.sort_by(|a, b| {
        b.is_focused
            .cmp(&a.is_focused)
            .then_with(|| a.app_id.cmp(&b.app_id))
            .then_with(|| a.id.cmp(&b.id))
    });
    windows
}
