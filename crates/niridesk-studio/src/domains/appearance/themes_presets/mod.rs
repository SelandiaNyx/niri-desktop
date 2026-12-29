//! Domain 1 Sub-tab 1 (`"themes"`) — Structural Geometry Archetypes (`"appearance-archetypes"`)
//! and 19 WCAG AAA Color Presets, Polarity, Eye Care & Typography Preview (`"appearance-presets"`).
//!
//! - **Owns**: Thin module facade re-exporting [`build_archetypes_card`],
//!   [`format_geometry_badge`], and [`build_presets_card`], plus [`clamp_slider_pct`] guarding
//!   non-finite slider inputs.
//! - **Does NOT own**: Dock edge / language / motion toggles (`shell_layout.rs`), system fonts &
//!   icon/cursor themes (`fonts_sync/`), or identity/account (`identity_account/`).
//! - **Fault-isolation & synchronization**: All state mutations route through
//!   [`super::AppearanceSyncHooks`] so sibling sub-tabs and header toggles stay synchronized
//!   without re-entrant `RefCell` borrows, and deferred 150ms slider timers downgrade widget handles.

mod archetypes_card;
mod cairo_draw;
mod presets_card;
mod history;
use history::append_controls;

#[cfg(test)]
mod tests;

pub(super) use archetypes_card::build_archetypes_card;
#[cfg(test)]
pub(super) use archetypes_card::format_geometry_badge;
pub(super) use presets_card::build_presets_card;

pub(super) const OPACITY_PCT_MIN: f64 = 65.0;
pub(super) const OPACITY_PCT_MAX: f64 = 100.0;
pub(super) const OPACITY_PCT_DEFAULT: f64 = 95.0;
pub(super) const FONT_SCALE_PCT_MIN: f64 = 85.0;
pub(super) const FONT_SCALE_PCT_MAX: f64 = 135.0;
pub(super) const FONT_SCALE_PCT_DEFAULT: f64 = 100.0;

/// Round and clamp a percentage slider reading while safely falling back on `NaN`, `±Inf`,
/// or swapped/non-finite bounds.
pub(super) fn clamp_slider_pct(raw: f64, min: f64, max: f64, fallback: f64) -> f64 {
    let (lo, hi) = if min.is_finite() && max.is_finite() {
        if min <= max { (min, max) } else { (max, min) }
    } else {
        (0.0, 100.0)
    };
    if raw.is_finite() {
        raw.round().clamp(lo, hi)
    } else if fallback.is_finite() {
        fallback.round().clamp(lo, hi)
    } else {
        lo
    }
}

/// Convert a raw opacity percentage slider reading into a finite override ratio in `[0.65, 1.0]`.
pub(super) fn opacity_ratio_from_slider(raw_pct: f64) -> f32 {
    (clamp_slider_pct(raw_pct, OPACITY_PCT_MIN, OPACITY_PCT_MAX, OPACITY_PCT_DEFAULT) as f32)
        / 100.0
}

/// Convert a raw font-scale percentage slider reading into a finite scale ratio in `[0.85, 1.35]`.
pub(super) fn font_scale_from_slider(raw_pct: f64) -> f32 {
    (clamp_slider_pct(
        raw_pct,
        FONT_SCALE_PCT_MIN,
        FONT_SCALE_PCT_MAX,
        FONT_SCALE_PCT_DEFAULT,
    ) as f32)
        / 100.0
}
