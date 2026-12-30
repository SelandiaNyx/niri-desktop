//! Unit tests for `resource_io` NIC/disk sampling, FD bounds, socket decoding, and `EACCES`.
//!
//! - **What this file owns**: Shared `TempRoot` fixture helper and test submodule declarations.
//! - **Explicitly does NOT own**: Privileged mutations or external CLI invocations.

use std::fs;
use std::path::PathBuf;

pub(super) struct TempRoot(pub(super) PathBuf);

impl TempRoot {
    pub(super) fn new(tag: &str) -> Self {
        let dir = std::env::temp_dir().join(format!(
            "niridesk-resource-io-{tag}-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }
}

impl Drop for TempRoot {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

mod net_and_disk;
mod rates_and_edges;
mod task_inspection;
