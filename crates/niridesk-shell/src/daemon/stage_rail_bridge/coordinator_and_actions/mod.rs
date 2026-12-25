//! `ShellCoordinator` Stage sync hooks, `StageUiResidencePolicy` deep reclaim scheduling, and
//! interactive [`niridesk_ipc::stage::StageRailAction`] event routing.
//!
//! # Responsibilities
//! - `policy`: overlay retire/unrealize policy, `NIRIDESK_DISABLE_STAGE_*` env toggle parsing,
//!   and the 30 s `EcoOnDemand` deep-reclaim timer (`Weak` coordinator handle).
//! - `stage_sync`: `ShellCoordinator` delegation gates, OSD/output/rail state sync (strict
//!   Idle 0 FPS dedup), lifecycle handoff with GTK4 fallback, and on-demand tray icon uploads.
//! - `actions`: exhaustive `StageRailAction` dispatch into `handle_ui_event`.
//! - `tests`: unit tests for delegation gates, Eco trim policy, and action routing helpers.
//!
//! # Safety & Invariants
//! - All background timers downgrade `Rc<RefCell<ShellCoordinator>>` to `Weak` to prevent cycles.
//! - Stage sync skips emission when `ephemeral`, inactive, or unchanged (Idle 0 FPS).

mod actions;
mod policy;
mod stage_sync;

#[cfg(test)]
mod tests;

pub(crate) use actions::handle_stage_rail_action;
#[cfg(test)]
pub(crate) use policy::env_flag_enabled;
pub(crate) use policy::{
    overlay_retire_unrealize_delay, schedule_or_cancel_eco_idle_trim,
    should_unrealize_overlay_on_retire, stage_osd_disabled_from_env,
    stage_tooltip_disabled_from_env,
};
