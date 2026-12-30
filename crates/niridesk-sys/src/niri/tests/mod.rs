//! Unit tests for `niridesk_sys::niri` (wire actions, events, EDID selector, KDL keybinds, snapshots).
//!
//! Uses synthetic JSON/KDL and private directories. The optional nested
//! compositor probe requires an explicitly supplied test socket.

mod display_wire;
mod ipc_and_casts;
mod kdl_and_edid;
mod query_contract;

use super::NiriOutput;

pub(super) fn mk_output(name: &str, make: &str, model: &str, serial: Option<&str>) -> NiriOutput {
    NiriOutput {
        name: name.into(),
        make: make.into(),
        model: model.into(),
        serial: serial.map(str::to_string),
        physical_size: None,
        modes: Vec::new(),
        current_mode: None,
        is_custom_mode: false,
        vrr_supported: false,
        vrr_enabled: false,
        logical: None,
    }
}
