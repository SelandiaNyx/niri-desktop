//! Core design-system token schema and contrast-verified `ResolvedTheme` solver.
//!
//! Defines `ColorMode`, `EyeCareMode`, `CornerProfile` / `CornerGeometry`, `ElevationTokens`,
//! `TypographyPairing`, `RawPalette`, `DesignPreset`, `SemanticRoles`, and `spacing` constants.
//! `DesignPreset::resolve_with_overrides` enforces WCAG AAA/AA ink contrast across all surface
//! elevations while clamping opacity (`0.65..=1.00`) and font scale (`0.85..=1.35`).
//! Does NOT own the preset catalog (`presets.rs`), CSS emission (`gtk_css.rs`), or file I/O (`writers.rs`).

use serde::{Deserialize, Serialize};

use crate::contrast::{AnsiPalette, AnsiSeed, Rgb, WCAG_AA_NORMAL, WCAG_AAA_NORMAL};
use crate::i18n::{IntoUiLocale, UiLocale};

/// Architectural spacing rhythm scale shared across Shell surfaces & Studio panels.
pub mod spacing {
    pub const XS: i32 = 4;
    pub const S: i32 = 8;
    pub const M: i32 = 12;
    pub const L: i32 = 16;
    pub const XL: i32 = 24;
}

/// Active luminance polarity.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ColorMode {
    #[default]
    Dark,
    Light,
}

impl ColorMode {
    pub const ALL: [Self; 2] = [Self::Dark, Self::Light];

    pub const fn is_dark(self) -> bool {
        matches!(self, Self::Dark)
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Dark => "dark",
            Self::Light => "light",
        }
    }

    pub fn from_slug(slug: &str) -> Option<Self> {
        match slug.trim().to_ascii_lowercase().as_str() {
            "dark" | "night" => Some(Self::Dark),
            "light" | "day" => Some(Self::Light),
            _ => None,
        }
    }

    pub fn label(self, locale: impl IntoUiLocale) -> &'static str {
        match (self, locale.into_ui_locale()) {
            (Self::Dark, UiLocale::ZhCn) => "深色",
            (Self::Light, UiLocale::ZhCn) => "浅色",
            (Self::Dark, UiLocale::EnUs) => "Dark",
            (Self::Light, UiLocale::EnUs) => "Light",
        }
    }
}

/// Optional blue-light softening applied prior to WCAG AAA contrast enforcement.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EyeCareMode {
    Standard,
    #[default]
    Comfort,
    NightWarm,
}

impl EyeCareMode {
    pub const ALL: [Self; 3] = [Self::Standard, Self::Comfort, Self::NightWarm];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Standard => "standard",
            Self::Comfort => "comfort",
            Self::NightWarm => "night_warm",
        }
    }

    pub fn from_slug(slug: &str) -> Option<Self> {
        match slug.trim().to_ascii_lowercase().as_str() {
            "standard" | "off" | "none" => Some(Self::Standard),
            "comfort" | "balanced" | "soft" => Some(Self::Comfort),
            "night_warm" | "night-warm" | "warm" | "night" => Some(Self::NightWarm),
            _ => None,
        }
    }

    pub fn label(self, locale: impl IntoUiLocale) -> &'static str {
        match (self, locale.into_ui_locale()) {
            (Self::Standard, UiLocale::ZhCn) => "标准色彩",
            (Self::Comfort, UiLocale::ZhCn) => "柔和护眼",
            (Self::NightWarm, UiLocale::ZhCn) => "夜间暖光",
            (Self::Standard, UiLocale::EnUs) => "Standard",
            (Self::Comfort, UiLocale::EnUs) => "Eye Comfort",
            (Self::NightWarm, UiLocale::EnUs) => "Night Warm",
        }
    }
}

/// Distinct structural corner & border archetypes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CornerProfile {
    /// Razor-sharp architectural drafting: 0px docked rail, 6px sheets, 2px controls, 2px accent spine.
    ArchitecturalCrisp,
    /// Warm hardware-instrument tactile geometry: rounded bento cards, pill badges, generous gaps.
    SoftTactile,
    /// High-density CAD/telemetry HUD: tight 4px/2px technical radii, 3px telemetry spine, 8px layout grid.
    TechnicalChamfer,
}

/// Concrete pixel geometry derived from a `CornerProfile`, including concentric floating-island
/// dimensions (`island_radius_px`, `island_margin_px`, `island_gap_px`) so inner interactive pills
/// nest concentrically (`R_inner = max(2, R_outer - p)`) inside each floating rail segment.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct CornerGeometry {
    pub rail_width_px: u16,
    pub rail_radius_px: u16,
    #[serde(default = "default_island_radius_px")]
    pub island_radius_px: u16,
    #[serde(default = "default_island_margin_px")]
    pub island_margin_px: u16,
    #[serde(default = "default_island_gap_px")]
    pub island_gap_px: u16,
    pub window_radius_px: u16,
    pub deck_radius_px: u16,
    pub card_radius_px: u16,
    pub control_radius_px: u16,
    pub pill_radius_px: u16,
    pub badge_radius_px: u16,
    pub border_width_px: u16,
    pub accent_spine_px: u16,
    pub niri_focus_ring_px: u16,
    pub layout_gap_px: u16,
}

const fn default_island_radius_px() -> u16 {
    12
}

const fn default_island_margin_px() -> u16 {
    8
}

const fn default_island_gap_px() -> u16 {
    10
}

impl CornerProfile {
    pub const ALL: [Self; 3] = [
        Self::ArchitecturalCrisp,
        Self::SoftTactile,
        Self::TechnicalChamfer,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ArchitecturalCrisp => "architectural_crisp",
            Self::SoftTactile => "soft_tactile",
            Self::TechnicalChamfer => "technical_chamfer",
        }
    }

    pub fn from_slug(slug: &str) -> Option<Self> {
        match slug.trim().to_ascii_lowercase().as_str() {
            "architectural_crisp" | "architectural-crisp" | "architectural" | "crisp" => {
                Some(Self::ArchitecturalCrisp)
            }
            "soft_tactile" | "soft-tactile" | "soft" | "tactile" | "rounded" => {
                Some(Self::SoftTactile)
            }
            "technical_chamfer" | "technical-chamfer" | "technical" | "chamfer" | "hud" => {
                Some(Self::TechnicalChamfer)
            }
            _ => None,
        }
    }

    pub fn label(self, locale: impl IntoUiLocale) -> &'static str {
        match (self, locale.into_ui_locale()) {
            (Self::ArchitecturalCrisp, UiLocale::ZhCn) => "建筑锐角",
            (Self::SoftTactile, UiLocale::ZhCn) => "温润触感",
            (Self::TechnicalChamfer, UiLocale::ZhCn) => "工程切角",
            (Self::ArchitecturalCrisp, UiLocale::EnUs) => "Architectural Crisp",
            (Self::SoftTactile, UiLocale::EnUs) => "Soft Tactile",
            (Self::TechnicalChamfer, UiLocale::EnUs) => "Technical Chamfer",
        }
    }

    pub const fn geometry(self) -> CornerGeometry {
        match self {
            Self::ArchitecturalCrisp => CornerGeometry {
                rail_width_px: 48,
                rail_radius_px: 0,
                island_radius_px: 12,
                island_margin_px: 8,
                island_gap_px: 10,
                window_radius_px: 12,
                deck_radius_px: 10,
                card_radius_px: 8,
                control_radius_px: 6,
                pill_radius_px: 6,
                badge_radius_px: 4,
                border_width_px: 1,
                accent_spine_px: 2,
                niri_focus_ring_px: 2,
                layout_gap_px: 12,
            },
            Self::SoftTactile => CornerGeometry {
                rail_width_px: 52,
                rail_radius_px: 14,
                island_radius_px: 20,
                island_margin_px: 10,
                island_gap_px: 12,
                window_radius_px: 16,
                deck_radius_px: 16,
                card_radius_px: 12,
                control_radius_px: 10,
                pill_radius_px: 999,
                badge_radius_px: 8,
                border_width_px: 1,
                accent_spine_px: 0,
                niri_focus_ring_px: 3,
                layout_gap_px: 16,
            },
            Self::TechnicalChamfer => CornerGeometry {
                rail_width_px: 44,
                rail_radius_px: 0,
                island_radius_px: 6,
                island_margin_px: 6,
                island_gap_px: 8,
                window_radius_px: 6,
                deck_radius_px: 6,
                card_radius_px: 4,
                control_radius_px: 3,
                pill_radius_px: 3,
                badge_radius_px: 2,
                border_width_px: 1,
                accent_spine_px: 3,
                niri_focus_ring_px: 2,
                layout_gap_px: 8,
            },
        }
    }
}

/// Surface translucency, shadow depth, hairline contrast, and Niri compositor background effects.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct ElevationTokens {
    pub rail_opacity: f32,
    pub deck_opacity: f32,
    pub studio_opacity: f32,
    pub osd_opacity: f32,
    pub terminal_opacity: f32,
    pub shadow_blur_px: u16,
    pub shadow_spread_px: u16,
    pub shadow_offset_y_px: i16,
    pub shadow_alpha: f32,
    pub niri_blur_enabled: bool,
    pub niri_xray: bool,
    pub niri_noise: f32,
    pub hairline_alpha: f32,
    pub hairline_strong_alpha: f32,
}

/// Font family stack, scale rhythm, and OpenType tabular numeral settings (`"tnum"`).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct TypographyPairing {
    pub ui_sans_family: &'static str,
    pub cjk_fallback_family: &'static str,
    pub display_family: &'static str,
    pub mono_family: &'static str,
    pub base_size_px: f32,
    pub mono_size_pt: f32,
    pub tabular_numerals: bool,
    pub headline_weight: u16,
    pub body_weight: u16,
    pub overline_tracking_px: f32,
}

/// Curated seed palette for a single polarity (`Dark` or `Light`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RawPalette {
    pub background: Rgb,
    pub surface: Rgb,
    pub surface_raised: Rgb,
    pub surface_sunken: Rgb,
    pub ink: Rgb,
    pub muted: Rgb,
    pub accent: Rgb,
    pub secondary: Rgb,
    pub success: Rgb,
    pub warning: Rgb,
    pub error: Rgb,
}

/// Complete architectural preset combining structural geometry, surface physics, typography, and palettes.
#[derive(Debug, Clone, Copy)]
pub struct DesignPreset {
    pub id: &'static str,
    pub label_en: &'static str,
    pub label_zh: &'static str,
    pub tagline_en: &'static str,
    pub tagline_zh: &'static str,
    pub corner_profile: CornerProfile,
    pub elevation: ElevationTokens,
    pub typography: TypographyPairing,
    pub dark: RawPalette,
    pub light: RawPalette,
}

/// Fully contrast-verified tonal elevation & semantic color tokens ready for CSS/KDL/TOML/SVG emission.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SemanticRoles {
    pub surface_sunken: Rgb,
    pub background: Rgb,
    pub surface_low: Rgb,
    pub surface_card: Rgb,
    pub surface_high: Rgb,
    pub surface_highest: Rgb,
    pub ink: Rgb,
    pub ink_secondary: Rgb,
    pub ink_muted: Rgb,
    pub accent: Rgb,
    pub accent_hover: Rgb,
    pub on_accent: Rgb,
    pub accent_container: Rgb,
    pub on_accent_container: Rgb,
    pub secondary: Rgb,
    pub on_secondary: Rgb,
    pub secondary_container: Rgb,
    pub on_secondary_container: Rgb,
    pub success: Rgb,
    pub on_success: Rgb,
    pub warning: Rgb,
    pub on_warning: Rgb,
    pub error: Rgb,
    pub on_error: Rgb,
    pub hairline: Rgb,
    pub hairline_strong: Rgb,
    pub ansi: AnsiPalette,
}

fn default_font_scale() -> f32 {
    1.0
}

/// Resolved, mathematically verified theme snapshot.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ResolvedTheme {
    pub preset_id: String,
    pub label_en: String,
    pub label_zh: String,
    pub mode: ColorMode,
    pub eye_care: EyeCareMode,
    pub corner_profile: CornerProfile,
    pub geometry: CornerGeometry,
    pub elevation: ElevationTokens,
    pub ui_sans_family: String,
    pub cjk_fallback_family: String,
    pub display_family: String,
    pub mono_family: String,
    pub base_size_px: f32,
    pub mono_size_pt: f32,
    #[serde(default = "default_font_scale")]
    pub font_scale: f32,
    #[serde(default)]
    pub opacity_override: Option<f32>,
    #[serde(default)]
    pub icon_theme_override: Option<String>,
    /// When `true`, Niri `focus-ring` renders an optical neutral frost border (`#ffffff94` Dark /
    /// `#101e247a` Light) instead of an accent/secondary gradient so dynamic wallpapers never clash.
    #[serde(default)]
    pub optical_frost_ring: bool,
    pub tabular_numerals: bool,
    pub headline_weight: u16,
    pub body_weight: u16,
    pub overline_tracking_px: f32,
    pub reduced_motion: bool,
    pub roles: SemanticRoles,
}

impl ResolvedTheme {
    /// Return ONLY the active locale's pure single-language preset label.
    pub fn label(&self, locale: impl IntoUiLocale) -> &str {
        match locale.into_ui_locale() {
            UiLocale::ZhCn => &self.label_zh,
            UiLocale::EnUs => &self.label_en,
        }
    }

    /// Override the structural [`CornerProfile`] and recalculate [`CornerGeometry`].
    pub const fn with_corner_profile(mut self, profile: CornerProfile) -> Self {
        self.corner_profile = profile;
        self.geometry = profile.geometry();
        self
    }

    /// Return the effective XDG icon theme (`icon_theme_override` if customized by the user,
    /// falling back to `"Papirus-Dark"` / `"Papirus-Light"` matching the active polarity).
    pub fn effective_icon_theme(&self) -> &str {
        if let Some(ref custom) = self.icon_theme_override {
            let trimmed = custom.trim();
            if !trimmed.is_empty() {
                return trimmed;
            }
        }
        if self.mode.is_dark() {
            "Papirus-Dark"
        } else {
            "Papirus-Light"
        }
    }

    /// Enable or disable Optical Neutral Frost Ring emission in Niri `theme.kdl`.
    pub const fn with_optical_frost_ring(mut self, enabled: bool) -> Self {
        self.optical_frost_ring = enabled;
        self
    }

    /// Apply an optional user-configured XDG icon theme override (preserving `None` when empty).
    pub fn with_icon_theme(mut self, icon_theme: Option<String>) -> Self {
        self.icon_theme_override = icon_theme.and_then(|s| {
            let trimmed = s.trim();
            (!trimmed.is_empty() && !trimmed.contains('\n') && !trimmed.contains('\r'))
                .then(|| trimmed.to_string())
        });
        self
    }

    /// Apply optional user-configured UI sans-serif and monospace font overrides (from
    /// `appearance.json`) so cross-app theme sync and GTK/Qt CSS honor Studio font choices.
    pub fn with_font_overrides(
        mut self,
        ui_family: Option<&str>,
        mono_family: Option<&str>,
        mono_size_pt: Option<f32>,
    ) -> Self {
        if let Some(fam) = ui_family.map(str::trim).filter(|s| !s.is_empty())
            && !fam.contains('\n')
            && !fam.contains('\r')
        {
            self.ui_sans_family = fam.to_string();
            self.cjk_fallback_family = fam.to_string();
        }
        if let Some(mono) = mono_family.map(str::trim).filter(|s| !s.is_empty())
            && !mono.contains('\n')
            && !mono.contains('\r')
        {
            self.mono_family = mono.to_string();
        }
        if let Some(pt) = mono_size_pt.filter(|v| v.is_finite() && (6.0..=48.0).contains(v)) {
            self.mono_size_pt = ((pt * self.font_scale) * 10.0).round() / 10.0;
        }
        self
    }
}

fn apply_eye_care(seed: RawPalette, mode: ColorMode, eye_care: EyeCareMode) -> RawPalette {
    let (warm_pole, bg_w, ink_w) = match (mode, eye_care) {
        (_, EyeCareMode::Standard) => return seed,
        (ColorMode::Dark, EyeCareMode::Comfort) => (Rgb::hex("#1c1712"), 0.10, 0.04),
        (ColorMode::Dark, EyeCareMode::NightWarm) => (Rgb::hex("#241a10"), 0.22, 0.10),
        (ColorMode::Light, EyeCareMode::Comfort) => (Rgb::hex("#f6efe4"), 0.16, 0.04),
        (ColorMode::Light, EyeCareMode::NightWarm) => (Rgb::hex("#efe2cd"), 0.32, 0.08),
    };
    let ink_warm_pole = if mode.is_dark() {
        Rgb::hex("#fff3e0")
    } else {
        Rgb::hex("#261c12")
    };
    RawPalette {
        background: seed.background.mix(warm_pole, bg_w),
        surface: seed.surface.mix(warm_pole, bg_w),
        surface_raised: seed.surface_raised.mix(warm_pole, bg_w),
        surface_sunken: seed.surface_sunken.mix(warm_pole, bg_w),
        ink: seed.ink.mix(ink_warm_pole, ink_w),
        muted: seed.muted.mix(ink_warm_pole, ink_w),
        ..seed
    }
}

/// Minimum allowed surface opacity override (`0.65`).
pub const MIN_OPACITY_OVERRIDE: f32 = 0.65;
/// Maximum allowed surface opacity override (`1.00`).
pub const MAX_OPACITY_OVERRIDE: f32 = 1.00;
/// Minimum allowed typography scale factor (`0.85`).
pub const MIN_FONT_SCALE: f32 = 0.85;
/// Maximum allowed typography scale factor (`1.35`).
pub const MAX_FONT_SCALE: f32 = 1.35;

/// Resolve persisted `appearance.json` opacity fields into an optional preset override.
///
/// Historical `appearance.json` files lacked `custom_opacity` and defaulted `opacity` to either
/// `0.95` or `1.0`. Treating those legacy defaults as explicit overrides flattens Spatial Glass v2's
/// calibrated frosted presets into opaque slabs across Shell, Studio, and Lock.
///
/// Semantics:
/// - `Some(true)`: explicit user override — returns `Some(opacity.clamp(MIN..=MAX))`.
/// - `Some(false)`: explicit preset-native mode — always returns `None`.
/// - `None` (legacy file missing `custom_opacity`): returns `None` for legacy defaults (`0.95`
///   or `1.0` within `0.005`) or out-of-range values; otherwise returns `Some(opacity)`.
pub fn resolve_opacity_override(opacity: f32, custom_opacity: Option<bool>) -> Option<f32> {
    if !opacity.is_finite() {
        return None;
    }
    match custom_opacity {
        Some(true) => Some(opacity.clamp(MIN_OPACITY_OVERRIDE, MAX_OPACITY_OVERRIDE)),
        Some(false) => None,
        None => {
            let is_legacy_default =
                (opacity - 0.95).abs() <= 0.005 || (opacity - 1.0).abs() <= 0.005;
            if is_legacy_default || !(MIN_OPACITY_OVERRIDE..=MAX_OPACITY_OVERRIDE).contains(&opacity)
            {
                None
            } else {
                Some(opacity)
            }
        }
    }
}

impl DesignPreset {
    /// Return ONLY the active locale's pure single-language preset label (`label_zh` or `label_en`).
    pub fn label(&self, locale: impl IntoUiLocale) -> &'static str {
        match locale.into_ui_locale() {
            UiLocale::ZhCn => self.label_zh,
            UiLocale::EnUs => self.label_en,
        }
    }

    /// Return ONLY the active locale's pure single-language preset tagline (`tagline_zh` or `tagline_en`).
    pub fn tagline(&self, locale: impl IntoUiLocale) -> &'static str {
        match locale.into_ui_locale() {
            UiLocale::ZhCn => self.tagline_zh,
            UiLocale::EnUs => self.tagline_en,
        }
    }

    /// Resolve this preset into a WCAG AAA contrast-verified `ResolvedTheme`.
    pub fn resolve(
        &self,
        mode: ColorMode,
        eye_care: EyeCareMode,
        reduced_motion: bool,
    ) -> ResolvedTheme {
        self.resolve_with_overrides(mode, eye_care, reduced_motion, None, None)
    }

    /// Resolve this preset into a WCAG AAA contrast-verified `ResolvedTheme`, applying optional
    /// user overrides for surface translucency (`0.65..=1.0`) and font scale (`0.85..=1.35`).
    pub fn resolve_with_overrides(
        &self,
        mode: ColorMode,
        eye_care: EyeCareMode,
        reduced_motion: bool,
        opacity_override: Option<f32>,
        font_scale: Option<f32>,
    ) -> ResolvedTheme {
        let raw = apply_eye_care(
            match mode {
                ColorMode::Dark => self.dark,
                ColorMode::Light => self.light,
            },
            mode,
            eye_care,
        );

        let dark = mode.is_dark();
        let ink_pole = if dark { Rgb::WHITE } else { Rgb::BLACK };
        let lift_pole = Rgb::WHITE;

        // Build a perceptually separated 6-tier tonal elevation ladder.
        // In Light mode, raw preset `surface` values sit very close to pure white (`lum ~0.95-0.98`),
        // which previously crushed `card -> high -> highest` into indistinguishable white-on-white
        // (`CR ~1.01`). Grounding Light `sunken`/`background`/`low`/`card` slightly deeper into the
        // preset's paper hue restores real perceptible elevation depth across all 6 tiers while
        // preserving strictly ascending luminance (`sunken < bg < low < card < high < highest`).
        let (surface_sunken, background, surface_low, surface_card, surface_high, surface_highest) =
            if dark {
                let sunken = raw.surface_sunken;
                let bg = raw.background;
                let low = bg.mix(raw.surface, 0.55);
                let card = raw.surface;
                let high = raw.surface_raised;
                let highest = high.mix(lift_pole, 0.09);
                (sunken, bg, low, card, high, highest)
            } else {
                let sunken = raw.surface_sunken.mix(ink_pole, 0.065);
                let bg_base = if raw.background.relative_luminance()
                    > raw.surface_sunken.relative_luminance()
                {
                    raw.background.mix(ink_pole, 0.045)
                } else {
                    sunken.mix(lift_pole, 0.22)
                };
                let bg = if bg_base.relative_luminance() > sunken.relative_luminance() + 0.015 {
                    bg_base
                } else {
                    sunken.mix(lift_pole, 0.22)
                };
                let card_seed = bg.mix(raw.surface.mix(bg, 0.22), 0.72);
                let card = if card_seed.relative_luminance() > bg.relative_luminance() + 0.025 {
                    card_seed
                } else {
                    bg.mix(lift_pole, 0.36)
                };
                let low = bg.mix(card, 0.48);
                let high = card.mix(lift_pole, 0.48);
                let highest = high.mix(lift_pole, 0.62);
                (sunken, bg, low, card, high, highest)
            };

        let mut elevation = self.elevation;
        let sanitized_opacity = opacity_override
            .filter(|v| v.is_finite())
            .map(|v| v.clamp(MIN_OPACITY_OVERRIDE, MAX_OPACITY_OVERRIDE));
        if let Some(op) = sanitized_opacity {
            // Preserve the preset's positive elevation offsets (`rail <= deck <= studio`) so
            // lowering `opacity_override` never inverts Deck below Rail or crushes Studio glass.
            let deck_delta = (self.elevation.deck_opacity - self.elevation.rail_opacity).max(0.0);
            let studio_delta =
                (self.elevation.studio_opacity - self.elevation.rail_opacity).max(0.0);
            let osd_delta = (self.elevation.osd_opacity - self.elevation.rail_opacity).max(0.0);
            elevation.rail_opacity = op;
            elevation.deck_opacity =
                (op + deck_delta).clamp(MIN_OPACITY_OVERRIDE, MAX_OPACITY_OVERRIDE);
            elevation.studio_opacity =
                (op + studio_delta).clamp(MIN_OPACITY_OVERRIDE, MAX_OPACITY_OVERRIDE);
            elevation.osd_opacity =
                (op + osd_delta).clamp(MIN_OPACITY_OVERRIDE, MAX_OPACITY_OVERRIDE);
            elevation.terminal_opacity = op;
        }

        // Guard primary, secondary, and muted inks against BOTH opaque surface tiers AND
        // worst-case opposite-luminance sRGB alpha compositing (`#FFFFFF` wallpaper for Dark,
        // `#000000` wallpaper for Light) at the active translucent rail/island opacity.
        let worst_wallpaper = if dark { Rgb::WHITE } else { Rgb::BLACK };
        let worst_glass_card =
            surface_card.composite_over_srgb(f64::from(elevation.rail_opacity), worst_wallpaper);

        // Primary ink achieves >= 7.0:1 WCAG AAA against every opaque tier and worst-case glass
        // (gracefully reaching pure `#FFFFFF`/`#000000` for >= 4.7:1 AA even at extreme 65% glass).
        let mut ink = raw.ink;
        for surf in [
            surface_sunken,
            background,
            surface_low,
            surface_card,
            surface_high,
            surface_highest,
            worst_glass_card,
        ] {
            ink = ink.enforce_contrast(ink_pole, surf, WCAG_AAA_NORMAL);
        }

        // Secondary ink achieves >= 7.0:1 on opaque tiers and >= 4.5:1 on worst-case glass;
        // muted ink achieves >= 4.5:1 across all opaque tiers and worst-case glass.
        let mut ink_secondary = raw.muted.mix(ink, 0.35);
        for surf in [background, surface_card, surface_high] {
            ink_secondary = ink_secondary.enforce_contrast(ink_pole, surf, WCAG_AAA_NORMAL);
        }
        ink_secondary = ink_secondary.enforce_contrast(ink_pole, worst_glass_card, WCAG_AA_NORMAL);

        let mut ink_muted = raw.muted;
        for surf in [
            background,
            surface_card,
            surface_high,
            surface_highest,
            worst_glass_card,
        ] {
            ink_muted = ink_muted.enforce_contrast(ink_pole, surf, WCAG_AA_NORMAL);
        }

        // Accent & semantic colors are contrast-guarded on surfaces and carry AAA `on_*` ink.
        let accent = raw
            .accent
            .enforce_contrast(ink_pole, surface_card, WCAG_AA_NORMAL);
        let accent_hover = accent
            .mix(ink_pole, 0.16)
            .enforce_contrast(ink_pole, surface_card, WCAG_AA_NORMAL);
        let on_accent = accent.ideal_on_color(if dark { Rgb::hex("#051316") } else { Rgb::WHITE });

        let accent_container = surface_card.mix(accent, if dark { 0.22 } else { 0.16 });
        let on_accent_container =
            ink.enforce_contrast(ink_pole, accent_container, WCAG_AAA_NORMAL);

        let secondary = raw
            .secondary
            .enforce_contrast(ink_pole, surface_card, WCAG_AA_NORMAL);
        let on_secondary =
            secondary.ideal_on_color(if dark { Rgb::hex("#180610") } else { Rgb::WHITE });
        let secondary_container = surface_card.mix(secondary, if dark { 0.22 } else { 0.15 });
        let on_secondary_container =
            ink.enforce_contrast(ink_pole, secondary_container, WCAG_AAA_NORMAL);

        // Guard semantic statuses across base surfaces plus tinted danger/badge containers.
        let guard_semantic = |seed: Rgb| -> Rgb {
            let danger_t = if dark { 0.18 } else { 0.10 };
            let badge_t = if dark { 0.16 } else { 0.10 };
            let mut c = seed;
            for surf in [surface_sunken, background, surface_card, surface_high] {
                c = c.enforce_contrast(ink_pole, surf, WCAG_AA_NORMAL);
            }
            for _ in 0..2 {
                let danger_bg = surface_high.mix(c, danger_t);
                let badge_bg = surface_sunken.mix(c, badge_t);
                c = c
                    .enforce_contrast(ink_pole, danger_bg, 4.6)
                    .enforce_contrast(ink_pole, badge_bg, 4.6);
            }
            c
        };

        let success = guard_semantic(raw.success);
        let on_success = success.ideal_on_color(if dark { Rgb::BLACK } else { Rgb::WHITE });

        let warning = guard_semantic(raw.warning);
        let on_warning = warning.ideal_on_color(if dark { Rgb::BLACK } else { Rgb::WHITE });

        let error = guard_semantic(raw.error);
        let on_error = error.ideal_on_color(if dark { Rgb::BLACK } else { Rgb::WHITE });

        let hairline = ink.composite_over(f64::from(self.elevation.hairline_alpha), surface_card);
        let hairline_strong =
            ink.composite_over(f64::from(self.elevation.hairline_strong_alpha), surface_card);

        let ansi = AnsiPalette::derive(AnsiSeed {
            bg: background,
            surface_raised: surface_high,
            ink,
            muted: ink_muted,
            accent,
            secondary,
            success,
            warning,
            error,
            dark_mode: dark,
        });

        let sanitized_scale = font_scale
            .filter(|v| v.is_finite())
            .map(|v| v.clamp(MIN_FONT_SCALE, MAX_FONT_SCALE))
            .unwrap_or(1.0);
        let base_size_px = ((self.typography.base_size_px * sanitized_scale) * 10.0).round() / 10.0;
        let mono_size_pt = ((self.typography.mono_size_pt * sanitized_scale) * 10.0).round() / 10.0;

        ResolvedTheme {
            preset_id: self.id.to_string(),
            label_en: self.label_en.to_string(),
            label_zh: self.label_zh.to_string(),
            mode,
            eye_care,
            corner_profile: self.corner_profile,
            geometry: self.corner_profile.geometry(),
            elevation,
            ui_sans_family: self.typography.ui_sans_family.to_string(),
            cjk_fallback_family: self.typography.cjk_fallback_family.to_string(),
            display_family: self.typography.display_family.to_string(),
            mono_family: self.typography.mono_family.to_string(),
            base_size_px,
            mono_size_pt,
            font_scale: sanitized_scale,
            opacity_override: sanitized_opacity,
            icon_theme_override: None,
            optical_frost_ring: false,
            tabular_numerals: self.typography.tabular_numerals,
            headline_weight: self.typography.headline_weight,
            body_weight: self.typography.body_weight,
            overline_tracking_px: self.typography.overline_tracking_px,
            reduced_motion,
            roles: SemanticRoles {
                surface_sunken,
                background,
                surface_low,
                surface_card,
                surface_high,
                surface_highest,
                ink,
                ink_secondary,
                ink_muted,
                accent,
                accent_hover,
                on_accent,
                accent_container,
                on_accent_container,
                secondary,
                on_secondary,
                secondary_container,
                on_secondary_container,
                success,
                on_success,
                warning,
                on_warning,
                error,
                on_error,
                hairline,
                hairline_strong,
                ansi,
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolve_opacity_override_handles_legacy_defaults_and_explicit_flags() {
        // Legacy files (missing `custom_opacity`) with historical defaults must NOT override glass.
        assert_eq!(resolve_opacity_override(1.0, None), None);
        assert_eq!(resolve_opacity_override(0.998, None), None);
        assert_eq!(resolve_opacity_override(0.95, None), None);
        assert_eq!(resolve_opacity_override(0.952, None), None);
        // Genuine legacy custom values and invalid/NaN values.
        assert_eq!(resolve_opacity_override(0.82, None), Some(0.82));
        assert_eq!(resolve_opacity_override(9.9, None), None);
        assert_eq!(resolve_opacity_override(0.2, None), None);
        assert_eq!(resolve_opacity_override(f32::NAN, None), None);
        // Explicit `custom_opacity: false` always yields preset-native glass.
        assert_eq!(resolve_opacity_override(1.0, Some(false)), None);
        assert_eq!(resolve_opacity_override(0.82, Some(false)), None);
        // Explicit `custom_opacity: true` honors the value and clamps bounds.
        assert_eq!(resolve_opacity_override(1.0, Some(true)), Some(1.0));
        assert_eq!(resolve_opacity_override(0.95, Some(true)), Some(0.95));
        assert_eq!(resolve_opacity_override(0.82, Some(true)), Some(0.82));
        assert_eq!(
            resolve_opacity_override(9.9, Some(true)),
            Some(MAX_OPACITY_OVERRIDE)
        );
        assert_eq!(
            resolve_opacity_override(0.1, Some(true)),
            Some(MIN_OPACITY_OVERRIDE)
        );
        assert_eq!(resolve_opacity_override(f32::NAN, Some(true)), None);
    }
}
