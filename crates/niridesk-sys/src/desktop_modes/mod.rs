//! Fault-isolated 1-Click Desktop Mode Profiles (`Focus / Gaming / Presentation / Eco`) with
//! atomic symlink-safe pre-mode snapshot persistence and deterministic 1-click Undo restore.
//!
//! Decomposed into cohesive submodules:
//! - `rgb_sync`: optional out-of-process `niridesk-rgb` discovery, scrubbed env runner, and sync.
//! - `profiles`: `DesktopModeProfile`, `DesktopModeTarget`, `DesktopModeSnapshot`, `DesktopModeOutcome`.
//! - `planner_io`: snapshot load/save/clear, pure diff planner `plan_desktop_mode_requests`, and state JSON sync.
//! - `orchestrator`: async `apply_desktop_mode` & `restore_previous_desktop_mode` coordinators.
//! - `tests`: full offline unit test suite.
//!
//! - **Explicitly does NOT own**: GTK/Libadwaita UI, privileged `/etc` writes, `niridesk-shell`
//!   IPC schema, or direct `hidraw` USB protocol encoding.

mod orchestrator;
mod planner_io;
mod profiles;
mod rgb_sync;

#[cfg(test)]
mod tests;

pub use orchestrator::{apply_desktop_mode, restore_previous_desktop_mode};
pub use planner_io::{
    clear_desktop_mode_snapshot_at, default_desktop_mode_snapshot_path,
    load_desktop_mode_snapshot, load_desktop_mode_snapshot_from, plan_desktop_mode_requests,
    save_desktop_mode_snapshot_to,
};
pub use profiles::{
    DEFAULT_MODE_WARM_KELVIN, DESKTOP_MODE_SNAPSHOT_FILENAME, DESKTOP_MODE_SNAPSHOT_VERSION,
    DesktopModeOutcome, DesktopModeProfile, DesktopModeSnapshot, DesktopModeTarget,
};
pub use rgb_sync::{
    find_rgb_binary_in, rgb_args_for_desktop_mode, sync_rgb_for_desktop_mode_best_effort,
};
