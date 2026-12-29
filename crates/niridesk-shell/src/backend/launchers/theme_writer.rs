//! Persistent cross-app theme sync worker (`niridesk-theme-sync`).
//!
//! What this file owns:
//! - Coalescing rapid burst theme/polarity swaps on a single dedicated background thread so the
//!   final selected theme always wins in strict order across config files and portal/GSettings.
//! - Resolving absolute XDG target directories through `niridesk_sys::fs_safe::resolve_xdg_dir_strict`
//!   (rejecting relative XDG paths and falling back safely to trusted `getpwuid_r` home).
//!
//! What this file does NOT own: Studio supervision (`studio_supervisor.rs`) or capture/AI launchers
//! (`session_and_capture.rs`).

use niridesk_design::{ResolvedTheme, ThemeTargetPaths, write_cross_app_themes_pair};
use niridesk_sys::fs_safe::resolve_xdg_dir_strict;
use tokio::sync::mpsc;

pub(in crate::backend) type ThemePairJob = (ResolvedTheme, ResolvedTheme, bool, f64);

pub(in crate::backend) fn spawn_persistent_theme_writer_worker(
    theme_written_tx: mpsc::UnboundedSender<()>,
) -> std::sync::mpsc::Sender<ThemePairJob> {
    let (tx, rx) = std::sync::mpsc::channel::<ThemePairJob>();
    let _ = std::thread::Builder::new()
        .name("niridesk-theme-sync".to_string())
        .spawn(move || {
            while let Ok(first) = rx.recv() {
                // Drain burst polarity/preset clicks so the final selected theme always wins
                // strictly in order across files and XDG Desktop Portal / GSettings.
                let mut latest = first;
                while let Ok(next) = rx.try_recv() {
                    latest = next;
                }
                let (dark_theme, light_theme, active_is_dark, scale) = latest;
                let safe_scale = if scale.is_finite() && (0.5..=4.0).contains(&scale) {
                    scale
                } else {
                    1.0
                };
                if let Some(targets) = resolve_host_theme_targets()
                    && write_cross_app_themes_pair(
                        &dark_theme,
                        &light_theme,
                        active_is_dark,
                        &targets,
                        safe_scale,
                    )
                    .is_ok()
                {
                    #[cfg(not(test))]
                    niridesk_sys::fcitx5_manager::notify_fcitx5_theme_updated();
                    let _ = theme_written_tx.send(());
                }
            }
        });
    tx
}

pub(super) fn resolve_host_theme_targets() -> Option<ThemeTargetPaths> {
    let config_home = resolve_xdg_dir_strict("XDG_CONFIG_HOME", ".config").ok()?;
    let data_home = resolve_xdg_dir_strict("XDG_DATA_HOME", ".local/share").ok()?;
    Some(ThemeTargetPaths::under_roots(config_home, data_home))
}
