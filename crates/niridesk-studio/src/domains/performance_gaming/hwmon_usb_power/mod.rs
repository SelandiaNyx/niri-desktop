//! Domain 6 Submodule — Full-System `hwmon` Thermal & Fan Matrix, USB Peripheral
//! Connection Power Policy, Laptop Battery Charge Thresholds, and `logind` Power/Lid Policy.
//!
//! - **What this module owns**: Thin re-export facade joining:
//!   1. `helpers`: `HwmonFilter`, `classify_temp_severity`, and `format_polkit_err` (reused by `power_endurance_ui` and
//!      `wireless_battery`).
//!   2. `hwmon_card`: Card `"perf-hwmon-matrix"` (sub-tab `"sensors"`).
//!   3. `usb_section`: USB and ACPI snapshots on request, separate runtime USB policies.
//!   4. `battery_section`: explicit charge limit review, verification and undo.
//!   5. `login_section`: explicit login policy comparison, per-key edits and undo.
//!   6. `usb_power_card`: Card `"perf-usb-power"` composing independent controls.
//! - **Explicitly does NOT touch**: Never writes `/etc` or invokes `pkexec` inside unit tests or
//!   `read_only_mode`, never runs blocking `systemctl` probes on the GTK main thread, and never
//!   handles wireless peripheral battery telemetry (`wireless_battery/`).
//! - **Fault-isolation & safety boundaries**: Every probe and Polkit invocation runs asynchronously
//!   via `coord.spawn_scoped`; raw device/chip/sensor strings carry `"nd-user-content"`; switches
//!   revert atomically when Polkit is cancelled or rejected.

mod battery_section;
mod helpers;
mod hwmon_card;
mod login_section;
#[cfg(test)]
mod tests;
mod usb_power_card;
pub(super) mod usb_section;

pub(super) use helpers::format_polkit_err;
pub use helpers::{HwmonFilter, classify_temp_severity};
pub use hwmon_card::build_hwmon_matrix_card;
pub use usb_power_card::build_usb_power_card;
