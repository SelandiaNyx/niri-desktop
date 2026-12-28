//! Unit tests for `niridesk_sys::niri` (wire actions, events, EDID selector, KDL keybinds, snapshots).
//!
//! Uses synthetic JSON/KDL and private directories. An optional read-only event probe runs when a compositor is available.

mod display_wire;
mod ipc_and_casts;
mod kdl_and_edid;

use super::{env, NiriOutput};
use std::fs;
use std::time::{SystemTime, UNIX_EPOCH};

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

pub(super) fn mk_temp_dir(tag: &str) -> std::path::PathBuf {
    let dir = env::temp_dir().join(format!(
        "niridesk-{tag}-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}
