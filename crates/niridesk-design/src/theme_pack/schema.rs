//! Portable `.ndtheme` schema, error taxonomy, slug sanitizer, field validator, and
//! contrast-verified `ResolvedTheme` resolver.

use std::env;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::color_field::{
    DynamicVariant, MAX_CHROMA_SCALE, MAX_HUE_NUDGE_DEG, MIN_CHROMA_SCALE, MIN_HUE_NUDGE_DEG,
    solve_dynamic_theme_tuned,
};
use crate::contrast::Rgb;
use crate::tokens::{
    ColorMode, CornerProfile, MAX_FONT_SCALE, MAX_OPACITY_OVERRIDE, MIN_FONT_SCALE,
    MIN_OPACITY_OVERRIDE, ResolvedTheme, is_bidi_format_char,
};

/// Current portable `.ndtheme` schema version tag.
pub const THEME_PACK_SCHEMA_VERSION: &str = "v1";

/// Maximum permitted serialized `.ndtheme` file size (32 KiB).
pub const MAX_THEME_PACK_BYTES: usize = 32 * 1024;

/// Maximum permitted character count for `name` and `author`.
const MAX_METADATA_CHARS: usize = 64;

/// Strict validation and I/O errors for portable `.ndtheme` theme packs.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum ThemePackError {
    #[error("theme pack exceeds size limit ({bytes} bytes > {max} bytes)")]
    Oversized { bytes: usize, max: usize },

    #[error("invalid .ndtheme JSON: {0}")]
    InvalidJson(String),

    #[error("unsupported .ndtheme schema_version '{0}' (expected 'v1')")]
    UnsupportedSchema(String),

    #[error("invalid field '{field}': {reason}")]
    InvalidField { field: &'static str, reason: String },

    #[error("invalid color hex '{0}'")]
    InvalidColor(String),

    #[error("symlink path rejected for safety: {0}")]
    SymlinkRejected(PathBuf),

    #[error("theme pack I/O error: {0}")]
    Io(String),
}

/// Portable, shareable `.ndtheme` visual configuration descriptor.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ThemePack {
    pub schema_version: String,
    pub name: String,
    pub author: String,
    pub mode: ColorMode,
    pub dynamic_variant: DynamicVariant,
    pub seed_hex: String,
    pub optical_frost_ring: bool,
    pub corner_profile: CornerProfile,
    pub glass_opacity: f32,
    pub font_scale: f32,
    pub hue_nudge_deg: Option<f64>,
    pub chroma_scale: Option<f64>,
}

impl Default for ThemePack {
    fn default() -> Self {
        Self {
            schema_version: THEME_PACK_SCHEMA_VERSION.to_string(),
            name: "NiriDesk".to_string(),
            author: "Local".to_string(),
            mode: ColorMode::Dark,
            dynamic_variant: DynamicVariant::TonalSpot,
            seed_hex: "#39c5bb".to_string(),
            optical_frost_ring: true,
            corner_profile: CornerProfile::SoftTactile,
            glass_opacity: 0.88,
            font_scale: 1.0,
            hue_nudge_deg: None,
            chroma_scale: None,
        }
    }
}

/// Resolve `$XDG_DATA_HOME/niridesk/theme-packs` (falling back to `$HOME/.local/share/...`).
pub fn default_theme_packs_dir() -> Option<PathBuf> {
    let base = env::var_os("XDG_DATA_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/share")))?;
    Some(base.join("niridesk").join("theme-packs"))
}

/// Convert an arbitrary theme name into a safe filesystem filename stem (`[a-z0-9-]`, max 48 chars).
pub fn theme_pack_slug(name: &str) -> String {
    let mut slug = String::new();
    let mut prev_dash = true;
    for ch in name.chars() {
        let lower = ch.to_ascii_lowercase();
        if lower.is_ascii_alphanumeric() {
            slug.push(lower);
            prev_dash = false;
        } else if !prev_dash && slug.len() < 48 {
            slug.push('-');
            prev_dash = true;
        }
        if slug.len() >= 48 {
            break;
        }
    }
    let trimmed = slug.trim_matches('-');
    if trimmed.is_empty() {
        "custom-theme".to_string()
    } else {
        trimmed.to_string()
    }
}

fn validate_metadata_text(
    field: &'static str,
    raw: &str,
    allow_empty: bool,
) -> Result<String, ThemePackError> {
    if raw
        .chars()
        .any(|c| c.is_control() || is_bidi_format_char(c))
    {
        return Err(ThemePackError::InvalidField {
            field,
            reason: "control or invisible Bidi format characters are forbidden".to_string(),
        });
    }
    let trimmed = raw.trim();
    if !allow_empty && trimmed.is_empty() {
        return Err(ThemePackError::InvalidField {
            field,
            reason: "must not be empty".to_string(),
        });
    }
    if trimmed.chars().count() > MAX_METADATA_CHARS {
        return Err(ThemePackError::InvalidField {
            field,
            reason: format!("exceeds {MAX_METADATA_CHARS} characters"),
        });
    }
    Ok(trimmed.to_string())
}

/// Strictly validate and normalize every field in `pack`.
pub fn validate_theme_pack(pack: &ThemePack) -> Result<ThemePack, ThemePackError> {
    if pack
        .schema_version
        .chars()
        .any(|c| c.is_control() || is_bidi_format_char(c))
        || pack.schema_version.trim() != THEME_PACK_SCHEMA_VERSION
    {
        return Err(ThemePackError::UnsupportedSchema(
            pack.schema_version.clone(),
        ));
    }
    let name = validate_metadata_text("name", &pack.name, false)?;
    let author = validate_metadata_text("author", &pack.author, true)?;

    let seed = Rgb::from_hex(&pack.seed_hex)
        .map_err(|_| ThemePackError::InvalidColor(pack.seed_hex.clone()))?;

    if !pack.glass_opacity.is_finite()
        || !(MIN_OPACITY_OVERRIDE..=MAX_OPACITY_OVERRIDE).contains(&pack.glass_opacity)
    {
        return Err(ThemePackError::InvalidField {
            field: "glass_opacity",
            reason: format!(
                "must be finite within {MIN_OPACITY_OVERRIDE:.2}..={MAX_OPACITY_OVERRIDE:.2}"
            ),
        });
    }

    if !pack.font_scale.is_finite()
        || !(MIN_FONT_SCALE..=MAX_FONT_SCALE).contains(&pack.font_scale)
    {
        return Err(ThemePackError::InvalidField {
            field: "font_scale",
            reason: format!("must be finite within {MIN_FONT_SCALE:.2}..={MAX_FONT_SCALE:.2}"),
        });
    }

    let hue_nudge_deg = match pack.hue_nudge_deg {
        Some(v) => {
            if !v.is_finite() || !(MIN_HUE_NUDGE_DEG..=MAX_HUE_NUDGE_DEG).contains(&v) {
                return Err(ThemePackError::InvalidField {
                    field: "hue_nudge_deg",
                    reason: format!(
                        "must be finite within {MIN_HUE_NUDGE_DEG:.1}..={MAX_HUE_NUDGE_DEG:.1}"
                    ),
                });
            }
            Some(v)
        }
        None => None,
    };

    let chroma_scale = match pack.chroma_scale {
        Some(v) => {
            if !v.is_finite() || !(MIN_CHROMA_SCALE..=MAX_CHROMA_SCALE).contains(&v) {
                return Err(ThemePackError::InvalidField {
                    field: "chroma_scale",
                    reason: format!(
                        "must be finite within {MIN_CHROMA_SCALE:.2}..={MAX_CHROMA_SCALE:.2}"
                    ),
                });
            }
            Some(v)
        }
        None => None,
    };

    Ok(ThemePack {
        schema_version: THEME_PACK_SCHEMA_VERSION.to_string(),
        name,
        author,
        mode: pack.mode,
        dynamic_variant: pack.dynamic_variant,
        seed_hex: seed.to_hex(),
        optical_frost_ring: pack.optical_frost_ring,
        corner_profile: pack.corner_profile,
        glass_opacity: pack.glass_opacity,
        font_scale: pack.font_scale,
        hue_nudge_deg,
        chroma_scale,
    })
}

/// Resolve a validated [`ThemePack`] into a contrast-verified [`ResolvedTheme`].
pub fn resolve_theme_pack(pack: &ThemePack) -> Result<ResolvedTheme, ThemePackError> {
    let clean = validate_theme_pack(pack)?;
    let seed = Rgb::from_hex(&clean.seed_hex)
        .map_err(|_| ThemePackError::InvalidColor(clean.seed_hex.clone()))?;
    let mut theme = solve_dynamic_theme_tuned(
        seed,
        clean.dynamic_variant,
        clean.mode,
        crate::tokens::EyeCareMode::Comfort,
        clean.corner_profile,
        clean.hue_nudge_deg.unwrap_or(0.0),
        clean.chroma_scale.unwrap_or(1.0),
        clean.optical_frost_ring,
    );
    // Apply validated opacity & font_scale cleanly preserving elevation deltas.
    let op = clean.glass_opacity;
    let delta_deck = (theme.elevation.deck_opacity - theme.elevation.rail_opacity).max(0.0);
    let delta_studio = (theme.elevation.studio_opacity - theme.elevation.rail_opacity).max(0.0);
    let delta_osd = (theme.elevation.osd_opacity - theme.elevation.rail_opacity).max(0.0);
    theme.elevation.rail_opacity = op;
    theme.elevation.deck_opacity =
        (op + delta_deck).clamp(MIN_OPACITY_OVERRIDE, MAX_OPACITY_OVERRIDE);
    theme.elevation.studio_opacity =
        (op + delta_studio).clamp(MIN_OPACITY_OVERRIDE, MAX_OPACITY_OVERRIDE);
    theme.elevation.osd_opacity =
        (op + delta_osd).clamp(MIN_OPACITY_OVERRIDE, MAX_OPACITY_OVERRIDE);
    theme.elevation.terminal_opacity = op;
    theme.opacity_override = Some(op);
    theme.font_scale = clean.font_scale;
    Ok(theme)
}
