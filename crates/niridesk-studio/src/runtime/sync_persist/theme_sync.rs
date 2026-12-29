//! Convert the live controls to comparable visual values. Only an explicit
//! delta is persisted by the shared editor. Preview and ordinary palette
//! switches never authorize writes to another application's configuration.

use crate::runtime::init_and_ipc::{
    EcoSyncState, StudioRuntime, evaluate_eco_targets, resolve_xdg_theme_targets,
};
use crate::runtime::theme_config::ActiveThemeConfig;
use niridesk_ipc::{DockEdge, RailStyle};
use niridesk_sys::AppearanceConfigFile;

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
}

impl StudioRuntime {
    pub fn persist_and_broadcast_theme(&self, cfg: &ActiveThemeConfig) {
        self.save_theme_controls(cfg);
    }

    pub(crate) async fn probe_eco_targets_async() -> Vec<(&'static str, EcoSyncState)> {
        tokio::task::spawn_blocking(|| {
            resolve_xdg_theme_targets()
                .map(|t| evaluate_eco_targets(&t, None))
                .unwrap_or_default()
        })
        .await
        .unwrap_or_default()
    }
}
