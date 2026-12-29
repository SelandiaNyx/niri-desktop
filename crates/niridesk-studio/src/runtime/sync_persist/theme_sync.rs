//! Cross-ecosystem 9-app theme persistence, `appearance.json` snapshot saving,
//! `ReloadTheme` + `niri LoadConfigFile` dispatch, and read-only target probing.
//!
//! - **Owns**: [`ThemePersistSnapshot`] and `StudioRuntime` methods for writing theme pairs,
//!   saving appearance state, broadcasting `ReloadTheme`, and evaluating ecosystem sync targets.
//! - **Does NOT own**: Shell dock/rail/stage preferences (`shell_prefs.rs`), locale or
//!   timezone persistence (`locale_timezone.rs`), or theme math (`theme_config.rs`).
//! - **Safety & Concurrency**: Every write path skips mutations in `read_only_mode`, holds
//!   `theme_write_lock` to prevent concurrent `appearance.json` dual-write races, bounds IPC
//!   calls to `600ms`, and avoids `.unwrap()`/`.expect()` in production paths.

use std::sync::Arc;
use std::time::Duration;

use niridesk_design::write_cross_app_themes_pair;
use niridesk_ipc::{DockEdge, IpcClient, RailStyle};
use niridesk_sys::{AppearanceConfigFile, NiriClient};

use crate::runtime::init_and_ipc::{
    EcoSyncState, StudioRuntime, evaluate_eco_targets, resolve_xdg_theme_targets,
};
use crate::runtime::theme_config::ActiveThemeConfig;

/// Owned subset of [`ActiveThemeConfig`] transferred across async tasks to update
/// `appearance.json` consistently from both fire-and-forget and status-reporting paths.
pub(super) struct ThemePersistSnapshot {
    preset_id: String,
    dark: bool,
    eye_care: String,
    corner_profile: Option<String>,
    reduced_motion: bool,
    rail_edge: DockEdge,
    rail_style: RailStyle,
    rail_show_telemetry: bool,
    custom_opacity: bool,
    opacity: f32,
    font_scale: f32,
    dynamic_palette_active: bool,
    wallpaper_seed: Option<String>,
    dynamic_variant: Option<String>,
    dynamic_seeds: Vec<String>,
    optical_frost_ring: Option<bool>,
    hue_nudge_deg: Option<f32>,
    chroma_scale: Option<f32>,
}

impl ThemePersistSnapshot {
    pub(super) fn from_config(cfg: &ActiveThemeConfig) -> Self {
        Self {
            preset_id: cfg.preset_id.clone(),
            dark: cfg.mode.is_dark(),
            eye_care: cfg.eye_care.as_str().to_string(),
            corner_profile: cfg.corner_override.map(|p| p.as_str().to_string()),
            reduced_motion: cfg.reduced_motion,
            rail_edge: cfg.rail_edge,
            rail_style: cfg.rail_style,
            rail_show_telemetry: cfg.rail_show_telemetry,
            custom_opacity: cfg.opacity_override.is_some(),
            opacity: cfg
                .opacity_override
                .unwrap_or(cfg.resolved.elevation.studio_opacity),
            font_scale: cfg.font_scale,
            dynamic_palette_active: cfg.dynamic_palette_active,
            wallpaper_seed: cfg.wallpaper_seed.clone(),
            dynamic_variant: Some(cfg.dynamic_variant.as_str().to_string()),
            dynamic_seeds: cfg.dynamic_seeds.clone(),
            optical_frost_ring: cfg.optical_frost_ring,
            hue_nudge_deg: cfg.hue_nudge_deg,
            chroma_scale: cfg.chroma_scale,
        }
    }

    pub(super) fn apply_to(self, app_cfg: &mut AppearanceConfigFile) {
        app_cfg.preset = self.preset_id;
        app_cfg.color_mode = if self.dark {
            "dark".into()
        } else {
            "light".into()
        };
        app_cfg.eye_care = self.eye_care;
        app_cfg.corner_profile = self.corner_profile;
        app_cfg.reduced_motion = self.reduced_motion;
        app_cfg.rail_edge = self.rail_edge;
        app_cfg.rail_style = self.rail_style;
        app_cfg.rail_show_telemetry = self.rail_show_telemetry;
        app_cfg.opacity = f64::from(self.opacity);
        app_cfg.custom_opacity = Some(self.custom_opacity);
        app_cfg.font_scale = self.font_scale;
        app_cfg.dynamic_palette_active = self.dynamic_palette_active;
        app_cfg.wallpaper_colors = self.dynamic_palette_active;
        app_cfg.wallpaper_seed = self.wallpaper_seed;
        app_cfg.dynamic_variant = self.dynamic_variant;
        // Preserve existing extracted seeds when the incoming snapshot carries none.
        if !self.dynamic_seeds.is_empty() {
            app_cfg.dynamic_seeds = self.dynamic_seeds;
        }
        app_cfg.optical_frost_ring = self.optical_frost_ring;
        app_cfg.hue_nudge_deg = self.hue_nudge_deg;
        app_cfg.chroma_scale = self.chroma_scale;
    }

    fn save_to_default_path(self) {
        let app_path = AppearanceConfigFile::default_path();
        let mut app_cfg = AppearanceConfigFile::load_from(&app_path);
        self.apply_to(&mut app_cfg);
        if let Err(err) = app_cfg.save_to(&app_path) {
            tracing::warn!(?err, path = %app_path.display(), "failed saving appearance.json");
        }
    }
}

impl StudioRuntime {
    /// Persist all 9 cross-ecosystem application themes, save `appearance.json`,
    /// and notify `niridesk-shell` via full `DaemonRequest::ReloadTheme`.
    pub fn persist_and_broadcast_theme(&self, cfg: &ActiveThemeConfig) {
        if self.read_only_mode {
            return;
        }
        let (dark_theme, light_theme) = cfg.resolve_theme_pair();
        let snapshot = ThemePersistSnapshot::from_config(cfg);
        let dark = snapshot.dark;
        let scale = cfg.output_scale;
        let reload_req = cfg.build_reload_theme_request();
        let sock = self.socket_path.clone();
        let write_lock = Arc::clone(&self.theme_write_lock);

        self.tokio_rt.spawn(async move {
            let _guard = write_lock.lock().await;
            if let Some(targets) = resolve_xdg_theme_targets() {
                match write_cross_app_themes_pair(&dark_theme, &light_theme, dark, &targets, scale) {
                    Ok(_) => {
                        #[cfg(not(test))]
                        niridesk_sys::fcitx5_manager::notify_fcitx5_theme_updated();
                    }
                    Err(err) => tracing::warn!(?err, "failed writing 9-app cross-ecosystem themes"),
                }
            }

            snapshot.save_to_default_path();

            match tokio::time::timeout(
                Duration::from_millis(600),
                IpcClient::send_oneshot(&sock, reload_req),
            )
            .await
            {
                Ok(Ok(_)) => {}
                Ok(Err(err)) => tracing::debug!(?err, "ReloadTheme IPC failed"),
                Err(_) => tracing::debug!("ReloadTheme IPC timed out"),
            }
            if let Ok(niri) = NiriClient::from_env()
                && let Err(err) = niri
                    .action(niridesk_sys::NiriAction::LoadConfigFile { path: None })
                    .await
            {
                tracing::debug!(?err, "niri LoadConfigFile after theme sync failed");
            }
        });
    }

    /// Probe existing 9-ecosystem target status asynchronously without mutating files.
    pub(crate) async fn probe_eco_targets_async() -> Vec<(&'static str, EcoSyncState)> {
        tokio::task::spawn_blocking(|| {
            resolve_xdg_theme_targets()
                .map(|t| evaluate_eco_targets(&t, None))
                .unwrap_or_default()
        })
        .await
        .unwrap_or_default()
    }

    /// Probe existing 9-ecosystem target status asynchronously without mutating files.
    pub fn probe_eco_target_statuses<F>(&self, on_done: F)
    where
        F: FnOnce(Vec<(&'static str, EcoSyncState)>) + 'static,
    {
        self.spawn_on_main(Self::probe_eco_targets_async(), on_done);
    }

    /// Explicitly write all 9-ecosystem theme targets, save `appearance.json`, notify shell,
    /// and return per-target sync status for interactive feedback.
    pub fn sync_cross_app_themes_with_status<F>(&self, cfg: &ActiveThemeConfig, on_done: F)
    where
        F: FnOnce(Vec<(&'static str, EcoSyncState)>) + 'static,
    {
        if self.read_only_mode {
            self.probe_eco_target_statuses(on_done);
            return;
        }
        let (dark_theme, light_theme) = cfg.resolve_theme_pair();
        let snapshot = ThemePersistSnapshot::from_config(cfg);
        let dark = snapshot.dark;
        let scale = cfg.output_scale;
        let reload_req = cfg.build_reload_theme_request();
        let sock = self.socket_path.clone();
        let write_lock = Arc::clone(&self.theme_write_lock);

        self.spawn_on_main(
            async move {
                let _guard = write_lock.lock().await;
                let results = tokio::task::spawn_blocking(move || {
                    let Some(targets) = resolve_xdg_theme_targets() else {
                        return Vec::new();
                    };
                    let write_err = write_cross_app_themes_pair(
                        &dark_theme,
                        &light_theme,
                        dark,
                        &targets,
                        scale,
                    )
                    .err()
                    .map(|e| e.to_string());

                    snapshot.save_to_default_path();

                    #[cfg(not(test))]
                    if write_err.is_none() {
                        niridesk_sys::fcitx5_manager::notify_fcitx5_theme_updated();
                    }
                    evaluate_eco_targets(&targets, write_err.as_deref())
                })
                .await
                .unwrap_or_default();

                let _ = tokio::time::timeout(
                    Duration::from_millis(600),
                    IpcClient::send_oneshot(&sock, reload_req),
                )
                .await;
                if let Ok(niri) = NiriClient::from_env() {
                    let _ = niri
                        .action(niridesk_sys::NiriAction::LoadConfigFile { path: None })
                        .await;
                }

                results
            },
            on_done,
        );
    }
}
