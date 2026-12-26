//! Attaches the 3 actionable attention strips to Home Card 1 (`ov_body`):
//! 1. 7-layer health & one-click auto-fix banner (`"home-autofix"`).
//! 2. Bounded read-only `.pacnew`/`.pacsave` attention banner (hidden when 0 pending).
//! 3. Wireless battery readiness strip (hidden when no udev/BlueZ action is needed).
//!
//! - **Owns**: [`attach_autofix_strips`] orchestration across cohesive submodules.
//! - **Does NOT own**: Pure audit classifiers (`classify_and_links.rs`) or health fix execution
//!   (`health_render.rs`).
//! - **Fault-isolation & safety boundaries**: Uses generation counters for `.pacnew` scans,
//!   `glib::WeakRef` + `std::rc::Weak` + `connect_destroy` cleanup to prevent reference cycles,
//!   whitespace-first Bidi sanitization for external display text, and gated Polkit writes.

mod health_banner;
mod pacnew_strip;
mod sanitize;
mod wireless_strip;

#[cfg(test)]
mod tests;

use niridesk_ipc::UiLocale;

use super::health_render::{HealthTileSyncFn, WirelessChipSyncFn};
use crate::domains::DomainCoordinator;
use crate::runtime::{StudioInitialData, StudioRuntime};

/// Build and attach the 3 attention/remediation strips inside Card 1 (`ov_body`):
/// 1. 7-Layer Health & One-Click Auto-Fix banner (`"home-autofix"`).
/// 2. Bounded `.pacnew`/`.pacsave` attention banner (gracefully hidden when 0 pending).
/// 3. Wireless battery readiness strip (gracefully hidden when no permissions/BlueZ needed).
// Single internal call site (`home_dashboard::mod`); forwards 10 runtime/widget/callback handles to the 3 strip builders without a throwaway struct.
#[allow(clippy::too_many_arguments)]
pub(in crate::domains::home_dashboard) fn attach_autofix_strips(
    runtime: &StudioRuntime,
    initial: &StudioInitialData,
    coord: &DomainCoordinator,
    scroller: &gtk4::ScrolledWindow,
    ov_body: &gtk4::Box,
    hero_badge: &gtk4::Label,
    hero_badge_btn: &gtk4::Button,
    sync_health_tile: HealthTileSyncFn,
    on_wireless_snapshot: WirelessChipSyncFn,
    loc: UiLocale,
) {
    let health_widgets = health_banner::build_health_banner(coord, scroller, ov_body, loc);
    let refresh_pacnew = pacnew_strip::attach_pacnew_strip(runtime, coord, ov_body, loc);
    health_banner::wire_health_banner(
        runtime,
        initial,
        coord,
        health_widgets,
        hero_badge,
        hero_badge_btn,
        sync_health_tile,
        refresh_pacnew,
        loc,
    );
    wireless_strip::attach_wireless_strip(
        runtime,
        initial,
        coord,
        ov_body,
        on_wireless_snapshot,
        loc,
    );
}
