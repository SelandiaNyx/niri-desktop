//! Read-only loader bridging the active `selandia-design` theme preset into hardware RGB colors.
//!
//! Reads `~/.local/state/selandia-niri/appearance.json` (respecting `$XDG_STATE_HOME`),
//! resolves the active [`selandia_design::DesignPreset`] with its active [`ColorMode`] and
//! [`EyeCareMode`], and exposes both the primary `accent` and `secondary` RGB colors.

use std::fs;
use std::path::{Path, PathBuf};

use selandia_design::{ColorMode, EyeCareMode, default_preset, find_preset};
use serde::{Deserialize, Serialize};

use crate::ene_argb::RgbColor;

/// Minimal read-only mirror of `~/.local/state/selandia-niri/appearance.json`.
#[derive(Debug, Default, Deserialize)]
struct AppearanceJson {
    #[serde(default)]
    preset: String,
    #[serde(default)]
    color_mode: String,
    #[serde(default)]
    eye_care: String,
}

/// Resolved hardware RGB palette derived from an active `selandia-design` preset.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ThemeRgbColors {
    pub preset_id: String,
    pub label_en: String,
    pub label_zh: String,
    pub color_mode: ColorMode,
    pub eye_care: EyeCareMode,
    pub accent: RgbColor,
    pub accent_hex: String,
    pub secondary: RgbColor,
    pub secondary_hex: String,
    pub source_path: Option<PathBuf>,
}

/// Default Selandia appearance state file (`$XDG_STATE_HOME/selandia-niri/appearance.json`
/// or `$HOME/.local/state/selandia-niri/appearance.json`).
pub fn default_appearance_state_path() -> Option<PathBuf> {
    if let Some(xdg) = std::env::var_os("XDG_STATE_HOME")
        && !xdg.is_empty()
    {
        return Some(PathBuf::from(xdg).join("selandia-niri/appearance.json"));
    }
    std::env::var_os("HOME")
        .filter(|h| !h.is_empty())
        .map(|home| PathBuf::from(home).join(".local/state/selandia-niri/appearance.json"))
}

/// Load the currently active `selandia-design` theme colors from the user's state file.
/// Falls back cleanly to [`selandia_design::default_preset`] if the file is missing or incomplete.
pub fn load_active_theme_colors() -> ThemeRgbColors {
    if let Some(path) = default_appearance_state_path() {
        load_theme_colors_from_path(&path)
    } else {
        resolve_theme_colors(None, ColorMode::Dark, EyeCareMode::Standard, None)
    }
}

/// Load theme RGB colors from an explicit `appearance.json` path (read-only).
pub fn load_theme_colors_from_path(path: &Path) -> ThemeRgbColors {
    let Ok(bytes) = fs::read(path) else {
        return resolve_theme_colors(None, ColorMode::Dark, EyeCareMode::Standard, None);
    };
    let parsed: AppearanceJson = serde_json::from_slice(&bytes).unwrap_or_default();
    let mode = ColorMode::from_slug(&parsed.color_mode).unwrap_or(ColorMode::Dark);
    let eye_care = EyeCareMode::from_slug(&parsed.eye_care).unwrap_or(EyeCareMode::Standard);
    let preset_opt = if parsed.preset.trim().is_empty() {
        None
    } else {
        Some(parsed.preset.as_str())
    };
    resolve_theme_colors(preset_opt, mode, eye_care, Some(path.to_path_buf()))
}

/// Deterministically resolve hardware RGB colors for any `selandia-design` preset ID.
pub fn resolve_theme_colors(
    preset_id: Option<&str>,
    color_mode: ColorMode,
    eye_care: EyeCareMode,
    source_path: Option<PathBuf>,
) -> ThemeRgbColors {
    let preset = preset_id
        .and_then(find_preset)
        .unwrap_or_else(default_preset);
    let resolved = preset.resolve(color_mode, eye_care, false);
    let accent = RgbColor::from(resolved.roles.accent);
    let secondary = RgbColor::from(resolved.roles.secondary);
    ThemeRgbColors {
        preset_id: resolved.preset_id,
        label_en: resolved.label_en,
        label_zh: resolved.label_zh,
        color_mode,
        eye_care,
        accent,
        accent_hex: accent.to_hex(),
        secondary,
        secondary_hex: secondary.to_hex(),
        source_path,
    }
}
