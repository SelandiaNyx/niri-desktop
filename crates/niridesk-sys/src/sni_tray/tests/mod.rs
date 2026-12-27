//! Unit tests for `niridesk_sys::sni_tray` (ARGB pixmap decode, registration, proc identity, dbusmenu).

mod menu_and_icons;
mod watcher_and_items;

use std::time::{SystemTime, UNIX_EPOCH};

pub(super) struct TempProcRoot(pub(super) std::path::PathBuf);

impl TempProcRoot {
    pub(super) fn new(tag: &str) -> Self {
        let unique = format!(
            "niridesk_sni_proc_{}_{}_{}",
            tag,
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        );
        let path = std::env::temp_dir().join(unique);
        std::fs::create_dir_all(&path).unwrap();
        Self(path)
    }

    pub(super) fn write_pid(
        &self,
        pid: u32,
        comm: &str,
        cmdline: &[&str],
        exe_target: Option<&str>,
    ) {
        let dir = self.0.join(pid.to_string());
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("comm"), format!("{comm}\n")).unwrap();
        if !cmdline.is_empty() {
            let mut raw = Vec::new();
            for arg in cmdline {
                raw.extend_from_slice(arg.as_bytes());
                raw.push(0);
            }
            std::fs::write(dir.join("cmdline"), raw).unwrap();
        }
        if let Some(target) = exe_target {
            #[cfg(unix)]
            let _ = std::os::unix::fs::symlink(target, dir.join("exe"));
        }
    }
}

impl Drop for TempProcRoot {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
