//! Wireless Device Batteries ("perf-wireless-battery") presents passive
//! reports and points to the explicit, per-device hardware actions.
//! A USB receiver hint is not a battery or a permission diagnosis.

mod card_build;
mod copy_helpers;
mod snapshot_render;
#[cfg(test)]
mod tests;

pub use card_build::build_wireless_battery_card;
pub use copy_helpers::{
    battery_percent_badge_kind, battery_source_label, charging_state_label,
    device_kind_fallback_name, summary_badge_copy, unreported_caption_copy,
};
