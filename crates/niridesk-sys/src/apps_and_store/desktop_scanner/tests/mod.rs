//! Unit test hub for `apps_and_store::desktop_scanner`.
//!
//! - **What this file owns**: Shared isolated `TempDir` fixture, stub file helpers, and submodule
//!   declarations (`exec_and_security`, `walker_and_ini`).
//! - **Explicitly does NOT own**: Production `.desktop` scanning or parsing logic.

mod exec_and_security;
mod walker_and_ini;

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use super::{DesktopAppEntry, parse_desktop_entry_with_path};

static NEXT_TEMP_ID: AtomicU64 = AtomicU64::new(0);

struct TempDir(PathBuf);

impl TempDir {
    fn new(label: &str) -> Self {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let seq = NEXT_TEMP_ID.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "niridesk_desk_scan_{label}_{}_{stamp}_{seq}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).expect("create temp dir");
        Self(path)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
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
