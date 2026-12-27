//! Language and appearance JSON state schemas (`language.json`, `appearance.json`) for
//! `apps_and_store::state_store`.
//!
//! - **What this file owns**: `MigratedLanguageState`, `MigratedAppearanceState`, their typed
//!   serde defaults, and `MigratedAppearanceState::is_dark`.
//! - **Explicitly does NOT own**: Filesystem I/O (`loader.rs`), theme token generation
//!   (`niridesk-design`), or mutating `appearance.json`.
//! - **Safety & degradation invariants**: Every field carries `#[serde(default)]` or an explicit
//!   typed default function so partial legacy JSON files hydrate safely with zero panics.

use niridesk_ipc::{DockEdge, RailStyle};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MigratedLanguageState {
    #[serde(default = "default_zh_cn")]
    pub ui_language: String,
    #[serde(default)]
    pub session_locale: String,
}

fn default_zh_cn() -> String {
    "zh_CN".to_string()
}

impl Default for MigratedLanguageState {
    fn default() -> Self {
        Self {
            ui_language: default_zh_cn(),
            session_locale: String::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MigratedAppearanceState {
    #[serde(default = "default_preset")]
    pub preset: String,
    #[serde(default = "default_dark")]
    pub color_mode: String,
    #[serde(default = "default_comfort")]
    pub eye_care: String,
    #[serde(default)]
    pub corner_profile: Option<String>,
    #[serde(default)]
    pub reduced_motion: bool,
    #[serde(default = "default_ui_font")]
    pub font: String,
    #[serde(default = "default_font_size")]
    pub font_size: f64,
    #[serde(default = "default_font_scale_f32")]
    pub font_scale: f32,
    #[serde(default = "default_mono_font")]
    pub mono_font: String,
    #[serde(default = "default_mono_size")]
    pub mono_size: f64,
    #[serde(default)]
    pub icon_theme: Option<String>,
    #[serde(default)]
    pub audio_overamp: bool,
    #[serde(default = "default_opacity")]
    pub opacity: f64,
    #[serde(default = "default_true_flag")]
    pub wallpaper_colors: bool,
    #[serde(default)]
    pub wallpaper_seed: Option<String>,
    #[serde(default)]
    pub dynamic_palette_active: bool,
    #[serde(default)]
    pub dynamic_variant: Option<String>,
    #[serde(default)]
    pub dynamic_seeds: Vec<String>,
    #[serde(default)]
    pub optical_frost_ring: Option<bool>,
    #[serde(default)]
    pub hue_nudge_deg: Option<f32>,
    #[serde(default)]
    pub chroma_scale: Option<f32>,
    #[serde(default)]
    pub rail_edge: DockEdge,
    #[serde(default)]
    pub rail_style: RailStyle,
    #[serde(default = "default_true_flag")]
    pub rail_show_telemetry: bool,
    #[serde(default)]
    pub custom_opacity: Option<bool>,
    #[serde(default = "default_stage_ui_residence")]
    pub stage_ui_residence: String,
    #[serde(default = "default_ui_gtk_renderer")]
    pub ui_gtk_renderer: String,
}

fn default_stage_ui_residence() -> String {
    "balanced_resident".into()
}

fn default_ui_gtk_renderer() -> String {
    "vulkan_first".into()
}

fn default_true_flag() -> bool {
    true
}

fn default_font_scale_f32() -> f32 {
    1.0
}

fn default_preset() -> String {
    "niridesk_architectural".into()
}
fn default_dark() -> String {
    "dark".into()
}
fn default_comfort() -> String {
    "comfort".into()
}
fn default_ui_font() -> String {
    "Noto Sans CJK SC".into()
}
fn default_font_size() -> f64 {
    14.0
}
fn default_mono_font() -> String {
    "JetBrainsMono Nerd Font".into()
}
fn default_mono_size() -> f64 {
    11.5
}
fn default_opacity() -> f64 {
    0.95
}

impl Default for MigratedAppearanceState {
    fn default() -> Self {
        Self {
            preset: default_preset(),
            color_mode: default_dark(),
            eye_care: default_comfort(),
            corner_profile: None,
            reduced_motion: false,
            font: default_ui_font(),
            font_size: default_font_size(),
            font_scale: default_font_scale_f32(),
            mono_font: default_mono_font(),
            mono_size: default_mono_size(),
            icon_theme: None,
            audio_overamp: false,
            opacity: default_opacity(),
            wallpaper_colors: true,
            wallpaper_seed: None,
            dynamic_palette_active: false,
            dynamic_variant: None,
            dynamic_seeds: Vec::new(),
            optical_frost_ring: None,
            hue_nudge_deg: None,
            chroma_scale: None,
            rail_edge: DockEdge::Left,
            rail_style: RailStyle::FloatingIslands,
            rail_show_telemetry: true,
            custom_opacity: None,
            stage_ui_residence: default_stage_ui_residence(),
            ui_gtk_renderer: default_ui_gtk_renderer(),
        }
    }
}

impl MigratedAppearanceState {
    pub fn is_dark(&self) -> bool {
        !self.color_mode.trim().eq_ignore_ascii_case("light")
    }
}
