//! Unit and live read-only tests for all Wave E-1 `os_convergence` backends, OOBE, and rail layout.

mod firmware_and_misc;
mod privacy_and_wakeup;

use crate::fs_safe::transaction::PrivateStage;

struct TempDirGuard(PrivateStage);

impl TempDirGuard {
    fn new(label: &str) -> Self {
        Self(PrivateStage::in_runtime(label).unwrap())
    }

    fn path(&self) -> &std::path::Path {
        self.0.path()
    }
}
