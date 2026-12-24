//! Domain 2 Submodule (Sub-tab 2 `"scene-controls"`) — Display Fit Adaptation, Focal Alignment,
//! Zoom, Playback Speed, Audio Volume/Mute, Dynamic Scene Layer/FPS, and `project.json` Editor
//! (`wallpapers-display-fit` + `wallpapers-scene`).
//!
//! - **Submodule layout**:
//!   - `helpers.rs` — Pure badge, slider, RGB-tuple & fallback notice formatters.
//!   - `display_fit_card.rs` — Card `"wallpapers-display-fit"` (fit mode, align, zoom, ambient blur).
//!   - `scene_props_panel.rs` — Dynamic `project.json` property controls (`bool`/`slider`/`combo`/`color`/`text`).
//!   - `scene_engine_card.rs` — Card `"wallpapers-scene"` (layer, FPS, speed, audio sync & wiring).
//!   - `tests.rs` — Unit tests for strict single-language copy & RGB parsing.
//! - **Explicitly does NOT own**: Gallery thumbnail grid (`gallery.rs`), playlist queue
//!   (`playlist_schedule.rs`), or per-output assignment (`output_policies/`).

mod display_fit_card;
mod helpers;
mod scene_engine_card;
mod scene_props_panel;

pub(super) use display_fit_card::build_display_fit_card;
pub(super) use scene_engine_card::build_scene_engine_card;

#[cfg(test)]
mod tests;
