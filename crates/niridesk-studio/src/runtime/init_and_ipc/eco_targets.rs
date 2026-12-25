//! Ecosystem theme target resolution and installation/sync status probing.
//!
//! - **Owns**: Dynamic XDG path resolution ([`resolve_xdg_theme_targets`]),
//!   executable discovery on `$PATH`, and 9-app sync classification
//!   ([`evaluate_eco_targets`]).
//! - **Does NOT own**: Writing theme files (`sync_persist.rs`) or generating CSS
//!   tokens (`niridesk-design`).
//! - **Degradation boundary**: Optional ecosystem apps (Qt6/KDE, Alacritty,
//!   Fcitx5, btop, cava, mpv, Fish) degrade to [`EcoSyncState::NotInstalled`] when
//!   missing from `$PATH` instead of raising false sync failures.

use std::env;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use niridesk_design::ThemeTargetPaths;

use super::EcoSyncState;

fn command_exists_in_path(bin: &str) -> bool {
    if bin.is_empty() || bin == "." || bin == ".." || bin.contains(['/', '\0']) {
        return false;
    }
    let Some(path_var) = env::var_os("PATH") else {
        return false;
    };
    env::split_paths(&path_var).any(|dir| {
        if dir.as_os_str().is_empty() || !dir.is_absolute() {
            return false;
        }
        let candidate = dir.join(bin);
        candidate
            .metadata()
            .is_ok_and(|m| m.is_file() && (m.permissions().mode() & 0o111 != 0))
    })
}

pub(in crate::runtime) fn evaluate_eco_targets(
    targets: &ThemeTargetPaths,
    write_err: Option<&str>,
) -> Vec<(&'static str, EcoSyncState)> {
    let items: [(&'static str, &Path, bool); 9] = [
        ("Niri", &targets.niri_theme_kdl, command_exists_in_path("niri")),
        ("GTK3/GTK4", &targets.gtk4_css, true),
        (
            "Qt6/KDE",
            &targets.qt6ct_conf,
            command_exists_in_path("qt6ct")
                || command_exists_in_path("kbuildsycoca6")
                || command_exists_in_path("dolphin"),
        ),
        (
            "Alacritty",
            &targets.alacritty_toml,
            command_exists_in_path("alacritty"),
        ),
        (
            "Fcitx5",
            &targets.fcitx5_classicui_conf,
            command_exists_in_path("fcitx5"),
        ),
        ("btop", &targets.btop_theme, command_exists_in_path("btop")),
        ("cava", &targets.cava_theme, command_exists_in_path("cava")),
        ("mpv", &targets.mpv_conf, command_exists_in_path("mpv")),
        ("Fish", &targets.fish_theme, command_exists_in_path("fish")),
    ];
    items
        .into_iter()
        .map(|(name, path, installed)| {
            let p_str = path.display().to_string();
            if let Some(err) = write_err {
                (name, EcoSyncState::Failed(format!("{p_str}: {err}")))
            } else if !installed {
                (name, EcoSyncState::NotInstalled(p_str))
            } else if path.is_file() {
                (name, EcoSyncState::Synced(p_str))
            } else {
                (
                    name,
                    EcoSyncState::Failed(format!("missing target file: {p_str}")),
                )
            }
        })
        .collect()
}

pub(in crate::runtime) fn resolve_xdg_theme_targets() -> Option<ThemeTargetPaths> {
    let config_home = env::var_os("XDG_CONFIG_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")));
    let data_home = env::var_os("XDG_DATA_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/share")));
    match (config_home, data_home) {
        (Some(cfg_root), Some(data_root)) => Some(ThemeTargetPaths::under_roots(cfg_root, data_root)),
        _ => None,
    }
}
