//! Read-only bridge mapping active `niridesk-design` themes & Wave-4 desktop modes into RGB colors.
//!
//! Responsibilities:
//! - Reads `$XDG_STATE_HOME/niridesk/appearance.json` (or `$HOME/.local/state/...`).
//! - When Track 1B `dynamic_palette_active == true` and `wallpaper_seed` is a valid hex color,
//!   resolves colors via [`niridesk_design::color_field::solve_dynamic_theme_tuned`] applying
//!   clamped OKLCH `hue_nudge_deg` and `chroma_scale`.
//! - Falls back seamlessly to static preset resolution when `dynamic_palette_active == false`,
//!   when the seed is missing/invalid, or when `appearance.json` is missing/corrupt.
//! - Maps Wave-4 Desktop Mode Profiles (`focus`, `gaming`, `presentation`, `eco`, `off`) into
//!   safe hardware [`RgbMode`] + color + brightness presets.
//!
//! Non-goals & safety boundary:
//! - Strictly read-only (never modifies `appearance.json` or opens `/dev/hidraw*`).

use std::fs::OpenOptions;
use std::io::Read;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

use niridesk_design::color_field::{
    DynamicVariant, MAX_CHROMA_SCALE, MAX_HUE_NUDGE_DEG, MIN_CHROMA_SCALE, MIN_HUE_NUDGE_DEG,
    solve_dynamic_theme_tuned,
};
use niridesk_design::{ColorMode, CornerProfile, EyeCareMode, Rgb, default_preset, find_preset};
use serde::{Deserialize, Serialize};

use crate::ene_argb::{RgbColor, RgbMode};

/// Minimal read-only mirror of `~/.local/state/niridesk/appearance.json` (including Track 1B).
#[derive(Debug, Default, Deserialize)]
struct AppearanceJson {
    #[serde(default)]
    preset: String,
    #[serde(default)]
    color_mode: String,
    #[serde(default)]
    eye_care: String,
    #[serde(default)]
    dynamic_palette_active: bool,
    #[serde(default)]
    wallpaper_seed: Option<String>,
    #[serde(default)]
    dynamic_variant: Option<String>,
    #[serde(default)]
    hue_nudge_deg: Option<f64>,
    #[serde(default)]
    chroma_scale: Option<f64>,
    #[serde(default)]
    optical_frost_ring: Option<bool>,
}

/// Resolved hardware RGB palette derived from an active `niridesk-design` preset or Track 1B seed.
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
    #[serde(default)]
    pub dynamic_active: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wallpaper_seed: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dynamic_variant: Option<String>,
}

/// Wave-4 Desktop Mode Profiles mapped onto safe hardware RGB lighting presets.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DesktopLightingMode {
    Focus,
    Gaming,
    Presentation,
    Eco,
    Off,
}

impl DesktopLightingMode {
    pub const ALL: [Self; 5] = [
        Self::Focus,
        Self::Gaming,
        Self::Presentation,
        Self::Eco,
        Self::Off,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Focus => "focus",
            Self::Gaming => "gaming",
            Self::Presentation => "presentation",
            Self::Eco => "eco",
            Self::Off => "off",
        }
    }

    pub fn from_slug(slug: &str) -> Option<Self> {
        match slug.trim().to_ascii_lowercase().as_str() {
            "focus" | "work" | "study" => Some(Self::Focus),
            "gaming" | "game" => Some(Self::Gaming),
            "presentation" | "present" | "meeting" => Some(Self::Presentation),
            "eco" | "power-saver" | "powersaver" | "battery" => Some(Self::Eco),
            "off" | "dark" | "disabled" => Some(Self::Off),
            _ => None,
        }
    }

    /// Resolve this desktop mode into a concrete hardware [`RgbMode`], color, and brightness (`0..=100`).
    pub fn lighting_preset(self, theme: &ThemeRgbColors) -> DesktopModeLightingPreset {
        match self {
            Self::Focus => DesktopModeLightingPreset {
                desktop_mode: self,
                rgb_mode: RgbMode::Static,
                color: theme.secondary,
                brightness: 25,
                description: "calm low-brightness static".to_string(),
            },
            Self::Gaming => DesktopModeLightingPreset {
                desktop_mode: self,
                rgb_mode: RgbMode::Static,
                color: theme.accent,
                brightness: 100,
                description: "vivid theme accent".to_string(),
            },
            Self::Presentation => DesktopModeLightingPreset {
                desktop_mode: self,
                rgb_mode: RgbMode::Static,
                color: RgbColor::new(0xC8, 0xCC, 0xD2),
                brightness: 15,
                description: "subtle neutral dim".to_string(),
            },
            Self::Eco => DesktopModeLightingPreset {
                desktop_mode: self,
                rgb_mode: RgbMode::Static,
                color: theme.accent,
                brightness: 8,
                description: "ultra-low power static dim".to_string(),
            },
            Self::Off => DesktopModeLightingPreset {
                desktop_mode: self,
                rgb_mode: RgbMode::Off,
                color: RgbColor::OFF,
                brightness: 0,
                description: "dark (all LEDs off)".to_string(),
            },
        }
    }
}

/// Concrete hardware RGB parameters derived from a [`DesktopLightingMode`] and active theme.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DesktopModeLightingPreset {
    pub desktop_mode: DesktopLightingMode,
    pub rgb_mode: RgbMode,
    pub color: RgbColor,
    pub brightness: u8,
    pub description: String,
}

/// Default NiriDesk appearance state file (`$XDG_STATE_HOME/niridesk/appearance.json`
/// or `$HOME/.local/state/niridesk/appearance.json`).
pub fn default_appearance_state_path() -> Option<PathBuf> {
    if let Some(xdg) = std::env::var_os("XDG_STATE_HOME")
        && !xdg.is_empty()
    {
        return Some(PathBuf::from(xdg).join("niridesk/appearance.json"));
    }
    std::env::var_os("HOME")
        .filter(|h| !h.is_empty())
        .map(|home| PathBuf::from(home).join(".local/state/niridesk/appearance.json"))
}

/// Load the currently active `niridesk-design` theme colors from the user's state file.
/// Falls back cleanly to [`niridesk_design::default_preset`] if the file is missing or incomplete.
pub fn load_active_theme_colors() -> ThemeRgbColors {
    if let Some(path) = default_appearance_state_path() {
        load_theme_colors_from_path(&path)
    } else {
        resolve_theme_colors(None, ColorMode::Dark, EyeCareMode::Standard, None)
    }
}

fn read_appearance_json_bounded(path: &Path) -> Option<Vec<u8>> {
    const MAX_APPEARANCE_JSON_BYTES: usize = 256 * 1024;
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
        .ok()?;
    let meta = file.metadata().ok()?;
    if !meta.is_file() || meta.len() > MAX_APPEARANCE_JSON_BYTES as u64 {
        return None;
    }
    let cap = usize::try_from(meta.len())
        .unwrap_or(MAX_APPEARANCE_JSON_BYTES)
        .min(64 * 1024);
    let mut buf = Vec::with_capacity(cap);
    file.take((MAX_APPEARANCE_JSON_BYTES as u64).saturating_add(1))
        .read_to_end(&mut buf)
        .ok()?;
    if buf.len() > MAX_APPEARANCE_JSON_BYTES {
        return None;
    }
    Some(buf)
}

/// Load theme RGB colors from an explicit `appearance.json` path (read-only).
///
/// Honors Track 1B dynamic wallpaper palette tuning (`dynamic_palette_active`, `wallpaper_seed`,
/// `dynamic_variant`, `hue_nudge_deg`, `chroma_scale`) and falls back gracefully to static preset
/// resolution on inactive dynamic mode, invalid seed hex, or corrupt/legacy JSON.
pub fn load_theme_colors_from_path(path: &Path) -> ThemeRgbColors {
    let Some(bytes) = read_appearance_json_bounded(path) else {
        return resolve_theme_colors(None, ColorMode::Dark, EyeCareMode::Standard, None);
    };
    let parsed: AppearanceJson = serde_json::from_slice(&bytes).unwrap_or_default();
    let mode = ColorMode::from_slug(&parsed.color_mode).unwrap_or(ColorMode::Dark);
    let eye_care = EyeCareMode::from_slug(&parsed.eye_care).unwrap_or(EyeCareMode::Standard);

    // Only engage Track 1B dynamic synthesis when explicitly enabled AND seed parses cleanly.
    if parsed.dynamic_palette_active
        && let Some(seed_rgb) = parsed
            .wallpaper_seed
            .as_deref()
            .and_then(|raw| Rgb::from_hex(raw).ok())
    {
        let variant = parsed
            .dynamic_variant
            .as_deref()
            .and_then(DynamicVariant::from_slug)
            .unwrap_or(DynamicVariant::TonalSpot);
        let hue_nudge_deg = parsed.hue_nudge_deg.unwrap_or(0.0);
        let chroma_scale = parsed.chroma_scale.unwrap_or(1.0);
        let frost = parsed.optical_frost_ring.unwrap_or(true);
        return resolve_dynamic_theme_colors(
            seed_rgb,
            variant,
            mode,
            hue_nudge_deg,
            chroma_scale,
            frost,
            Some(path.to_path_buf()),
        );
    }

    let preset_opt = if parsed.preset.trim().is_empty() {
        None
    } else {
        Some(parsed.preset.as_str())
    };
    resolve_theme_colors(preset_opt, mode, eye_care, Some(path.to_path_buf()))
}

/// Deterministically resolve hardware RGB colors for a Track 1B dynamic wallpaper seed and tuning.
///
/// Mirrors `niridesk-studio`'s tuning pipeline: non-finite floats fall back to neutral defaults and
/// finite values are clamped to `[MIN_HUE_NUDGE_DEG, MAX_HUE_NUDGE_DEG]` and
/// `[MIN_CHROMA_SCALE, MAX_CHROMA_SCALE]`.
pub fn resolve_dynamic_theme_colors(
    seed: Rgb,
    variant: DynamicVariant,
    color_mode: ColorMode,
    hue_nudge_deg: f64,
    chroma_scale: f64,
    optical_frost_ring: bool,
    source_path: Option<PathBuf>,
) -> ThemeRgbColors {
    let safe_nudge = if hue_nudge_deg.is_finite() {
        hue_nudge_deg.clamp(MIN_HUE_NUDGE_DEG, MAX_HUE_NUDGE_DEG)
    } else {
        0.0
    };
    let safe_scale = if chroma_scale.is_finite() {
        chroma_scale.clamp(MIN_CHROMA_SCALE, MAX_CHROMA_SCALE)
    } else {
        1.0
    };
    let resolved = solve_dynamic_theme_tuned(
        seed,
        variant,
        color_mode,
        niridesk_design::tokens::EyeCareMode::Comfort,
        CornerProfile::SoftTactile,
        safe_nudge,
        safe_scale,
        optical_frost_ring,
    );
    let accent = RgbColor::from(resolved.roles.accent);
    let secondary = RgbColor::from(resolved.roles.secondary);
    ThemeRgbColors {
        preset_id: resolved.preset_id,
        label_en: resolved.label_en,
        label_zh: resolved.label_zh,
        color_mode,
        eye_care: resolved.eye_care,
        accent,
        accent_hex: accent.to_hex(),
        secondary,
        secondary_hex: secondary.to_hex(),
        source_path,
        dynamic_active: true,
        wallpaper_seed: Some(seed.to_hex()),
        dynamic_variant: Some(variant.as_str().to_string()),
    }
}

/// Deterministically resolve hardware RGB colors for any `niridesk-design` preset ID.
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
        dynamic_active: false,
        wallpaper_seed: None,
        dynamic_variant: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn theme_sync_falls_back_on_symlinked_or_oversized_appearance_json() {
        let dir = std::env::temp_dir().join(format!(
            "niridesk-rgb-theme-bounds-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&dir).unwrap();
        let real = dir.join("real.json");
        fs::write(&real, r#"{"preset":"sakura","color_mode":"light"}"#).unwrap();
        let link = dir.join("link.json");
        std::os::unix::fs::symlink(&real, &link).unwrap();
        let huge = dir.join("huge.json");
        fs::write(&huge, vec![b' '; 256 * 1024 + 1]).unwrap();

        let expected_default = resolve_theme_colors(None, ColorMode::Dark, EyeCareMode::Standard, None);
        let sym_colors = load_theme_colors_from_path(&link);
        assert_eq!(sym_colors.preset_id, expected_default.preset_id);
        assert_eq!(sym_colors.color_mode, ColorMode::Dark);

        let huge_colors = load_theme_colors_from_path(&huge);
        assert_eq!(huge_colors.preset_id, expected_default.preset_id);

        let _ = fs::remove_dir_all(&dir);
    }
}
