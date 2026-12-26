//! Pure Bidi/control display sanitization, save-error formatting, rule upsert helper, and live
//! Niri window filtering/sorting for `window_rules_ui::save_and_live`.
//!
//! - **Safety boundary**: [`sanitize_display_text`] is strictly for rendered labels, tooltips,
//!   toasts, and pre-filled display names. Raw `app_id` strings passed to regex anchoring stay
//!   unmodified so exact `^app_id$` matching semantics are preserved.
//! - **No GTK dependency**: All functions are pure Rust so they are unit-testable without a
//!   Wayland/GTK display server.

use niridesk_sys::{CustomWindowRule, NiriWindow};

pub(super) use crate::domains::sanitize::sanitize_single_line as sanitize_display_text;

/// Character cap for single-line IPC/validation error details embedded in status/toast copy.
pub(super) const STATUS_ERR_MAX_CHARS: usize = 256;
/// Character cap for displayed live window `app_id` labels and pre-filled rule names.
pub(super) const WINDOW_APP_ID_MAX_CHARS: usize = 128;
/// Character cap for displayed live window titles and tooltips.
pub(super) const WINDOW_TITLE_MAX_CHARS: usize = 256;

/// Format a base status message paired with a sanitized, length-capped error detail.
pub(super) fn format_save_error_message(base: &str, err: &str) -> String {
    let clean = sanitize_display_text(err, STATUS_ERR_MAX_CHARS);
    if clean.is_empty() {
        base.to_string()
    } else {
        format!("{base} ({clean})")
    }
}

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

/// Replace an existing rule matching `validated.id` in place, or append it as a new rule.
pub(super) fn upsert_window_rule(
    existing: &[CustomWindowRule],
    validated: CustomWindowRule,
) -> Vec<CustomWindowRule> {
    let mut next_rules = existing.to_vec();
    if let Some(slot) = next_rules.iter_mut().find(|r| r.id == validated.id) {
        *slot = validated;
    } else {
        next_rules.push(validated);
    }
    next_rules
}
