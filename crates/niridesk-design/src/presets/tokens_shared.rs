//! Shared elevation and typography token constants for the 19 curated `DesignPreset` entries.
//!
//! Does NOT own preset palettes (`catalog_core.rs`, `catalog_extended.rs`) or lookup helpers (`mod.rs`).

use crate::tokens::{ElevationTokens, TypographyPairing};

pub(super) const ELEV_ARCHITECTURAL: ElevationTokens = ElevationTokens {
    rail_opacity: 0.82,
    deck_opacity: 0.87,
    studio_opacity: 0.94,
    osd_opacity: 0.88,
    terminal_opacity: 0.90,
    shadow_blur_px: 28,
    shadow_spread_px: 1,
    shadow_offset_y_px: 10,
    shadow_alpha: 0.42,
    niri_blur_enabled: true,
    niri_xray: true,
    niri_noise: 0.016,
    hairline_alpha: 0.14,
    hairline_strong_alpha: 0.28,
};

pub(super) const ELEV_EDITORIAL_OPAQUE: ElevationTokens = ElevationTokens {
    rail_opacity: 0.98,
    deck_opacity: 0.98,
    studio_opacity: 1.0,
    osd_opacity: 0.98,
    terminal_opacity: 0.97,
    shadow_blur_px: 18,
    shadow_spread_px: 0,
    shadow_offset_y_px: 6,
    shadow_alpha: 0.28,
    niri_blur_enabled: false,
    niri_xray: false,
    niri_noise: 0.0,
    hairline_alpha: 0.16,
    hairline_strong_alpha: 0.32,
};

pub(super) const ELEV_SOFT_FROST: ElevationTokens = ElevationTokens {
    rail_opacity: 0.82,
    deck_opacity: 0.86,
    studio_opacity: 0.93,
    osd_opacity: 0.88,
    terminal_opacity: 0.90,
    shadow_blur_px: 34,
    shadow_spread_px: 2,
    shadow_offset_y_px: 12,
    shadow_alpha: 0.44,
    niri_blur_enabled: true,
    niri_xray: true,
    niri_noise: 0.016,
    hairline_alpha: 0.13,
    hairline_strong_alpha: 0.26,
};

pub(super) const ELEV_TECHNICAL_HUD: ElevationTokens = ElevationTokens {
    rail_opacity: 0.92,
    deck_opacity: 0.94,
    studio_opacity: 0.98,
    osd_opacity: 0.95,
    terminal_opacity: 0.94,
    shadow_blur_px: 16,
    shadow_spread_px: 0,
    shadow_offset_y_px: 6,
    shadow_alpha: 0.50,
    niri_blur_enabled: false,
    niri_xray: false,
    niri_noise: 0.0,
    hairline_alpha: 0.17,
    hairline_strong_alpha: 0.34,
};

pub(super) const ELEV_CYBER_BLUR: ElevationTokens = ElevationTokens {
    rail_opacity: 0.82,
    deck_opacity: 0.86,
    studio_opacity: 0.93,
    osd_opacity: 0.88,
    terminal_opacity: 0.90,
    shadow_blur_px: 30,
    shadow_spread_px: 1,
    shadow_offset_y_px: 10,
    shadow_alpha: 0.46,
    niri_blur_enabled: true,
    niri_xray: true,
    niri_noise: 0.018,
    hairline_alpha: 0.15,
    hairline_strong_alpha: 0.31,
};

/// Calm, low-glare matte Material 3 elevation calibrated for `dusk_material` (`暮岚星蓝`):
/// high-clarity near-opaque Studio/card surfaces with minimal frosted noise and gentle drop shadows.
pub(super) const ELEV_MATERIAL_DUSK: ElevationTokens = ElevationTokens {
    rail_opacity: 0.90,
    deck_opacity: 0.93,
    studio_opacity: 0.98,
    osd_opacity: 0.93,
    terminal_opacity: 0.94,
    shadow_blur_px: 26,
    shadow_spread_px: 0,
    shadow_offset_y_px: 8,
    shadow_alpha: 0.36,
    niri_blur_enabled: true,
    niri_xray: true,
    niri_noise: 0.008,
    hairline_alpha: 0.13,
    hairline_strong_alpha: 0.26,
};

pub(super) const TYPO_ARCHITECTURAL: TypographyPairing = TypographyPairing {
    ui_sans_family: "Adwaita Sans",
    cjk_fallback_family: "Noto Sans CJK SC",
    display_family: "Adwaita Sans",
    mono_family: "JetBrainsMono Nerd Font",
    base_size_px: 13.5,
    mono_size_pt: 11.5,
    tabular_numerals: true,
    headline_weight: 700,
    body_weight: 400,
    overline_tracking_px: 0.9,
};

pub(super) const TYPO_EDITORIAL: TypographyPairing = TypographyPairing {
    ui_sans_family: "Noto Sans",
    cjk_fallback_family: "Noto Sans CJK SC",
    display_family: "Liberation Serif",
    mono_family: "Adwaita Mono",
    base_size_px: 14.0,
    mono_size_pt: 11.0,
    tabular_numerals: true,
    headline_weight: 600,
    body_weight: 400,
    overline_tracking_px: 1.2,
};

pub(super) const TYPO_TACTILE: TypographyPairing = TypographyPairing {
    ui_sans_family: "Noto Sans",
    cjk_fallback_family: "Noto Sans CJK SC",
    display_family: "Noto Sans",
    mono_family: "JetBrainsMono Nerd Font",
    base_size_px: 14.0,
    mono_size_pt: 11.5,
    tabular_numerals: true,
    headline_weight: 700,
    body_weight: 400,
    overline_tracking_px: 0.6,
};

pub(super) const TYPO_HUD: TypographyPairing = TypographyPairing {
    ui_sans_family: "Adwaita Sans",
    cjk_fallback_family: "Noto Sans CJK SC",
    display_family: "JetBrainsMono Nerd Font",
    mono_family: "JetBrainsMono Nerd Font",
    base_size_px: 13.0,
    mono_size_pt: 11.0,
    tabular_numerals: true,
    headline_weight: 700,
    body_weight: 500,
    overline_tracking_px: 1.3,
};
