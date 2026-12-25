//! Pure, unit-tested descriptors, wireless battery chip formatter, Wave 1–2 cockpit signal
//! types/classifiers, and plain-language launchpad definitions (zero GTK dependency).
//!
//! - **Owns**: Thin module facade re-exporting:
//!   - `wireless_chip`: `WirelessChipView`, `build_wireless_chip_view`
//!   - `descriptors`: `QuickTile`, `LaunchSpec`, `LAUNCHPAD`
//!   - `cockpit_types`: `CockpitSignal`, `CockpitSignalView`
//!   - `cockpit_classify`: `classify_vpn_signal`, `classify_proxy_signal`,
//!     `classify_echo_cancel_signal`, `classify_timers_signal`
//! - **Does NOT own**: GTK widget creation (`tile_widgets.rs`, `controls_card/`), display-boundary
//!   Bidi sanitization (`controls_card/display_sanitize.rs`), or async probes (`cockpit_strip.rs`).
//! - **Fault-isolation & safety boundaries**: Pure classification over probed snapshots with zero
//!   I/O, zero `unsafe`, and zero panicking paths; raw interface/device/connection names remain
//!   explicitly tagged (`detail_is_raw` / `raw_device_name`) for `.nd-user-content` single-language
//!   audit hygiene and display-boundary sanitization.

mod cockpit_classify;
mod cockpit_types;
mod descriptors;
mod wireless_chip;

#[cfg(test)]
mod tests;

pub use cockpit_classify::{
    classify_echo_cancel_signal, classify_proxy_signal, classify_timers_signal,
    classify_vpn_signal,
};
pub use cockpit_types::{CockpitSignal, CockpitSignalView};
pub use descriptors::{LAUNCHPAD, LaunchSpec, QuickTile};
pub use wireless_chip::{WirelessChipView, build_wireless_chip_view};
