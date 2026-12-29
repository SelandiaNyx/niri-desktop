//! Structured persistence for `~/.local/state/niridesk/appearance.json`.
//!
//! - **What this file owns**: [`AppearanceConfigFile`], serde defaults, numeric clamping,
//!   mode-string normalization, bounded reads, and atomic JSON writes.
//! - **Managed paths & protocols**: `$XDG_STATE_HOME/niridesk/appearance.json` (`0o644`).
//! - **Explicitly does NOT own**: `language.json` (`language.rs`), CSS generation
//!   (`niridesk-design`), or Niri theme KDL rendering.
//! - **Safety invariants**: Reads via `fs_safe::read_bytes_bounded_strict` (256 KiB cap,
//!   `O_NOFOLLOW`), sanitizes/clamps floats, mode strings, and Bidi/control chars identically on
//!   both `load_from` and `save_to`, preserves unknown keys via `#[serde(flatten)]`, and persists
//!   via `fs_safe::atomic_write_bytes_strict(..., true)`.

use std::path::{Path, PathBuf};

use niridesk_ipc::DockEdge;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use super::super::kdl_helpers::strip_control_and_bidi;
use crate::db::state_root_dir;
use crate::system_ops::{SystemOpsError, default_true_val};

/// Structured reader/writer for `~/.local/state/niridesk/appearance.json`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AppearanceConfigFile {
    #[serde(default = "default_niridesk_preset")]
    pub preset: String,
    #[serde(default = "default_dark_mode")]
    pub color_mode: String,
    #[serde(default = "default_comfort_eye")]
    pub eye_care: String,
    #[serde(default)]
    pub corner_profile: Option<String>,
    #[serde(default)]
    pub reduced_motion: bool,
    #[serde(default = "default_ui_font_name")]
    pub font: String,
    #[serde(default = "default_ui_font_size")]
    pub font_size: f64,
    #[serde(default = "default_font_scale")]
    pub font_scale: f32,
    #[serde(default = "default_mono_font_name")]
    pub mono_font: String,
    #[serde(default = "default_mono_font_size")]
    pub mono_size: f64,
    #[serde(default)]
    pub icon_theme: Option<String>,
    #[serde(default)]
    pub audio_overamp: bool,
    #[serde(default = "default_panel_opacity")]
    pub opacity: f64,
    #[serde(default = "default_true_val")]
    pub wallpaper_colors: bool,
    #[serde(default)]
    pub wallpaper_seed: Option<String>,
    /// Explicit opt-in gate for Phase 1B Dynamic Wallpaper Color Extraction (defaults to `false`
    /// so legacy configs containing dormant `wallpaper_colors: true` never overwrite curated presets).
    #[serde(default)]
    pub dynamic_palette_active: bool,
    #[serde(default)]
    pub dynamic_variant: Option<String>,
    #[serde(default)]
    pub dynamic_seeds: Vec<String>,
    /// `None` = automatic (`true` in dynamic mode, `false` for static presets); `Some(b)` = explicit user preference.
    #[serde(default)]
    pub optical_frost_ring: Option<bool>,
    /// Optional OKLCH hue nudge in degrees (`-30.0..=30.0`) for dynamic wallpaper palettes.
    #[serde(default)]
    pub hue_nudge_deg: Option<f32>,
    /// Optional OKLCH chroma multiplier (`0.50..=1.35`) for dynamic wallpaper palettes.
    #[serde(default)]
    pub chroma_scale: Option<f32>,
    #[serde(default)]
    pub rail_edge: DockEdge,
    #[serde(default)]
    pub rail_style: niridesk_ipc::RailStyle,
    #[serde(default = "default_true_val")]
    pub rail_show_telemetry: bool,
    #[serde(default)]
    pub custom_opacity: Option<bool>,
    #[serde(default = "default_stage_ui_residence")]
    pub stage_ui_residence: String,
    #[serde(default = "default_ui_gtk_renderer")]
    pub ui_gtk_renderer: String,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

fn default_stage_ui_residence() -> String {
    "balanced_resident".to_string()
}
fn default_ui_gtk_renderer() -> String {
    "vulkan_first".to_string()
}

fn default_niridesk_preset() -> String {
    "niridesk_architectural".to_string()
}
fn default_dark_mode() -> String {
    "dark".to_string()
}
fn default_comfort_eye() -> String {
    "comfort".to_string()
}
fn default_ui_font_name() -> String {
    "Noto Sans CJK SC".to_string()
}
fn default_ui_font_size() -> f64 {
    14.0
}
fn default_font_scale() -> f32 {
    1.0
}
fn default_mono_font_name() -> String {
    "JetBrainsMono Nerd Font".to_string()
}
fn default_mono_font_size() -> f64 {
    11.5
}
fn default_panel_opacity() -> f64 {
    0.95
}

impl Default for AppearanceConfigFile {
    fn default() -> Self {
        Self {
            preset: default_niridesk_preset(),
            color_mode: default_dark_mode(),
            eye_care: default_comfort_eye(),
            corner_profile: None,
            reduced_motion: false,
            font: default_ui_font_name(),
            font_size: default_ui_font_size(),
            font_scale: 1.0,
            mono_font: default_mono_font_name(),
            mono_size: default_mono_font_size(),
            icon_theme: None,
            audio_overamp: false,
            opacity: default_panel_opacity(),
            wallpaper_colors: true,
            wallpaper_seed: None,
            dynamic_palette_active: false,
            dynamic_variant: None,
            dynamic_seeds: Vec::new(),
            optical_frost_ring: None,
            hue_nudge_deg: None,
            chroma_scale: None,
            rail_edge: DockEdge::Left,
            rail_style: niridesk_ipc::RailStyle::FloatingIslands,
            rail_show_telemetry: true,
            custom_opacity: None,
            stage_ui_residence: default_stage_ui_residence(),
            ui_gtk_renderer: default_ui_gtk_renderer(),
            extra: Map::new(),
        }
    }
}

impl AppearanceConfigFile {
    pub fn default_path() -> PathBuf {
        state_root_dir().join("appearance.json")
    }

    fn sanitize_in_place(&mut self) {
        self.font_size = if self.font_size.is_finite() {
            self.font_size.clamp(6.0, 48.0)
        } else {
            default_ui_font_size()
        };
        self.mono_size = if self.mono_size.is_finite() {
            self.mono_size.clamp(6.0, 48.0)
        } else {
            default_mono_font_size()
        };
        self.font = strip_control_and_bidi(&self.font, 128);
        self.mono_font = strip_control_and_bidi(&self.mono_font, 128);
        self.icon_theme = self
            .icon_theme
            .take()
            .map(|s| strip_control_and_bidi(&s, 128))
            .filter(|s| !s.is_empty());
        self.opacity = if self.opacity.is_finite() {
            self.opacity.clamp(0.65, 1.0)
        } else {
            default_panel_opacity()
        };
        self.font_scale = if self.font_scale.is_finite() {
            self.font_scale.clamp(0.85, 1.35)
        } else {
            default_font_scale()
        };
        self.hue_nudge_deg = self
            .hue_nudge_deg
            .filter(|v| v.is_finite())
            .map(|v| v.clamp(-30.0, 30.0));
        self.chroma_scale = self
            .chroma_scale
            .filter(|v| v.is_finite())
            .map(|v| v.clamp(0.50, 1.35));
        self.stage_ui_residence = match self
            .stage_ui_residence
            .trim()
            .to_ascii_lowercase()
            .as_str()
        {
            "balanced_resident" | "balanced-resident" | "balanced" | "resident" => {
                "balanced_resident".to_string()
            }
            "eco_on_demand" | "eco-on-demand" | "eco" | "on_demand" | "on-demand" => {
                "eco_on_demand".to_string()
            }
            "ultra_low_latency" | "ultra-low-latency" | "ultra" | "prewarm" => {
                "ultra_low_latency".to_string()
            }
            _ => default_stage_ui_residence(),
        };
        self.ui_gtk_renderer = match self.ui_gtk_renderer.trim().to_ascii_lowercase().as_str() {
            "vulkan_first" | "vulkan-first" | "vulkan" => "vulkan_first".to_string(),
            "gl_forced" | "gl-forced" | "gl" | "opengl" => "gl_forced".to_string(),
            "auto" | "automatic" => "auto".to_string(),
            _ => default_ui_gtk_renderer(),
        };
    }

    pub fn load_from(path: &Path) -> Self {
        crate::fs_safe::read_bytes_bounded_strict(path, 256 * 1024, true)
            .ok()
            .and_then(|b| Self::from_json_checked(&b).ok())
            .unwrap_or_default()
    }

    /// Parse a bounded preference snapshot without turning corrupt input
    /// into a successful reload of the factory defaults.
    pub fn from_json_checked(bytes: &[u8]) -> Result<Self, SystemOpsError> {
        if bytes.len() > 256 * 1024 || bytes.iter().find(|b| !b.is_ascii_whitespace()) != Some(&b'{') {
            return Err(SystemOpsError::Validation("invalid appearance document".into()));
        }
        let mut cfg: Self = serde_json::from_slice(bytes)?;
        cfg.sanitize_in_place();
        Ok(cfg)
    }

    pub fn save_to(&self, path: &Path) -> Result<(), SystemOpsError> {
        let mut clamped = self.clone();
        clamped.sanitize_in_place();
        let mut bytes = serde_json::to_vec_pretty(&clamped)?;
        bytes.push(b'\n');
        crate::fs_safe::atomic_write_bytes_strict(path, &bytes, 0o644, true)?;
        Ok(())
    }
}
