//! Home Submodule — 2×4 Quick Controls (`"home-quick"`), Live Wave 1–2 Cockpit Telemetry Strip,
//! Wireless Battery Status Chip & 2×2 Plain-Language Launchpad (`"home-launchpad"`).
//!
//! - **Owns**: Thin re-exports of pure descriptors/classifiers (`models_and_classify`),
//!   shared tile widgets & launchpad builder (`tile_widgets`), bottom live telemetry strip
//!   (`cockpit_strip`), and Card 2 builder (`controls_card`).
//! - **Does NOT own**: Card 1 overview grid (`hero_overview.rs`), health/pacnew strips
//!   (`auto_fixes/`), or any privileged Polkit writes.
//! - **Fault-isolation & safety boundaries**: Every async subsystem probe runs bounded with
//!   explicit timeouts and `spawn_scoped`; absent backends degrade calmly without blocking;
//!   `read_only_mode` disables mutating quick tiles while preserving read-only jump navigation.

mod cockpit_strip;
mod controls_card;
mod models_and_classify;
mod tile_widgets;

#[cfg(test)]
mod tests;

pub(super) use controls_card::build_quick_controls_card;
pub use models_and_classify::{
    CockpitSignal, CockpitSignalView, LAUNCHPAD, LaunchSpec, QuickTile, WirelessChipView,
    build_wireless_chip_view, classify_echo_cancel_signal, classify_proxy_signal,
    classify_timers_signal, classify_vpn_signal,
};
pub(super) use tile_widgets::build_launchpad_card;
