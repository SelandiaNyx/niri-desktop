//! Display sanitization and finite numeric guards for `"input-fcitx5"` Tier 2 sections.
//!
//! - **Owns**:
//!   - [`sanitize_tooltip_display`]: re-export of [`crate::domains::sanitize::sanitize_single_line`]
//!     for tooltip strings.
//!   - [`apply_readonly_tooltip`]: applies sanitized read-only tooltips consistently across controls.
//!   - `PAGE_SIZE_*` adjustment constants and [`clamp_page_size_value`] non-finite float guard.
//! - **Does NOT own**: Backend Fcitx5 config keys, filesystem paths, or CLI payloads (all raw
//!   config identifiers such as `~/.config/fcitx5/config` and `Control+space` remain untouched).
//! - **Safety**: Pure helpers, zero `unsafe`, zero panicking paths, bounded character outputs.

use gtk4::prelude::*;

pub(super) use crate::domains::sanitize::sanitize_single_line as sanitize_tooltip_display;

/// Maximum displayed character count (including trailing `'…'`) for read-only tooltips.
pub(super) const RO_TIP_MAX_CHARS: usize = 160;

/// Valid candidate page size bounds and defaults matching `Fcitx5CoreConfig::page_size`.
pub(super) const PAGE_SIZE_MIN: f64 = 3.0;
pub(super) const PAGE_SIZE_MAX: f64 = 10.0;
pub(super) const PAGE_SIZE_DEFAULT: f64 = 7.0;
pub(super) const PAGE_SIZE_STEP: f64 = 1.0;

/// Defense-in-depth clamp for candidate page size rejecting `NaN` and infinities.
pub(super) fn clamp_page_size_value(raw: f64) -> f64 {
    if raw.is_finite() {
        raw.clamp(PAGE_SIZE_MIN, PAGE_SIZE_MAX)
    } else {
        PAGE_SIZE_DEFAULT
    }
}

/// Set a sanitized read-only preview tooltip when `ro` is active and text remains non-empty.
pub(super) fn apply_readonly_tooltip(widget: &impl IsA<gtk4::Widget>, ro: bool, ro_tip: &str) {
    if !ro {
        return;
    }
    let sanitized = sanitize_tooltip_display(ro_tip, RO_TIP_MAX_CHARS);
    if !sanitized.is_empty() {
        widget.set_tooltip_text(Some(&sanitized));
    }
}
