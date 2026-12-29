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
use std::ffi::OsStr;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use niridesk_design::ThemeTargetPaths;
use niridesk_sys::fs_safe::resolve_home_dir_trusted;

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
    // Only the resource bundle is theme-managed. The user's preference
    // file may intentionally be absent or point to a different theme.
    let fcitx_theme = targets.fcitx5_theme_dir.join("theme.conf");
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
            &fcitx_theme,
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

/// Resolve a single XDG base directory per the XDG Base Directory specification.
///
/// Empty or relative `xdg_val` / `home_val` entries are ignored. The `fallback_home`
/// closure (typically backed by `getpwuid_r` via [`resolve_home_dir_trusted`]) is invoked
/// only when both env inputs are absent, empty, or relative, keeping the common path a
/// pure env lookup with zero passwd queries.
pub(super) fn resolve_xdg_dir_from(
    xdg_val: Option<&OsStr>,
    home_val: Option<&OsStr>,
    home_rel: &str,
    fallback_home: impl FnOnce() -> Option<PathBuf>,
) -> Option<PathBuf> {
    if let Some(path) = xdg_val
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
    {
        return Some(path);
    }
    if let Some(home) = home_val
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
    {
        return Some(home.join(home_rel));
    }
    fallback_home()
        .filter(|p| p.is_absolute())
        .map(|home| home.join(home_rel))
}

/// Resolve theme target paths from explicit env inputs, lazily evaluating `fallback_home`
/// at most once across both `XDG_CONFIG_HOME` and `XDG_DATA_HOME`.
pub(super) fn resolve_xdg_theme_targets_from(
    xdg_config_val: Option<&OsStr>,
    xdg_data_val: Option<&OsStr>,
    home_val: Option<&OsStr>,
    fallback_home: impl FnOnce() -> Option<PathBuf>,
) -> Option<ThemeTargetPaths> {
    let mut fallback_once = Some(fallback_home);
    let mut cached_fallback: Option<Option<PathBuf>> = None;
    let mut get_fallback = || -> Option<PathBuf> {
        if let Some(f) = fallback_once.take() {
            cached_fallback = Some(f());
        }
        cached_fallback.as_ref().and_then(Clone::clone)
    };
    let config_home =
        resolve_xdg_dir_from(xdg_config_val, home_val, ".config", &mut get_fallback)?;
    let data_home =
        resolve_xdg_dir_from(xdg_data_val, home_val, ".local/share", &mut get_fallback)?;
    Some(ThemeTargetPaths::under_roots(config_home, data_home))
}

pub(in crate::runtime) fn resolve_xdg_theme_targets() -> Option<ThemeTargetPaths> {
    let xdg_cfg = env::var_os("XDG_CONFIG_HOME");
    let xdg_data = env::var_os("XDG_DATA_HOME");
    let home = env::var_os("HOME");
    resolve_xdg_theme_targets_from(
        xdg_cfg.as_deref(),
        xdg_data.as_deref(),
        home.as_deref(),
        || resolve_home_dir_trusted().ok(),
    )
}
