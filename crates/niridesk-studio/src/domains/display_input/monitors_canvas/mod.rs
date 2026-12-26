//! Domain 3 Submodule — Interactive Multi-Monitor Spatial Canvas & 10s Auto-Revert
//! (`display-canvas` inside Sub-Tab 1 `"monitors"`).
//!
//! Decomposed into cohesive leaf submodules:
//! - `model`: `EditableMonitor` view-model, EDID selector hints, KDL VRR parser, and diff helpers.
//! - `canvas_draw`: Cairo multi-monitor topology renderer and 4px grid drag snapping math.
//! - `apply_revert`: Live Niri IPC output dispatch and 10-second safety auto-revert overlay.
//! - `card_ui`: Widget construction for the card header, drawing area, and per-output controls.
//! - `card_wire`: Drag gesture, control sync, off-thread KDL hydration, and Apply button wiring.
//! - `tests`: Unit tests for `EditableMonitor`, drag snapping, diffs, and KDL parsing.
//!
//! - **Explicitly does NOT touch**: Never writes `conf/input.kdl` or `conf/desktop-settings.kdl`,
//!   never hardcodes physical monitor connector names, and never invokes Niri IPC in `read_only_mode`.

mod apply_revert;
mod canvas_draw;
mod card_ui;
mod card_wire;
mod model;
#[cfg(test)]
mod tests;

pub(in crate::domains::display_input) use apply_revert::sanitize_error_text;
pub(in crate::domains::display_input) use card_ui::build_monitors_canvas_card;
pub(in crate::domains::display_input) use model::initial_monitors_and_hero_summary;
