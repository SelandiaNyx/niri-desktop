//! `Spatial Rail` Center & End-Zone Status Pods: Clock, Recording Pill, Activity Capsule,
//! Quick Controls (Volume with discrete clamped scroll, Network, Bluetooth, Wireless Battery,
//! Performance Mode, Notification Bell), and System Actions (AI Drawer, Quick Deck, Power).
//!
//! ## What This Module Owns
//! - Thin module facade exporting `status_pills/{helpers,center_zone/,controls_build,controls_sync}`.
//!
//! ## What This Module Does NOT Own
//! - 4-way `DockEdge` orientation reflow & Layer-Shell anchoring (`layout_reflow`).
//! - Hardware telemetry cells (`telemetry`) or SNI tray icons (`sni_tray_ui`).

mod center_zone;
mod controls_build;
mod controls_sync;
mod helpers;

pub(super) use center_zone::{CenterZoneSection, build_center_zone};
pub(super) use controls_build::{ControlsAndActionsSection, build_controls_and_actions};
#[cfg(test)]
pub(super) use helpers::{
    compute_activity_capsule_sig, format_focus_timer_rail_tooltip, resolve_brightness_scroll_step,
    resolve_volume_scroll_step,
};
pub(super) use helpers::{
    render_recording_pill, summarize_rail_wireless_battery,
};
#[cfg(test)]
pub(super) use helpers::WirelessPillSeverity;
