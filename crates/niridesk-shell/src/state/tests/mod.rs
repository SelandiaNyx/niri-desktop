//! Unit tests for `crate::state` calendar math, theme resolution, `ShellModel`, and `events`:
//!
//! - **What this module owns**: Shared temp-dir fixture and submodule wiring for display-free
//!   verification of `time_calendar`, `theme_catalog`, `model`, and `events`.
//! - **Explicitly does NOT touch**: Pure logic only; never initializes GTK or touches host files.

use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

mod snapshot_and_model;
mod surfaces_and_sync;

struct TempDirGuard(PathBuf);

impl TempDirGuard {
    fn new(tag: &str) -> Self {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let seq = COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "niridesk_state_test_{tag}_{}_{}",
            std::process::id(),
            seq
        ));
        let _ = std::fs::remove_dir_all(&dir);
        assert!(std::fs::create_dir_all(&dir).is_ok());
        Self(dir)
    }
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
