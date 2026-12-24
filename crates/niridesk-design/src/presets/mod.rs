//! Static catalog of 19 curated dual-polarity (`dark` / `light`) `DesignPreset` definitions.
//!
//! Exposes [`PRESETS`], [`default_preset`], [`all_presets`], and [`find_preset`] (supporting
//! legacy aliases), assembled from:
//! - [`tokens_shared`]: shared elevation and typography presets.
//! - [`catalog_core`]: presets #1–#10 (`niridesk_architectural` through `sora`).
//! - [`catalog_extended`]: presets #11–#19 (`lavender` through `dusk_material`).
//!
//! Does NOT own contrast enforcement (`tokens.rs`), CSS generation (`gtk_css.rs`), or theme file
//! writes (`writers/`). Unknown preset IDs safely fall back via [`default_preset`] without panicking.

mod catalog_core;
mod catalog_extended;
mod tokens_shared;

use crate::tokens::DesignPreset;

use catalog_core::{
    PRESET_01_NIRIDESK_ARCHITECTURAL, PRESET_02_MIKU_BLUEPRINT, PRESET_03_MIKU_CYBER,
    PRESET_04_MIKU_SNOW, PRESET_05_MIKU_SAKURA, PRESET_06_EDITORIAL_MONOGRAPH,
    PRESET_07_GLACIER_TACTILE, PRESET_08_OBSIDIAN_HUD, PRESET_09_SAKURA, PRESET_10_SORA,
};
use catalog_extended::{
    PRESET_11_LAVENDER, PRESET_12_MINT, PRESET_13_NORDIC_FROST, PRESET_14_CATPPUCCIN_MOCHA,
    PRESET_15_TOKYO_NIGHT, PRESET_16_GRUVBOX_PAPER, PRESET_17_EMERALD_FOREST,
    PRESET_18_AMBER_FORGE, PRESET_19_DUSK_MATERIAL,
};

/// 19 curated WCAG AAA (`>= 7.0:1`) architectural, tactile, material-dusk, and technical-HUD presets.
pub const PRESETS: [DesignPreset; 19] = [
    PRESET_01_NIRIDESK_ARCHITECTURAL,
    PRESET_02_MIKU_BLUEPRINT,
    PRESET_03_MIKU_CYBER,
    PRESET_04_MIKU_SNOW,
    PRESET_05_MIKU_SAKURA,
    PRESET_06_EDITORIAL_MONOGRAPH,
    PRESET_07_GLACIER_TACTILE,
    PRESET_08_OBSIDIAN_HUD,
    PRESET_09_SAKURA,
    PRESET_10_SORA,
    PRESET_11_LAVENDER,
    PRESET_12_MINT,
    PRESET_13_NORDIC_FROST,
    PRESET_14_CATPPUCCIN_MOCHA,
    PRESET_15_TOKYO_NIGHT,
    PRESET_16_GRUVBOX_PAPER,
    PRESET_17_EMERALD_FOREST,
    PRESET_18_AMBER_FORGE,
    PRESET_19_DUSK_MATERIAL,
];

/// Return the default architectural preset (`niridesk_architectural`).
pub const fn default_preset() -> &'static DesignPreset {
    &PRESETS[0]
}

/// Return all 19 curated WCAG AAA design presets.
pub const fn all_presets() -> &'static [DesignPreset] {
    &PRESETS
}

/// Find a preset by exact ID or legacy preset alias.
pub fn find_preset(id_or_alias: &str) -> Option<&'static DesignPreset> {
    let key = id_or_alias.trim().to_ascii_lowercase().replace('-', "_");
    if let Some(exact) = PRESETS.iter().find(|p| p.id == key) {
        return Some(exact);
    }
    let canonical = match key.as_str() {
        "niridesk" | "nyx" | "nyx_architectural" | "architectural" => "niridesk_architectural",
        "blueprint" | "miku" => "miku_blueprint",
        "cyber_neon" | "cyber" => "miku_cyber",
        "snow" | "snow_miku" => "miku_snow",
        "sakura_miku" => "miku_sakura",
        "graphite" | "pearl" | "editorial" | "monograph" => "editorial_monograph",
        "glacier" | "ocean" => "glacier_tactile",
        "obsidian_chamfer" | "obsidian" | "telemetry" => "obsidian_hud",
        "sakura_atelier" | "rose" => "sakura",
        "sky" => "sora",
        "violet" | "gemini" => "lavender",
        "aurora" => "mint",
        "nord" | "nordic" | "frost" => "nordic_frost",
        "catppuccin" | "mocha" => "catppuccin_mocha",
        "tokyo" | "tokyonight" => "tokyo_night",
        "gruvbox" | "paper" => "gruvbox_paper",
        "forest" | "emerald" => "emerald_forest",
        "amber" | "forge" => "amber_forge",
        "dusk" | "material" | "dms" | "periwinkle" | "dusk_periwinkle" => "dusk_material",
        other => other,
    };
    PRESETS.iter().find(|p| p.id == canonical)
}
