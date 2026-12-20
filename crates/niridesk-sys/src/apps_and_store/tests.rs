//! Unit test suite hub for `apps_and_store` (XDG `.desktop` scanning, bilingual fuzzy +
//! frecency ranking, multi-vendor GPU/CPU-pinned detached launching, Omni-Ray math/unit/CSS
//! color evaluation, and read-only `$XDG_STATE_HOME` / SQLite WAL roundtrips).
//!
//! - **What this file owns**: Shared isolated `TempTestDir` RAII fixture and submodule test
//!   declarations (`launch_and_gpu`, `omniray_and_colors`, `scanner_and_state`).
//! - **Explicitly does NOT own**: Production application indexing, evaluation, or launch logic.

mod launch_and_gpu;
mod omniray_and_colors;
mod scanner_and_state;

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

pub(super) struct TempTestDir(pub(super) PathBuf);

impl TempTestDir {
    pub(super) fn new(prefix: &str) -> Self {
        static TEST_SEQ: AtomicU64 = AtomicU64::new(1);
        let seq = TEST_SEQ.fetch_add(1, Ordering::Relaxed);
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let dir = env::temp_dir().join(format!("{prefix}-{}-{nanos}-{seq}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }

    pub(super) fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempTestDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
