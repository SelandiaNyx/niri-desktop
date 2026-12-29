//! Separate the tiny readiness query from the editor's full snapshot.
//! Only the input card needs add-ons, package metadata, browser flags and
//! rollback history. All reads happen off the GTK thread.

use super::super::{
    FCITX5_SYSTEM_IM_DIR, Fcitx5FullState, PACMAN_LOCAL_DB_ROOT,
    probe_fcitx5_installed_packages_in, scan_available_fcitx5_ims_in,
};
use super::*;
use crate::input_devices::Fcitx5Diagnostics;

fn pid(activity: Fcitx5Activity) -> Option<u32> {
    match activity {
        Fcitx5Activity::Running(pid) => Some(pid),
        _ => None,
    }
}

impl Fcitx5Snapshot {
    pub(crate) fn readiness() -> Fcitx5Diagnostics {
        let root = fs_safe::resolve_xdg_dir_strict("XDG_CONFIG_HOME", ".config").ok();
        Self::readiness_at(root.as_deref(), runtime::Monitor::session().activity())
    }

    fn readiness_at(root: Option<&Path>, activity: Fcitx5Activity) -> Fcitx5Diagnostics {
        let image = root.and_then(|root| Image::read(root, Slot::Profile).ok());
        let text = image.as_ref().and_then(|i| i.text().ok().flatten());
        Fcitx5Diagnostics::for_scope(root, text, pid(activity))
    }

    /// Return the displayed values and the exact baseline used to derive them.
    /// Invalid roots leave editing disabled. No fallback to a second XDG tree.
    pub fn probe() -> (Fcitx5FullState, Result<Self>) {
        let snapshot = Self::open();
        let state = Self::describe(
            snapshot.as_ref().ok(),
            Path::new(PACMAN_LOCAL_DB_ROOT),
            Path::new(FCITX5_SYSTEM_IM_DIR),
        );
        (state, snapshot)
    }

    fn describe(snapshot: Option<&Self>, packages: &Path, methods: &Path) -> Fcitx5FullState {
        let diagnostics = Fcitx5Diagnostics::for_scope(
            snapshot.map(Self::root),
            None,
            snapshot.and_then(|s| pid(s.activity())),
        );
        let installed_packages = probe_fcitx5_installed_packages_in(packages);
        let available_ims = scan_available_fcitx5_ims_in(methods);
        let pinyin_available = installed_packages.fcitx5_chinese_addons
            || available_ims.iter().any(|im| im.id == "pinyin")
            || snapshot.is_some_and(|s| matches!(s.text(Slot::Pinyin), Ok(Some(_))));
        let wayland_env_ready = std::env::var_os("WAYLAND_DISPLAY").is_some_and(|v| !v.is_empty())
            && diagnostics
                .env_xmodifiers
                .as_ref()
                .is_some_and(|v| v.to_ascii_lowercase().contains("fcitx"));
        let mut state = Fcitx5FullState {
            diagnostics,
            installed_packages,
            available_ims,
            core: Default::default(),
            ui: Default::default(),
            pinyin: Fcitx5PinyinConfig {
                pinyin_available,
                ..Default::default()
            },
            electron_ime_flags_enabled: false,
            wayland_env_ready,
        };
        if let Some(snapshot) = snapshot {
            snapshot.populate(&mut state);
        }
        state
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::system_ops::create_unique_stage_dir;
    use std::fs;

    #[test]
    fn rendering_reuses_captured_bytes_and_readiness_ignores_unrelated_data() {
        let stage = create_unique_stage_dir("fcitx-projection").unwrap();
        let root = stage.0.join("config");
        let dir = root.join("fcitx5");
        fs::create_dir_all(&dir).unwrap();
        let profile = "[Groups/0]\nName=Default\n[Groups/0/Items/0]\nName=keyboard-de\n";
        fs::write(dir.join("profile"), profile).unwrap();
        fs::write(dir.join("config"), "[Behavior]\nDefaultPageSize=8\n").unwrap();
        let history = stage.0.join("history");
        let view = Fcitx5Snapshot::at(&root, &history);
        fs::write(
            dir.join("profile"),
            profile.replace("keyboard-de", "keyboard-fr"),
        )
        .unwrap();
        fs::write(dir.join("config"), [255, 0]).unwrap();
        let state = Fcitx5Snapshot::describe(
            Some(&view),
            &stage.0.join("packages"),
            &stage.0.join("methods"),
        );
        assert_eq!(state.diagnostics.profile.configured_ims, ["keyboard-de"]);
        assert_eq!(state.core.page_size, 8);
        let quick = Fcitx5Snapshot::readiness_at(Some(&root), Fcitx5Activity::Running(12));
        assert_eq!(quick.running_pid, Some(12));
        assert_eq!(quick.profile.configured_ims, ["keyboard-fr"]);
        assert!(!history.exists());
        let missing = Fcitx5Snapshot::readiness_at(None, Fcitx5Activity::Unknown);
        assert!(!missing.profile_exists && missing.running_pid.is_none());
    }
}
