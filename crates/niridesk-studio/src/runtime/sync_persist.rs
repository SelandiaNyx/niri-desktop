//! Cross-app theme persistence, ecosystem target probing, dock/rail/stage/locale/timezone
//! persistence + IPC broadcast, and symlink-safe atomic JSON writer (`write_json_atomic`).

use std::fs;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use niridesk_design::{StageUiResidencePolicy, UiGtkRendererPreference, write_cross_app_themes_pair};
use niridesk_ipc::{DaemonRequest, IpcClient, UiLocale};
use niridesk_sys::{
    AppearanceConfigFile, LanguageConfigFile, NiriClient, read_system_timezone, set_system_timezone,
};

use super::init_and_ipc::{
    EcoSyncState, StudioRuntime, evaluate_eco_targets, resolve_xdg_theme_targets,
};
use super::theme_config::ActiveThemeConfig;

static JSON_TMP_SEQ: AtomicU64 = AtomicU64::new(0);

impl StudioRuntime {
    /// Persist all 9 cross-ecosystem application themes, save `appearance.json`,
    /// and notify `niridesk-shell` via full `DaemonRequest::ReloadTheme`.
    pub fn persist_and_broadcast_theme(&self, cfg: &ActiveThemeConfig) {
        if self.read_only_mode {
            return;
        }
        let (dark_theme, light_theme) = cfg.resolve_theme_pair();
        let preset_id = cfg.preset_id.clone();
        let dark = cfg.mode.is_dark();
        let eye_care = cfg.eye_care.as_str().to_string();
        let corner_profile = cfg.corner_override.map(|p| p.as_str().to_string());
        let reduced_motion = cfg.reduced_motion;
        let rail_edge = cfg.rail_edge;
        let rail_style = cfg.rail_style;
        let rail_show_telemetry = cfg.rail_show_telemetry;
        let custom_opacity = cfg.opacity_override.is_some();
        let opacity = cfg
            .opacity_override
            .unwrap_or(cfg.resolved.elevation.studio_opacity);
        let font_scale = cfg.font_scale;
        let dynamic_palette_active = cfg.dynamic_palette_active;
        let wallpaper_seed = cfg.wallpaper_seed.clone();
        let dynamic_variant = Some(cfg.dynamic_variant.as_str().to_string());
        let dynamic_seeds = cfg.dynamic_seeds.clone();
        let optical_frost_ring = cfg.optical_frost_ring;
        let hue_nudge_deg = cfg.hue_nudge_deg;
        let chroma_scale = cfg.chroma_scale;
        let scale = cfg.output_scale;
        let reload_req = cfg.build_reload_theme_request();
        let sock = self.socket_path.clone();
        let write_lock = Arc::clone(&self.theme_write_lock);

        self.tokio_rt.spawn(async move {
            let _guard = write_lock.lock().await;
            if let Some(targets) = resolve_xdg_theme_targets()
                && let Err(err) =
                    write_cross_app_themes_pair(&dark_theme, &light_theme, dark, &targets, scale)
            {
                tracing::warn!(?err, "failed writing 9-app cross-ecosystem themes");
            }

            let app_path = AppearanceConfigFile::default_path();
            let mut app_cfg = AppearanceConfigFile::load_from(&app_path);
            app_cfg.preset = preset_id;
            app_cfg.color_mode = if dark { "dark".into() } else { "light".into() };
            app_cfg.eye_care = eye_care;
            app_cfg.corner_profile = corner_profile;
            app_cfg.reduced_motion = reduced_motion;
            app_cfg.rail_edge = rail_edge;
            app_cfg.rail_style = rail_style;
            app_cfg.rail_show_telemetry = rail_show_telemetry;
            app_cfg.opacity = f64::from(opacity);
            app_cfg.custom_opacity = Some(custom_opacity);
            app_cfg.font_scale = font_scale;
            app_cfg.dynamic_palette_active = dynamic_palette_active;
            app_cfg.wallpaper_colors = dynamic_palette_active;
            app_cfg.wallpaper_seed = wallpaper_seed;
            app_cfg.dynamic_variant = dynamic_variant;
            if !dynamic_seeds.is_empty() {
                app_cfg.dynamic_seeds = dynamic_seeds;
            }
            app_cfg.optical_frost_ring = optical_frost_ring;
            app_cfg.hue_nudge_deg = hue_nudge_deg;
            app_cfg.chroma_scale = chroma_scale;
            if let Err(err) = app_cfg.save_to(&app_path) {
                tracing::warn!(?err, path = %app_path.display(), "failed saving appearance.json");
            }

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
        let preset_id = cfg.preset_id.clone();
        let dark = cfg.mode.is_dark();
        let eye_care = cfg.eye_care.as_str().to_string();
        let corner_profile = cfg.corner_override.map(|p| p.as_str().to_string());
        let reduced_motion = cfg.reduced_motion;
        let rail_edge = cfg.rail_edge;
        let rail_style = cfg.rail_style;
        let rail_show_telemetry = cfg.rail_show_telemetry;
        let custom_opacity = cfg.opacity_override.is_some();
        let opacity = cfg
            .opacity_override
            .unwrap_or(cfg.resolved.elevation.studio_opacity);
        let font_scale = cfg.font_scale;
        let dynamic_palette_active = cfg.dynamic_palette_active;
        let wallpaper_seed = cfg.wallpaper_seed.clone();
        let dynamic_variant = Some(cfg.dynamic_variant.as_str().to_string());
        let dynamic_seeds = cfg.dynamic_seeds.clone();
        let optical_frost_ring = cfg.optical_frost_ring;
        let hue_nudge_deg = cfg.hue_nudge_deg;
        let chroma_scale = cfg.chroma_scale;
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

                    let app_path = AppearanceConfigFile::default_path();
                    let mut app_cfg = AppearanceConfigFile::load_from(&app_path);
                    app_cfg.preset = preset_id;
                    app_cfg.color_mode = if dark { "dark".into() } else { "light".into() };
                    app_cfg.eye_care = eye_care;
                    app_cfg.corner_profile = corner_profile;
                    app_cfg.reduced_motion = reduced_motion;
                    app_cfg.rail_edge = rail_edge;
                    app_cfg.rail_style = rail_style;
                    app_cfg.rail_show_telemetry = rail_show_telemetry;
                    app_cfg.opacity = f64::from(opacity);
                    app_cfg.custom_opacity = Some(custom_opacity);
                    app_cfg.font_scale = font_scale;
                    app_cfg.dynamic_palette_active = dynamic_palette_active;
                    app_cfg.wallpaper_colors = dynamic_palette_active;
                    app_cfg.wallpaper_seed = wallpaper_seed;
                    app_cfg.dynamic_variant = dynamic_variant;
                    if !dynamic_seeds.is_empty() {
                        app_cfg.dynamic_seeds = dynamic_seeds;
                    }
                    app_cfg.optical_frost_ring = optical_frost_ring;
                    app_cfg.hue_nudge_deg = hue_nudge_deg;
                    app_cfg.chroma_scale = chroma_scale;
                    if let Err(err) = app_cfg.save_to(&app_path) {
                        tracing::warn!(?err, path = %app_path.display(), "failed saving appearance.json");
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

    /// Persist 4-way `DockEdge` to `appearance.json` and dispatch `DaemonRequest::SetDockEdge`
    /// sequentially under `theme_write_lock` (avoiding concurrent dual-write races).
    pub fn persist_and_broadcast_dock_edge(&self, cfg: &ActiveThemeConfig) {
        if self.read_only_mode {
            return;
        }
        let edge = cfg.rail_edge;
        let sock = self.socket_path.clone();
        let write_lock = Arc::clone(&self.theme_write_lock);
        self.tokio_rt.spawn(async move {
            let _guard = write_lock.lock().await;
            let app_path = AppearanceConfigFile::default_path();
            let mut app_cfg = AppearanceConfigFile::load_from(&app_path);
            app_cfg.rail_edge = edge;
            if let Err(err) = app_cfg.save_to(&app_path) {
                tracing::warn!(?err, path = %app_path.display(), "failed saving rail_edge");
            }

            if let Err(err) = tokio::time::timeout(
                Duration::from_millis(500),
                IpcClient::send_oneshot(&sock, DaemonRequest::SetDockEdge { edge }),
            )
            .await
            .map_err(|_| "timeout".to_string())
            .and_then(|r| r.map_err(|e| e.to_string()))
            {
                tracing::debug!(%err, "SetDockEdge IPC failed");
            }
        });
    }

    /// Persist `RailStyle` + independent telemetry island toggle to `appearance.json` and immediately
    /// dispatch `DaemonRequest::SetRailStyle` to `niridesk-shell` for live 5-island reflow.
    pub fn persist_and_broadcast_rail_style(&self, cfg: &ActiveThemeConfig) {
        if self.read_only_mode {
            return;
        }
        let style = cfg.rail_style;
        let show_telemetry = cfg.rail_show_telemetry;
        let sock = self.socket_path.clone();
        let write_lock = Arc::clone(&self.theme_write_lock);
        self.tokio_rt.spawn(async move {
            let _guard = write_lock.lock().await;
            let app_path = AppearanceConfigFile::default_path();
            let mut app_cfg = AppearanceConfigFile::load_from(&app_path);
            app_cfg.rail_style = style;
            app_cfg.rail_show_telemetry = show_telemetry;
            if let Err(err) = app_cfg.save_to(&app_path) {
                tracing::warn!(?err, path = %app_path.display(), "failed saving rail_style");
            }

            if let Err(err) = tokio::time::timeout(
                Duration::from_millis(500),
                IpcClient::send_oneshot(
                    &sock,
                    DaemonRequest::SetRailStyle {
                        style,
                        show_telemetry: Some(show_telemetry),
                    },
                ),
            )
            .await
            .map_err(|_| "timeout".to_string())
            .and_then(|r| r.map_err(|e| e.to_string()))
            {
                tracing::debug!(%err, "SetRailStyle IPC failed");
            }
        });
    }

    /// Persist `StageUiResidencePolicy` & `UiGtkRendererPreference` to `appearance.json` and
    /// trigger an explicit live `ReloadTheme` on `niridesk-shell` so residence policy applies
    /// immediately (while renderer backend changes persist cleanly for the next shell restart).
    pub fn persist_stage_policy_and_reload(
        &self,
        residence: StageUiResidencePolicy,
        renderer: UiGtkRendererPreference,
    ) {
        if self.read_only_mode {
            return;
        }
        let sock = self.socket_path.clone();
        let write_lock = Arc::clone(&self.theme_write_lock);
        self.tokio_rt.spawn(async move {
            let _guard = write_lock.lock().await;
            let app_path = AppearanceConfigFile::default_path();
            let mut app_cfg = AppearanceConfigFile::load_from(&app_path);
            app_cfg.stage_ui_residence = residence.as_str().to_string();
            app_cfg.ui_gtk_renderer = renderer.as_str().to_string();
            if let Err(err) = app_cfg.save_to(&app_path) {
                tracing::warn!(?err, path = %app_path.display(), "failed saving stage policy");
            }
            let reload_req = DaemonRequest::ReloadTheme {
                preset: None,
                dark: None,
                eye_care: None,
                corner_profile: None,
                rail_edge: None,
                locale: None,
                opacity_override: None,
                font_scale: None,
                reduced_motion: None,
                clear_opacity_override: false,
                dynamic_palette: None,
                wallpaper_seed: None,
                dynamic_variant: None,
                optical_frost_ring: None,
                hue_nudge_deg: None,
                chroma_scale: None,
            };
            let _ = tokio::time::timeout(
                Duration::from_millis(600),
                IpcClient::send_oneshot(&sock, reload_req),
            )
            .await;
        });
    }

    /// Persist `UiLocale` to `language.json` and send `DaemonRequest::SetLocale` serialized under
    /// `theme_write_lock` (avoiding concurrent dual-spawn writes against `appearance.json`).
    pub fn persist_and_broadcast_locale(&self, cfg: &ActiveThemeConfig) {
        if self.read_only_mode {
            return;
        }
        let locale = cfg.locale;
        let sock = self.socket_path.clone();
        let write_lock = Arc::clone(&self.theme_write_lock);
        self.tokio_rt.spawn(async move {
            let _guard = write_lock.lock().await;
            let lang_path = LanguageConfigFile::default_path();
            let mut lang_cfg = LanguageConfigFile::load_from(&lang_path);
            lang_cfg.ui_language = locale.as_code().to_string();
            if let Err(err) = lang_cfg.save_to(&lang_path) {
                tracing::warn!(?err, path = %lang_path.display(), "failed saving ui_language");
            }

            if let Err(err) = tokio::time::timeout(
                Duration::from_millis(500),
                IpcClient::send_oneshot(&sock, DaemonRequest::SetLocale { locale }),
            )
            .await
            .map_err(|_| "timeout".to_string())
            .and_then(|r| r.map_err(|e| e.to_string()))
            {
                tracing::debug!(%err, "SetLocale IPC failed");
            }
        });
    }

    /// Persist status-bar/calendar/lockscreen clock timezone settings to `language.json` and
    /// immediately push `DaemonRequest::SetClockTimezone` to `niridesk-shell`.
    pub fn persist_and_broadcast_clock_timezone(
        &self,
        sync_with_system: bool,
        timezone: Option<String>,
    ) {
        if self.read_only_mode {
            return;
        }
        let sock = self.socket_path.clone();
        let write_lock = Arc::clone(&self.theme_write_lock);
        self.tokio_rt.spawn(async move {
            let _guard = write_lock.lock().await;
            let lang_path = LanguageConfigFile::default_path();
            let mut lang_cfg = LanguageConfigFile::load_from(&lang_path);
            lang_cfg.clock_sync_system_tz = sync_with_system;
            if let Some(ref tz) = timezone
                && !tz.trim().is_empty()
            {
                lang_cfg.clock_timezone = tz.trim().to_string();
            }
            if let Err(err) = lang_cfg.save_to(&lang_path) {
                tracing::warn!(?err, path = %lang_path.display(), "failed saving clock timezone");
            }

            if let Err(err) = tokio::time::timeout(
                Duration::from_millis(500),
                IpcClient::send_oneshot(
                    &sock,
                    DaemonRequest::SetClockTimezone {
                        sync_with_system,
                        timezone: if sync_with_system { None } else { timezone },
                    },
                ),
            )
            .await
            .map_err(|_| "timeout".to_string())
            .and_then(|r| r.map_err(|e| e.to_string()))
            {
                tracing::debug!(%err, "SetClockTimezone IPC failed");
            }
        });
    }

    /// Switch the OS system timezone via `org.freedesktop.timedate1` (interactive Polkit prompt)
    /// and notify `niridesk-shell` to refresh its clock if synced with system timezone.
    pub fn apply_system_timezone_async<F>(
        &self,
        target_tz: String,
        clock_sync_system_tz: bool,
        clock_tz: Option<String>,
        on_done: F,
    ) where
        F: FnOnce(Result<String, String>) + 'static,
    {
        if self.read_only_mode {
            let loc = self.theme_state.borrow().locale;
            let msg = match loc {
                UiLocale::ZhCn => "预览模式：已跳过系统时区变更。",
                UiLocale::EnUs => "Preview mode: skipped system timezone change.",
            };
            on_done(Err(msg.to_string()));
            return;
        }
        let sock = self.socket_path.clone();
        self.spawn_on_main(
            async move {
                set_system_timezone(&target_tz)
                    .await
                    .map_err(|e| e.to_string())?;
                let live_tz = read_system_timezone();
                let _ = tokio::time::timeout(
                    Duration::from_millis(500),
                    IpcClient::send_oneshot(
                        &sock,
                        DaemonRequest::SetClockTimezone {
                            sync_with_system: clock_sync_system_tz,
                            timezone: if clock_sync_system_tz { None } else { clock_tz },
                        },
                    ),
                )
                .await;
                Ok(live_tz)
            },
            on_done,
        );
    }
}

pub fn write_json_atomic<T: serde::Serialize>(path: &Path, val: &T) -> std::io::Result<()> {
    use std::io::Write;
    let parent = path.parent().ok_or_else(|| {
        std::io::Error::new(std::io::ErrorKind::InvalidInput, "missing parent directory")
    })?;
    fs::create_dir_all(parent)?;
    // Refuse replacing a symlink target directly in state directories so redirects can't
    // trick atomic writes into overwriting unrelated files.
    if let Ok(meta) = fs::symlink_metadata(path)
        && meta.file_type().is_symlink()
    {
        return Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            format!("refusing to write JSON over symlink: {}", path.display()),
        ));
    }
    let seq = JSON_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let fname = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("state.json");
    let tmp = parent.join(format!(".{fname}.tmp-{}-{seq}", std::process::id()));
    let bytes = serde_json::to_vec_pretty(val).map_err(std::io::Error::other)?;
    let write_res = (|| -> std::io::Result<()> {
        let mut f = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp)?;
        f.write_all(&bytes)?;
        f.sync_all()?;
        Ok(())
    })();
    if let Err(err) = write_res {
        let _ = fs::remove_file(&tmp);
        return Err(err);
    }
    if let Err(err) = fs::rename(&tmp, path) {
        let _ = fs::remove_file(&tmp);
        return Err(err);
    }
    Ok(())
}
