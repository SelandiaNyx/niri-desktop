//! Unit tests for `niridesk_sys::sni_tray` (ARGB pixmap decode, registration, proc identity, dbusmenu).

mod menu_and_icons;
mod watcher_and_items;

pub(super) struct TempProcRoot(crate::fs_safe::transaction::PrivateStage);

impl TempProcRoot {
    pub(super) fn new(tag: &str) -> Self {
        Self(crate::fs_safe::transaction::PrivateStage::in_runtime(tag).unwrap())
    }

    pub(super) fn path(&self) -> &std::path::Path {
        self.0.path()
    }

    pub(super) fn write_pid(
        &self,
        pid: u32,
        comm: &str,
        cmdline: &[&str],
        exe_target: Option<&str>,
    ) {
        let dir = self.path().join(pid.to_string());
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
