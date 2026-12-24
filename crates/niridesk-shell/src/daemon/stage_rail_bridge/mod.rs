//! Bridge between `niridesk-shell` and `niridesk-stage --role full`'s optical Spatial Rail,
//! plus [`StageUiResidencePolicy`] memory-governance scheduling.
//!
//! - [`state_projection`]: metadata-only `StageRailState` / `StageRequest::SetTheme` projection.
//! - [`icon_raster`]: hash-incremental HiDPI SNI tray / app / symbolic UI icon rasterization.
//! - [`coordinator_and_actions`]: `ShellCoordinator` Stage sync, `EcoOnDemand` reclaim & action routing.
//! - `tests`: unit tests for hashing, bilinear resize, residence policy & Stage projection.

mod coordinator_and_actions;
mod icon_raster;
mod state_projection;

#[cfg(test)]
mod tests;

pub(crate) use coordinator_and_actions::{
    handle_stage_rail_action, overlay_retire_unrealize_delay, schedule_or_cancel_eco_idle_trim,
    should_unrealize_overlay_on_retire, stage_osd_disabled_from_env,
    stage_tooltip_disabled_from_env,
};
#[cfg(test)]
#[cfg(test)]
pub(crate) use icon_raster::resize_rgba8_bilinear;
#[cfg(test)]
pub(crate) use state_projection::{build_stage_rail_state, compute_tray_icon_hash};
pub(crate) use state_projection::match_desktop_app_for_stage;
