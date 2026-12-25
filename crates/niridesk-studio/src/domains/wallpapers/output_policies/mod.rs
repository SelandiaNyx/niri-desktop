//! Domain 2 Submodule (Sub-tab 4 `"outputs-policies"`) — Dynamic Per-Output Display Wallpaper &
//! Fit Assignment + Smart Fullscreen Occlusion Pause & Gaming/Audio Mute Policies
//! (`wallpapers-output-assign` + `wallpapers-smart-policies`).
//!
//! Decomposed into cohesive submodules:
//! - `helpers`: fit mapping, Niri output sorting/formatting, dropdown choice builder, and policy badge sync.
//! - `output_row`: single connected monitor override row widget & signal wiring.
//! - `assignment_card`: `"wallpapers-output-assign"` card shell, persistence, Sync All / Shuffle / Refresh.
//! - `smart_policies_card`: `"wallpapers-smart-policies"` 5 toggle subcards & persisters.
//! - `tests`: pure single-language copy and output-sorting unit tests.
//!
//! - **Explicitly does NOT own**: Gallery grid, scene `project.json` editor, or playlist queue.

mod assignment_card;
mod helpers;
mod output_row;
mod smart_policies_card;

#[cfg(test)]
mod helpers_tests;
#[cfg(test)]
mod tests;

pub(super) use assignment_card::build_output_assignment_card;
pub(super) use smart_policies_card::build_smart_policies_card;
