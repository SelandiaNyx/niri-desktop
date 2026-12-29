//! Theme update request parameters, CSS provider LRU cache key, and disk font-override helpers.
//!
//! - **What this file owns**: `ThemeUpdateParams`, `CssCacheKey`,
//!   `MAX_DYNAMIC_CSS_CACHE_ENTRIES`, `sync_appearance_fonts_from_disk`, and
//!   `resolve_font_overrides_from_appearance`.
//! - **Does NOT own**: Live GTK `CssProvider` mutations (`housekeeping`, `apply_live`) or
//!   Day/Night scheduling (`solar_scheduler`).

use niridesk_design::{CornerProfile, EyeCareMode};
use niridesk_ipc::{DockEdge, RailStyle, UiLocale};
use niridesk_sys::AppearanceConfigFile;
use niridesk_sys::text_sanitize::strip_bidi_and_controls;

pub(in crate::daemon) const MAX_DYNAMIC_CSS_CACHE_ENTRIES: usize = 2;

/// Full theme & desktop customization parameters accepted by `ReloadTheme` / `SetDockEdge` / `SetLocale`.
#[derive(Debug, Clone, Default)]
pub struct ThemeUpdateParams {
    pub preset: Option<String>,
    pub dark: Option<bool>,
    pub eye_care: Option<String>,
    pub corner_profile: Option<String>,
    pub rail_edge: Option<DockEdge>,
    pub rail_style: Option<RailStyle>,
    pub rail_show_telemetry: Option<bool>,
    pub locale: Option<UiLocale>,
    pub opacity_override: Option<f32>,
    pub font_scale: Option<f32>,
    pub reduced_motion: Option<bool>,
    pub clear_opacity_override: bool,
    pub dynamic_palette: Option<bool>,
    pub wallpaper_seed: Option<String>,
    pub dynamic_variant: Option<String>,
    pub optical_frost_ring: Option<bool>,
    pub hue_nudge_deg: Option<f32>,
    pub chroma_scale: Option<f32>,
}

impl ThemeUpdateParams {
    /// Return `true` when every explicit override field is unset (i.e. `Super+Ctrl+R` /
    /// `niridesk-ctl reload` / Omni-Ray full desktop hot-reload).
    pub const fn is_explicit_empty_reload(&self) -> bool {
        self.only_rail_fields()
            && self.rail_edge.is_none()
            && self.rail_style.is_none()
            && self.rail_show_telemetry.is_none()
    }

    /// Keep the empty request distinct: it is a full desktop reload. Never let
    /// geometry bypass validation of a second request field such as a palette.
    pub(super) const fn is_rail_only(&self) -> bool {
        self.only_rail_fields()
            && (self.rail_edge.is_some()
                || self.rail_style.is_some()
                || self.rail_show_telemetry.is_some())
    }

    const fn only_rail_fields(&self) -> bool {
        self.preset.is_none()
            && self.dark.is_none()
            && self.eye_care.is_none()
            && self.corner_profile.is_none()
            && self.locale.is_none()
            && self.opacity_override.is_none()
            && self.font_scale.is_none()
            && self.reduced_motion.is_none()
            && !self.clear_opacity_override
            && self.dynamic_palette.is_none()
            && self.wallpaper_seed.is_none()
            && self.dynamic_variant.is_none()
            && self.optical_frost_ring.is_none()
            && self.hue_nudge_deg.is_none()
            && self.chroma_scale.is_none()
    }
}

/// Full cache key differentiating every CSS-affecting theme property so repeat theme,
/// eye-care, corner-profile, opacity, and font-scale swaps reuse pre-parsed `CssProvider`s.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct CssCacheKey {
    pub preset_id: String,
    pub dark: bool,
    pub eye_care: EyeCareMode,
    pub corner_profile: CornerProfile,
    pub reduced_motion: bool,
    pub opacity_bits: Option<u32>,
    pub font_scale_bits: u32,
    pub optical_frost_ring: bool,
    pub ui_sans_family: String,
    pub cjk_fallback_family: String,
    pub display_family: String,
    pub mono_family: String,
    pub roles_hash: u64,
}

impl CssCacheKey {
    pub fn from_theme(theme: &niridesk_design::ResolvedTheme) -> Self {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        theme.roles.background.to_hex().hash(&mut h);
        theme.roles.surface_card.to_hex().hash(&mut h);
        theme.roles.accent.to_hex().hash(&mut h);
        theme.roles.secondary.to_hex().hash(&mut h);
        theme.roles.hairline.to_hex().hash(&mut h);
        theme.roles.ink.to_hex().hash(&mut h);
        Self {
            preset_id: theme.preset_id.clone(),
            dark: theme.mode.is_dark(),
            eye_care: theme.eye_care,
            corner_profile: theme.corner_profile,
            reduced_motion: theme.reduced_motion,
            opacity_bits: theme.opacity_override.map(f32::to_bits),
            font_scale_bits: if theme.font_scale.is_finite() {
                (theme.font_scale.clamp(0.0, 10.0) * 1000.0).round() as u32
            } else {
                1000
            },
            optical_frost_ring: theme.optical_frost_ring,
            ui_sans_family: theme.ui_sans_family.clone(),
            cjk_fallback_family: theme.cjk_fallback_family.clone(),
            display_family: theme.display_family.clone(),
            mono_family: theme.mono_family.clone(),
            roles_hash: h.finish(),
        }
    }
}

/// Sync persisted font families, mono size, and icon theme from disk `appearance.json` into the
/// in-memory `user_state.appearance` snapshot so subsequent incremental theme/edge toggles never
/// revert fonts hydrated by `Super+Ctrl+R`.
pub(super) fn sync_appearance_fonts_from_disk(
    appearance: &mut niridesk_sys::apps_and_store::state_store::MigratedAppearanceState,
    app_cfg: &AppearanceConfigFile,
) {
    appearance.font = app_cfg.font.clone();
    appearance.mono_font = app_cfg.mono_font.clone();
    appearance.mono_size = app_cfg.mono_size;
    appearance.icon_theme = app_cfg.icon_theme.clone();
}

/// Strip C0/DEL/C1 controls and the canonical 17 Bidi/invisible format chars, then trim
/// outer Unicode whitespace. Returns `None` when empty or equal to `default_family`.
fn sanitize_font_override(raw: &str, default_family: &str) -> Option<String> {
    let cleaned = strip_bidi_and_controls(raw, raw.len());
    let trimmed = cleaned.trim();
    (!trimmed.is_empty() && trimmed != default_family).then(|| trimmed.to_string())
}

/// Extract explicit non-default font overrides from `user_state.appearance`, stripping
/// C0/DEL/C1 controls and the canonical 17 Bidi/invisible format chars.
pub(super) fn resolve_font_overrides_from_appearance(
    appearance: &niridesk_sys::apps_and_store::state_store::MigratedAppearanceState,
) -> (Option<String>, Option<String>, Option<f32>) {
    let ui_override = sanitize_font_override(&appearance.font, "Noto Sans CJK SC");
    let mono_override = sanitize_font_override(&appearance.mono_font, "JetBrainsMono Nerd Font");
    let mono_sz = appearance.mono_size;
    let mono_size_override =
        (mono_sz.is_finite() && (6.0..=48.0).contains(&mono_sz) && (mono_sz - 11.5).abs() > 0.05)
            .then_some(mono_sz as f32);
    (ui_override, mono_override, mono_size_override)
}
