//! WCAG AAA/AA contrast-verified theme resolution, eye-care color softening, and legacy opacity
//! override normalization.
//!
//! - **What this file owns**: `MIN_OPACITY_OVERRIDE`, `MAX_OPACITY_OVERRIDE`, `MIN_FONT_SCALE`,
//!   `MAX_FONT_SCALE`, [`resolve_opacity_override`], and `DesignPreset::{label, tagline, resolve,
//!   resolve_with_overrides}`.
//! - **Does NOT own**: Token schema definitions (`schema.rs`) or preset definitions (`presets/`).

use crate::contrast::{AnsiPalette, AnsiSeed, Rgb, WCAG_AA_NORMAL, WCAG_AAA_NORMAL};
use crate::i18n::{IntoUiLocale, UiLocale};

use super::schema::{ColorMode, DesignPreset, EyeCareMode, RawPalette, ResolvedTheme, SemanticRoles};

/// Minimum allowed surface opacity override (`0.65`).
pub const MIN_OPACITY_OVERRIDE: f32 = 0.65;
/// Maximum allowed surface opacity override (`1.00`).
pub const MAX_OPACITY_OVERRIDE: f32 = 1.00;
/// Minimum allowed typography scale factor (`0.85`).
pub const MIN_FONT_SCALE: f32 = 0.85;
/// Maximum allowed typography scale factor (`1.35`).
pub const MAX_FONT_SCALE: f32 = 1.35;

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

        // Mirror `color_field::solver::synthesize::derive_container`: guarantee WCAG AAA
        // headroom against `ink_pole` so even bright dark-mode or dark light-mode presets never
        // drop into the mid-luminance dead zone (`0.10 < L < 0.30`) where `on_*_container` either
        // flips polarity or falls below `7.0:1`.
        let container_pole = if dark { Rgb::BLACK } else { Rgb::WHITE };
        let derive_container = |tint: Rgb, light_w: f64| -> (Rgb, Rgb) {
            let raw_container = surface_card.mix(tint, if dark { 0.18 } else { light_w });
            let container = if ink_pole.contrast_ratio(raw_container) >= WCAG_AAA_NORMAL {
                raw_container
            } else {
                raw_container.enforce_contrast(container_pole, ink_pole, WCAG_AAA_NORMAL)
            };
            let on_container = ink.enforce_contrast(ink_pole, container, WCAG_AAA_NORMAL);
            (container, on_container)
        };
        let (accent_container, on_accent_container) = derive_container(accent, 0.16);

        let secondary = raw
            .secondary
            .enforce_contrast(ink_pole, surface_card, WCAG_AA_NORMAL);
        let on_secondary =
            secondary.ideal_on_color(if dark { Rgb::hex("#180610") } else { Rgb::WHITE });
        let (secondary_container, on_secondary_container) = derive_container(secondary, 0.15);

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
