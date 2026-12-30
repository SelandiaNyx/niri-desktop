//! Unit tests for `resource_io` NIC/disk sampling, FD bounds, socket decoding, and `EACCES`.
//!
//! - **What this file owns**: Shared `TempRoot` fixture helper and test submodule declarations.
//! - **Explicitly does NOT own**: Privileged mutations or external CLI invocations.

use crate::fs_safe::transaction::PrivateStage;

pub(super) struct TempRoot(PrivateStage);

impl TempRoot {
    pub(super) fn new(label: &str) -> Self {
        Self(PrivateStage::in_runtime(label).unwrap())
    }

    pub(super) fn path(&self) -> &std::path::Path {
        self.0.path()
    }
}

mod net_and_disk;
mod rates_and_edges;
mod task_inspection;
