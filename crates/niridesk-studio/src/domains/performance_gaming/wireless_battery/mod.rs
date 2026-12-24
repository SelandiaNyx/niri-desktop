//! Domain 6 Submodule Facade — Unified Wireless Peripheral Battery Hub & One-Click Polkit
//! Controls (`"perf-wireless-battery"`).
//!
//! - `copy_helpers`: pure battery severity classification, source/charging/kind labels, BlueZ/udev
//!   status copy, summary badge builder, and raw device metadata formatting.
//! - `snapshot_render`: `WirelessBatteryWidgets` + Section A/B/C snapshot rendering.
//! - `card_build`: `build_wireless_battery_card` widget construction and Polkit/refresh wiring.
//! - `tests`: pure classification and single-language copy purity unit tests.
//! - **Does NOT own**: never invokes `pkexec` or writes `/etc` during unit tests or `read_only_mode`.

mod card_build;
mod copy_helpers;
mod snapshot_render;
#[cfg(test)]
mod tests;

pub use card_build::build_wireless_battery_card;
pub use copy_helpers::{
    battery_percent_badge_kind, battery_source_label, bluez_experimental_status_copy,
    charging_state_label, device_kind_fallback_name, summary_badge_copy, udev_rule_status_copy,
    unreported_caption_copy,
};
