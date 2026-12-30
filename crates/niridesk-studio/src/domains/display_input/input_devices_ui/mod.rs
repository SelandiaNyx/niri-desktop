//! Domain 3 Submodule — Keyboard/Mouse/Touchpad KDL Configurator & Connected Input Hardware
//! Inspector (Sub-Tab 4 `"input"`).
//!
//! - **What this file owns**:
//!   - Thin facade exposing:
//!     1. Card `"input-devices"` (`settings_card.rs` + `settings_sections.rs`): Structured
//!        reviewed field editor (`conf/input.kdl`) validated via `niri validate -c`.
//!     2. Card `"input-hardware-inspector"` (`hardware_card.rs`): Live `/proc/bus/input/devices`
//!        hardware inspector via `niridesk_sys::probe_input_devices()`.
//!     - `helpers.rs`: pure XKB option encoding/decoding and locale-pure badge/category helpers.
//!     - `tests.rs`: round-trip KDL, XKB preservation, and single-language copy audits.
//! - **Explicitly does NOT touch**: Never owns `"input-fcitx5"` (promoted to `fcitx5_studio/`),
//!   never writes `conf/display-settings.kdl`, `conf/desktop-settings.kdl`, or `/etc` files; never
//!   runs KDL writes in `read_only_mode` or unit tests.
//! - **Fault-isolation & safety boundaries**: Background `/proc` probes run off the GTK main thread
//!   through `coord.spawn_scoped`; dynamic device names, `/dev/input/*` nodes, and `VID:PID`
//!   carry `.nd-user-content` so strict single-language UI copy auditing remains clean.

mod hardware_card;
mod helpers;
mod settings_card;
mod settings_sections;
#[cfg(test)]
mod tests;

pub(super) use self::hardware_card::build_connected_input_devices_card;
pub(super) use self::settings_card::build_input_settings_card;
#[cfg(test)]
pub(in crate::domains) use self::settings_card::controls;
