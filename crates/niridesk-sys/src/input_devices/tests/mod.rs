//! Unit tests for `niridesk_sys::input_devices` (procfs parser, Fcitx5 diagnostics, MIME roles).
//!
//! - **What this file owns**: Shared temp-dir fixture helper and submodule declarations for
//!   [`proc_parse`] and [`classify_and_edges`].
//! - **Safety boundaries**: Strictly read-only / temporary fixture directories; zero live daemon
//!   restarts or system mutations.

use std::env;
use std::fs;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

mod classify_and_edges;
mod proc_parse;

pub(super) fn make_temp_dir(tag: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let dir = env::temp_dir().join(format!(
        "niridesk-input-test-{tag}-{}-{nanos}",
        std::process::id()
    ));
    fs::create_dir_all(&dir).expect("create temp test dir");
    dir
}
