//! Shell layout and stage policy persistence (`DockEdge`, `RailStyle`, residence, renderer)
//! with serialized `appearance.json` updates and live IPC broadcasts.
//!
//! - **Owns**: `StudioRuntime` methods for persisting and broadcasting `rail_edge`,
//!   `rail_style` / `rail_show_telemetry`, and `stage_ui_residence` / `ui_gtk_renderer`.
//! - **Does NOT own**: Full 9-app theme persistence (`theme_sync.rs`) or locale/timezone
//!   updates (`locale_timezone.rs`).
//! - **Safety & Concurrency**: Skips all writes/IPC in `read_only_mode`, serializes
//!   `appearance.json` updates under `theme_write_lock` to avoid dual-write races, bounds
//!   IPC timeouts (`500ms` for edge/style, `600ms` for reload), and contains zero
//!   `.unwrap()`/`.expect()` in production paths.

use std::sync::Arc;
use std::time::Duration;

use niridesk_design::{StageUiResidencePolicy, UiGtkRendererPreference};
use niridesk_ipc::{DaemonRequest, IpcClient};
use niridesk_sys::AppearanceConfigFile;

use crate::runtime::init_and_ipc::StudioRuntime;
use crate::runtime::theme_config::ActiveThemeConfig;

impl StudioRuntime {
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
}
