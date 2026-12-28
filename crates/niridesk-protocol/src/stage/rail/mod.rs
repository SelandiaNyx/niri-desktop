//! Optical rail state snapshot types, declarative capsule descriptors, and interactive
//! [`StageRailAction`] events exchanged with `niridesk-stage --role full`.
//!
//! # Responsibilities
//! - Thin facade re-exporting rail constants, snapshot descriptors (`items`), full state (`state`),
//!   defensive sanitization (`sanitize`), and interactive events (`action`).
//! - Houses `default_rail_style` and `default_dock_edge` shared with `stage::protocol`.
//!
//! # Non-Responsibilities
//! - Does NOT perform I/O, rendering, or event dispatch; wire framing lives in `stage::protocol`.
//!
//! # Safety & Invariants
//! - Pure-Rust, zero `unsafe`, zero GTK/Tokio dependencies.

mod action;
mod items;
mod sanitize;
mod state;

pub use action::StageRailAction;
pub use items::{
    StageRailApp, StageRailCapsule, StageRailTrayItem, StageRailUiIcon, StageRailWorkspace,
};
pub use state::StageRailState;

/// Maximum number of workspaces synced onto the Stage optical rail.
pub const MAX_STAGE_RAIL_WORKSPACES: usize = 12;

/// Maximum number of running application pills synced onto the Stage optical rail.
pub const MAX_STAGE_RAIL_APPS: usize = 8;

/// Maximum number of visible SNI tray icons synced onto the Stage optical rail.
pub const MAX_STAGE_RAIL_TRAY_ITEMS: usize = 8;

/// Maximum number of symbolic/brand UI icon slots synced onto the Stage optical rail.
pub const MAX_STAGE_RAIL_UI_ICONS: usize = 20;

/// Maximum number of declarative custom status capsules synced onto the Stage optical rail.
pub const MAX_STAGE_RAIL_CAPSULES: usize = 4;

/// Maximum number of reorderable end-zone control slots synced onto the Stage optical rail.
pub const MAX_STAGE_END_CONTROL_SLOTS: usize = 6;

/// Canonical ordering of the six reorderable end-zone control slots.
pub const CANONICAL_STAGE_END_CONTROLS: [&str; MAX_STAGE_END_CONTROL_SLOTS] =
    ["vol", "net", "bt", "batt", "perf", "notif"];

pub(super) fn default_rail_style() -> String {
    "floating_islands".to_string()
}

pub(super) fn default_dock_edge() -> String {
    "left".to_string()
}
