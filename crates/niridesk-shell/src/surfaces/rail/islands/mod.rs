//! Compositor-Native Multi-Island Layer-Shell Host (`NiriDesk Spatial Islands`).
//!
//! ## What This Module Owns
//! - Five independent `zwlr_layer_shell_v1` `gtk4::ApplicationWindow` islands when
//!   `RailStyle::FloatingIslands` is active, plus zero-duplication live reparenting to
//!   `RailStyle::UnifiedSpine` inside `nav_window`.
//! - Submodules:
//!   - `host_build`: island window construction, pixel-budget solver, section mounting & monitor sync.
//!   - `visibility_and_reclaim`: visibility predicate, Stage handoff suspension, 4-edge anchors &
//!     orientation, dynamic sibling margins, and `Priority::LOW` hide/remap reclaim.
//!   - `tests`: visibility predicate regression tests.
//!
//! ## What This Module Does NOT Own
//! - Individual widget content construction (`workspaces`, `running_apps`, `telemetry`,
//!   `sni_tray_ui`, `status_pills`) or IPC/daemon event dispatch (`daemon/*`).
//!
//! ## Wayland & Exclusive-Zone Invariants
//! - In `FloatingIslands` mode, ONLY `center_window` (anchored to a single edge) calls
//!   `auto_exclusive_zone_enable()`, reserving `rail_w + inset` exactly once. All 4 sibling islands
//!   set `exclusive_zone = -1` with identical `margin(primary_edge, inset)`.

mod host_build;
#[cfg(test)]
mod tests;
mod visibility_and_reclaim;

use std::cell::Cell;
use std::rc::Rc;

use niridesk_ipc::{DockEdge, RailStyle};

#[cfg(test)]
pub(crate) use self::host_build::compute_max_visible_app_groups;

/// Five coordinated Layer-Shell windows + root island containers supporting live switching between
/// `RailStyle::FloatingIslands` and `RailStyle::UnifiedSpine`.
#[derive(Clone)]
pub(super) struct RailIslandHost {
    /// Primary navigation island (`"niridesk-rail"`, also hosts `root_center` in `UnifiedSpine`).
    pub nav_window: gtk4::ApplicationWindow,
    pub apps_window: gtk4::ApplicationWindow,
    pub center_window: gtk4::ApplicationWindow,
    pub telemetry_window: gtk4::ApplicationWindow,
    pub end_window: gtk4::ApplicationWindow,

    /// Classic continuous 3-edge spine container (used only in `RailStyle::UnifiedSpine`).
    pub root_center: gtk4::CenterBox,
    pub spine_start_box: gtk4::Box,
    pub spine_center_box: gtk4::Box,
    pub spine_end_box: gtk4::Box,

    /// Floating glass island wrappers (`FloatingIslands` mode).
    pub nav_island: gtk4::Box,
    pub apps_island: gtk4::Box,
    pub center_island: gtk4::Box,
    pub telemetry_island: gtk4::Box,
    pub end_island: gtk4::Box,
    pub telemetry_tray_divider: gtk4::Box,
    pub end_actions_divider: gtk4::Box,

    pub active_style: Rc<Cell<RailStyle>>,
    pub active_edge: Rc<Cell<DockEdge>>,
    pub active_inset: Rc<Cell<i32>>,
    pub active_island_gap: Rc<Cell<i32>>,
    pub(super) last_apps_offset: Rc<Cell<i32>>,
    pub(super) last_telemetry_offset: Rc<Cell<i32>>,
    pub has_running_apps: Rc<Cell<bool>>,
    pub has_telemetry_or_tray: Rc<Cell<bool>>,
    pub rail_visible: Rc<Cell<bool>>,
    /// `true` while `niridesk-stage --role full` owns the optical Spatial Rail so all 5 GTK4
    /// rail islands remain hidden and unrealized (reclaiming 5 EGL/Vulkan swapchains).
    pub stage_suspended: Rc<Cell<bool>>,
    /// Monotonic generation cancelling stale deferred edge/style remaps ONLY on layout changes.
    pub(super) remap_gen: Rc<Cell<u64>>,
    /// Per-island monotonic generations cancelling stale deferred hides without aborting remaps.
    pub(super) hide_gens: [Rc<Cell<u64>>; 5],
}
