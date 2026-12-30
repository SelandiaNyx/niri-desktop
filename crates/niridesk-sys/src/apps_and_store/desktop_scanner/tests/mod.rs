//! Unit test hub for `apps_and_store::desktop_scanner`.
//!
//! - **What this file owns**: Shared isolated `TempDir` fixture, stub file helpers, and submodule
//!   declarations (`exec_and_security`, `walker_and_ini`).
//! - **Explicitly does NOT own**: Production `.desktop` scanning or parsing logic.

mod exec_and_security;
mod walker_and_ini;

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

use super::{DesktopAppEntry, parse_desktop_entry_with_path};

use crate::fs_safe::transaction::PrivateStage;

struct TempDir(PrivateStage);

impl TempDir {
    fn new(label: &str) -> Self {
        Self(PrivateStage::in_runtime(label).unwrap())
    }

    fn path(&self) -> &std::path::Path {
        self.0.path()
    }
}

fn write_file(path: &Path, content: &str) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("create parent dir");
    }
    fs::write(path, content).expect("write file");
}

fn write_exec_stub(path: &Path) {
    write_file(path, "#!/bin/sh\n");
    let mut perms = fs::metadata(path).expect("stat stub").permissions();
    perms.set_mode(0o755);
    fs::set_permissions(path, perms).expect("chmod stub");
}

fn parse_virtual(id: &str, content: &str) -> Option<DesktopAppEntry> {
    parse_desktop_entry_with_path(id, Path::new("/apps/virtual.desktop"), content, None)
}
