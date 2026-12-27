//! Unit tests for `niridesk-rgb` descriptors, sysfs probe bounds, hidraw safety, ENE MS-ARGB,
//! Razer HyperSpeed protocol, theme sync, and CLI dry-run paths.

mod ene_and_theme;
mod razer_and_hidraw;

use std::fs;
use std::time::{SystemTime, UNIX_EPOCH};

pub(super) fn make_temp_dir(tag: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "niridesk-rgb-test-{tag}-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    fs::create_dir_all(&dir).unwrap();
    dir
}
