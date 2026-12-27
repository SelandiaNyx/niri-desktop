//! Core token structs, geometry/polarity/eye-care enums, spacing rhythm, and safe font/icon
//! override guards for `niridesk-design`.
//!
//! - **What this file owns**: `spacing`, `ColorMode`, `EyeCareMode`, `CornerProfile`,
//!   `CornerGeometry`, `ElevationTokens`, `TypographyPairing`, `RawPalette`, `DesignPreset`,
//!   `SemanticRoles`, `ResolvedTheme`, and [`is_safe_token_name`].
//! - **Does NOT own**: WCAG AAA contrast solver or eye-care palette mixing (`resolver.rs`).

use serde::{Deserialize, Serialize};

use crate::contrast::{AnsiPalette, Rgb};
use crate::i18n::{IntoUiLocale, UiLocale};

/// Return `true` if `c` is one of the canonical 17 invisible Unicode Bidi/format characters
/// (`U+061C`, `U+200B..=U+200F`, `U+202A..=U+202E`, `U+2060`, `U+2066..=U+2069`, `U+FEFF`).
pub const fn is_bidi_format_char(c: char) -> bool {
    matches!(
        c,
        '\u{061C}'
            | '\u{200B}'..='\u{200F}'
            | '\u{202A}'..='\u{202E}'
            | '\u{2060}'
            | '\u{2066}'..='\u{2069}'
            | '\u{FEFF}'
    )
}

/// Validate a user-supplied font family or XDG icon theme name so CSS/KDL/INI metacharacters,
/// comment breakouts, control bytes, and invisible Bidi chars cannot inject syntax while keeping
/// spaces, commas, hyphens, and CJK names intact.
pub(crate) fn is_safe_token_name(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 128
        && !s.contains("/*")
        && !s.contains("*/")
        && !s.contains("//")
        && !s.chars().any(|c| {
            c.is_control()
                || is_bidi_format_char(c)
                || matches!(c, '\0' | ';' | '{' | '}' | '"' | '\'' | '\\' | '\u{2028}' | '\u{2029}')
        })
}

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

    /// Return the effective XDG icon theme (`icon_theme_override` if valid and customized by the
    /// user, falling back to `"Papirus-Dark"` / `"Papirus-Light"` matching the active polarity).
    pub fn effective_icon_theme(&self) -> &str {
        if let Some(ref custom) = self.icon_theme_override {
            let trimmed = custom.trim();
            if is_safe_token_name(trimmed) {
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

    /// Apply an optional user-configured XDG icon theme override (preserving `None` when empty or
    /// containing unsafe metacharacters/control bytes).
    pub fn with_icon_theme(mut self, icon_theme: Option<String>) -> Self {
        self.icon_theme_override = icon_theme.and_then(|s| {
            let trimmed = s.trim();
            is_safe_token_name(trimmed).then(|| trimmed.to_string())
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
        if let Some(fam) = ui_family.map(str::trim).filter(|s| is_safe_token_name(s)) {
            self.ui_sans_family = fam.to_string();
            self.cjk_fallback_family = fam.to_string();
        }
        if let Some(mono) = mono_family.map(str::trim).filter(|s| is_safe_token_name(s)) {
            self.mono_family = mono.to_string();
        }
        if let Some(pt) = mono_size_pt.filter(|v| v.is_finite() && (6.0..=48.0).contains(v)) {
            let scale = if self.font_scale.is_finite() {
                self.font_scale
                    .clamp(super::MIN_FONT_SCALE, super::MAX_FONT_SCALE)
            } else {
                1.0
            };
            self.mono_size_pt = ((pt * scale) * 10.0).round() / 10.0;
        }
        self
    }
}
