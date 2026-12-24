//! Mood profiles (`DynamicVariant`), request & dynamic ID helpers, Contrast Shield metrics,
//! and OKLCH seed hue/chroma nudging.

use serde::{Deserialize, Serialize};

use crate::apca::apca_abs_lc;
use crate::contrast::{Rgb, WCAG_AA_NORMAL, WCAG_AAA_NORMAL};
use crate::i18n::{IntoUiLocale, UiLocale};
use crate::tokens::{ColorMode, CornerProfile, EyeCareMode, ResolvedTheme};

/// Eight perceptual mood profiles controlling surface chroma, accent energy, and secondary hue offset.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DynamicVariant {
    #[default]
    TonalSpot,
    Vibrant,
    Expressive,
    Fidelity,
    Content,
    Neutral,
    Monochrome,
    AnimePop,
}

impl DynamicVariant {
    pub const ALL: [Self; 8] = [
        Self::TonalSpot,
        Self::Vibrant,
        Self::Expressive,
        Self::Fidelity,
        Self::Content,
        Self::Neutral,
        Self::Monochrome,
        Self::AnimePop,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::TonalSpot => "tonal_spot",
            Self::Vibrant => "vibrant",
            Self::Expressive => "expressive",
            Self::Fidelity => "fidelity",
            Self::Content => "content",
            Self::Neutral => "neutral",
            Self::Monochrome => "monochrome",
            Self::AnimePop => "anime_pop",
        }
    }

    pub fn from_slug(slug: &str) -> Option<Self> {
        match slug.trim().to_ascii_lowercase().replace('-', "_").as_str() {
            "tonal_spot" | "tonalspot" | "tonal" | "default" => Some(Self::TonalSpot),
            "vibrant" => Some(Self::Vibrant),
            "expressive" => Some(Self::Expressive),
            "fidelity" => Some(Self::Fidelity),
            "content" => Some(Self::Content),
            "neutral" => Some(Self::Neutral),
            "monochrome" | "mono" => Some(Self::Monochrome),
            "anime_pop" | "animepop" | "anime" => Some(Self::AnimePop),
            _ => None,
        }
    }

    /// Pure single-language label passing `validate_single_language_copy` for `ZhCn` & `EnUs`.
    pub fn label(self, locale: impl IntoUiLocale) -> &'static str {
        match (self, locale.into_ui_locale()) {
            (Self::TonalSpot, UiLocale::ZhCn) => "柔和平衡",
            (Self::Vibrant, UiLocale::ZhCn) => "鲜明活力",
            (Self::Expressive, UiLocale::ZhCn) => "艺术撞色",
            (Self::Fidelity, UiLocale::ZhCn) => "忠实原色",
            (Self::Content, UiLocale::ZhCn) => "自然沉浸",
            (Self::Neutral, UiLocale::ZhCn) => "静谧中性",
            (Self::Monochrome, UiLocale::ZhCn) => "极简黑白",
            (Self::AnimePop, UiLocale::ZhCn) => "动漫高彩",
            (Self::TonalSpot, UiLocale::EnUs) => "Tonal Spot",
            (Self::Vibrant, UiLocale::EnUs) => "Vibrant",
            (Self::Expressive, UiLocale::EnUs) => "Expressive",
            (Self::Fidelity, UiLocale::EnUs) => "Fidelity",
            (Self::Content, UiLocale::EnUs) => "Content",
            (Self::Neutral, UiLocale::EnUs) => "Neutral",
            (Self::Monochrome, UiLocale::EnUs) => "Monochrome",
            (Self::AnimePop, UiLocale::EnUs) => "Anime Pop",
        }
    }
}

/// Complete input specification for solving a contrast-verified dynamic [`ResolvedTheme`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DynamicThemeRequest {
    pub seed: Rgb,
    pub variant: DynamicVariant,
    pub mode: ColorMode,
    pub eye_care: EyeCareMode,
    pub corner_profile: CornerProfile,
    pub reduced_motion: bool,
    pub opacity_override: Option<f32>,
    pub font_scale: Option<f32>,
    pub optical_frost_ring: bool,
}

impl Default for DynamicThemeRequest {
    fn default() -> Self {
        Self {
            seed: Rgb::hex("#39c5bb"),
            variant: DynamicVariant::TonalSpot,
            mode: ColorMode::Dark,
            eye_care: EyeCareMode::Comfort,
            corner_profile: CornerProfile::SoftTactile,
            reduced_motion: false,
            opacity_override: None,
            font_scale: None,
            optical_frost_ring: true,
        }
    }
}

/// Format canonical dynamic preset identifier `dynamic:<variant>:<rrggbb>`.
pub fn format_dynamic_preset_id(variant: DynamicVariant, seed: Rgb) -> String {
    format!(
        "dynamic:{}:{:02x}{:02x}{:02x}",
        variant.as_str(),
        seed.r,
        seed.g,
        seed.b
    )
}

/// Parse a `dynamic:<variant>:<rrggbb>` identifier back into `(DynamicVariant, Rgb)`.
pub fn parse_dynamic_preset_id(preset_id: &str) -> Option<(DynamicVariant, Rgb)> {
    let rest = preset_id.trim().strip_prefix("dynamic:")?;
    let (var_slug, hex_part) = rest.split_once(':')?;
    let variant = DynamicVariant::from_slug(var_slug)?;
    let seed = Rgb::from_hex(hex_part).ok()?;
    Some((variant, seed))
}

#[derive(Clone, Copy)]
pub(super) struct VariantProfile {
    pub surface_chroma_dark: f64,
    pub surface_chroma_light: f64,
    pub accent_chroma_min: f64,
    pub accent_chroma_max: f64,
    pub secondary_hue_shift: f64,
    pub secondary_chroma_scale: f64,
    pub monochrome: bool,
}

pub(super) fn variant_profile(v: DynamicVariant) -> VariantProfile {
    match v {
        DynamicVariant::TonalSpot => VariantProfile {
            surface_chroma_dark: 0.022,
            surface_chroma_light: 0.014,
            accent_chroma_min: 0.11,
            accent_chroma_max: 0.17,
            secondary_hue_shift: 34.0,
            secondary_chroma_scale: 0.85,
            monochrome: false,
        },
        DynamicVariant::Vibrant => VariantProfile {
            surface_chroma_dark: 0.032,
            surface_chroma_light: 0.020,
            accent_chroma_min: 0.16,
            accent_chroma_max: 0.23,
            secondary_hue_shift: 42.0,
            secondary_chroma_scale: 0.95,
            monochrome: false,
        },
        DynamicVariant::Expressive => VariantProfile {
            surface_chroma_dark: 0.028,
            surface_chroma_light: 0.018,
            accent_chroma_min: 0.14,
            accent_chroma_max: 0.21,
            secondary_hue_shift: 120.0,
            secondary_chroma_scale: 0.95,
            monochrome: false,
        },
        DynamicVariant::Fidelity => VariantProfile {
            surface_chroma_dark: 0.026,
            surface_chroma_light: 0.016,
            accent_chroma_min: 0.08,
            accent_chroma_max: 0.22,
            secondary_hue_shift: 22.0,
            secondary_chroma_scale: 0.80,
            monochrome: false,
        },
        DynamicVariant::Content => VariantProfile {
            surface_chroma_dark: 0.024,
            surface_chroma_light: 0.015,
            accent_chroma_min: 0.09,
            accent_chroma_max: 0.19,
            secondary_hue_shift: -28.0,
            secondary_chroma_scale: 0.82,
            monochrome: false,
        },
        DynamicVariant::Neutral => VariantProfile {
            surface_chroma_dark: 0.010,
            surface_chroma_light: 0.008,
            accent_chroma_min: 0.045,
            accent_chroma_max: 0.09,
            secondary_hue_shift: 20.0,
            secondary_chroma_scale: 0.70,
            monochrome: false,
        },
        DynamicVariant::Monochrome => VariantProfile {
            surface_chroma_dark: 0.0,
            surface_chroma_light: 0.0,
            accent_chroma_min: 0.0,
            accent_chroma_max: 0.0,
            secondary_hue_shift: 0.0,
            secondary_chroma_scale: 0.0,
            monochrome: true,
        },
        DynamicVariant::AnimePop => VariantProfile {
            surface_chroma_dark: 0.030,
            surface_chroma_light: 0.018,
            accent_chroma_min: 0.18,
            accent_chroma_max: 0.26,
            secondary_hue_shift: 145.0,
            secondary_chroma_scale: 1.0,
            monochrome: false,
        },
    }
}

/// Minimum permitted dynamic accent hue nudge in degrees.
pub const MIN_HUE_NUDGE_DEG: f64 = -30.0;
/// Maximum permitted dynamic accent hue nudge in degrees.
pub const MAX_HUE_NUDGE_DEG: f64 = 30.0;
/// Minimum permitted dynamic chroma multiplier.
pub const MIN_CHROMA_SCALE: f64 = 0.50;
/// Maximum permitted dynamic chroma multiplier.
pub const MAX_CHROMA_SCALE: f64 = 1.35;

/// Per-surface legibility readout combining authoritative WCAG 2.1 ratio and APCA `0.0.98G-4g` `|Lc|`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ContrastTierMetric {
    pub surface_name: &'static str,
    pub wcag_ratio: f64,
    pub apca_abs_lc: f64,
    pub passes_aaa: bool,
    pub passes_aa: bool,
}

impl ContrastTierMetric {
    fn evaluate(surface_name: &'static str, ink: Rgb, surface: Rgb) -> Self {
        let wcag_ratio = ink.contrast_ratio(surface);
        let apca_abs_lc = apca_abs_lc(ink, surface);
        Self {
            surface_name,
            wcag_ratio,
            apca_abs_lc,
            passes_aaa: wcag_ratio >= WCAG_AAA_NORMAL,
            passes_aa: wcag_ratio >= WCAG_AA_NORMAL,
        }
    }
}

/// Live Contrast Shield telemetry across the three primary reading surfaces (`background`,
/// `surface_card`, `surface_high`) of any [`ResolvedTheme`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ContrastShieldReport {
    pub background: ContrastTierMetric,
    pub surface_card: ContrastTierMetric,
    pub surface_high: ContrastTierMetric,
    pub min_wcag_ratio: f64,
    pub min_apca_abs_lc: f64,
    pub all_pass_aaa: bool,
    pub all_pass_aa: bool,
}

impl ContrastShieldReport {
    /// Compute exact WCAG 2.1 and APCA `0.0.98G-4g` legibility metrics for `theme`.
    pub fn from_theme(theme: &ResolvedTheme) -> Self {
        let ink = theme.roles.ink;
        let background = ContrastTierMetric::evaluate("background", ink, theme.roles.background);
        let surface_card =
            ContrastTierMetric::evaluate("surface_card", ink, theme.roles.surface_card);
        let surface_high =
            ContrastTierMetric::evaluate("surface_high", ink, theme.roles.surface_high);
        let min_wcag_ratio = background
            .wcag_ratio
            .min(surface_card.wcag_ratio)
            .min(surface_high.wcag_ratio);
        let min_apca_abs_lc = background
            .apca_abs_lc
            .min(surface_card.apca_abs_lc)
            .min(surface_high.apca_abs_lc);
        let all_pass_aaa =
            background.passes_aaa && surface_card.passes_aaa && surface_high.passes_aaa;
        let all_pass_aa = background.passes_aa && surface_card.passes_aa && surface_high.passes_aa;
        Self {
            background,
            surface_card,
            surface_high,
            min_wcag_ratio,
            min_apca_abs_lc,
            all_pass_aaa,
            all_pass_aa,
        }
    }

    /// Return the three audited tiers in ascending elevation order.
    pub const fn tiers(&self) -> [&ContrastTierMetric; 3] {
        [&self.background, &self.surface_card, &self.surface_high]
    }
}

/// Compute a [`ContrastShieldReport`] for `theme`.
pub fn compute_contrast_shield(theme: &ResolvedTheme) -> ContrastShieldReport {
    ContrastShieldReport::from_theme(theme)
}

/// Sanitize and clamp hue nudge (`-30°..=+30°`) and chroma scale (`0.50..=1.35`), then apply them
/// to `seed` in perceptual OKLCH space with constant-hue gamut mapping.
///
/// Non-finite inputs (`NaN` / `±Inf`) safely fall back to neutral defaults (`0.0°`, `1.0`).
pub fn nudge_and_scale_seed(seed: Rgb, hue_nudge_deg: f64, chroma_scale: f64) -> Rgb {
    let nudge = if hue_nudge_deg.is_finite() {
        hue_nudge_deg.clamp(MIN_HUE_NUDGE_DEG, MAX_HUE_NUDGE_DEG)
    } else {
        0.0
    };
    let scale = if chroma_scale.is_finite() {
        chroma_scale.clamp(MIN_CHROMA_SCALE, MAX_CHROMA_SCALE)
    } else {
        1.0
    };
    if nudge.abs() < 1e-6 && (scale - 1.0).abs() < 1e-6 {
        return seed;
    }
    let (l, c, h) = seed.to_oklch();
    // Preserve true neutrals when scaling/nudging near-achromatic seeds.
    if c < 0.005 {
        return seed;
    }
    let next_h = (h + nudge).rem_euclid(360.0);
    let next_c = (c * scale).clamp(0.0, 0.37);
    Rgb::from_oklch(l, next_c, next_h)
}
