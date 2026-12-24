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

#[cfg(test)]
mod tests;

pub(super) use archetypes_card::build_archetypes_card;
#[cfg(test)]
pub(super) use archetypes_card::format_geometry_badge;
pub(super) use presets_card::build_presets_card;

/// Round and clamp a percentage slider reading while safely falling back on `NaN` or `±Inf`.
pub(super) fn clamp_slider_pct(raw: f64, min: f64, max: f64, fallback: f64) -> f64 {
    if !raw.is_finite() {
        fallback.clamp(min, max)
    } else {
        raw.round().clamp(min, max)
    }
}
