//! Domain 3 Submodule — Interactive Multi-Monitor Spatial Canvas & 10s Auto-Revert
//! (`display-canvas` inside Sub-Tab 1 `"monitors"`).
//!
//! Decomposed into cohesive leaf submodules:
//! - `model`: `EditableMonitor` view-model, EDID selector hints, typed preview requests, and diff helpers.
//! - `canvas_draw`: Cairo multi-monitor topology renderer.
//! - `geometry`: fit the output bounds and snap to adjacent displays.
//! - `apply_revert`: Confirmation overlay and cancellation on unmap or Escape.
//! - `preview`: Coordinate guarded previews, fresh readbacks and a single undo.
//! - `card_ui`: Widget construction for the card header, drawing area, and per-output controls.
//! - `card_wire`: Drag gesture, control sync, off-thread KDL hydration, and Apply button wiring.
//! - `tests`: Unit tests for `EditableMonitor`, drag snapping, diffs, and preview messaging.
//!
//! - **Explicitly does NOT touch**: Never writes `conf/input.kdl` or `conf/desktop-settings.kdl`,
//!   never hardcodes physical monitor connector names, and never invokes Niri IPC in `read_only_mode`.

mod apply_revert;
mod canvas_draw;
mod card_ui;
mod card_wire;
mod geometry;
mod model;
mod preview;
#[cfg(test)]
mod tests;

pub(in crate::domains::display_input) use crate::domains::sanitize::sanitize_error_text;
pub(in crate::domains::display_input) use card_ui::build_monitors_canvas_card;
pub(in crate::domains::display_input) use model::initial_monitors_and_hero_summary;
