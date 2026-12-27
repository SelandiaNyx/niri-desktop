//! Unit tests for `niridesk_sys::arch_maintenance`.
//!
//! - **What this file owns**: Shared temp-dir fixture helper and submodule declarations for
//!   [`pacnew_and_cache`] and [`aur_and_migrations`].
//! - **Safety boundaries**: Strictly temp-dir fixture tests; zero privileged system mutations.

use std::env;
use std::fs;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

mod aur_and_migrations;
mod pacnew_and_cache;

pub(super) fn unique_tmp_dir(tag: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let p = env::temp_dir().join(format!("niridesk-{tag}-{}-{nanos}", std::process::id()));
    let _ = fs::remove_dir_all(&p);
    fs::create_dir_all(&p).unwrap();
    p
}
