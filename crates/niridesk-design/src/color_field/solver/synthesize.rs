//! Dynamic [`ResolvedTheme`] synthesis combining elevation surfaces, WCAG AAA/APCA inks,
//! accent/secondary hues, semantic status colors, hairlines, ANSI palette, and typography.
//!
//! ## Scope & Invariants
//! - Primary `ink` satisfies WCAG 2.1 AAA `>= 7.0:1` across all 6 opaque elevation tiers AND
//!   the worst-case composited glass backing.
//! - Non-finite `chroma_scale`, `opacity_override`, and `font_scale` inputs safely fall back
//!   to neutral/clamped defaults.

use super::contrast::{AnsiPaletteInputs, derive_ansi_palette, solve_oklch_contrast};
use super::surfaces::build_elevation_ladder;
use crate::apca::APCA_STRONG_BODY_LC;
use crate::color_field::variants::{
    DynamicThemeRequest, MAX_CHROMA_SCALE, MIN_CHROMA_SCALE, format_dynamic_preset_id,
    variant_profile,
};
use crate::contrast::{Rgb, WCAG_AA_NORMAL, WCAG_AAA_NORMAL};
use crate::i18n::UiLocale;
use crate::presets::default_preset;
use crate::tokens::{MAX_FONT_SCALE, MIN_FONT_SCALE, ResolvedTheme, SemanticRoles};

/// Assemble a complete contrast-verified [`ResolvedTheme`] from `req` and a chroma multiplier.
pub(super) fn resolve_dynamic_theme_inner(
    req: &DynamicThemeRequest,
    chroma_scale: f64,
) -> ResolvedTheme {
    let base_preset = default_preset();
    let prof = variant_profile(req.variant);
    let dark = req.mode.is_dark();
    let ink_pole = if dark { Rgb::WHITE } else { Rgb::BLACK };
    let safe_scale = if chroma_scale.is_finite() {
        chroma_scale.clamp(MIN_CHROMA_SCALE, MAX_CHROMA_SCALE)
    } else {
        1.0
    };

    let (_sl, sc, sh) = req.seed.to_oklch();
    let base_hue = if prof.monochrome || sc < 0.015 {
        205.0
    } else {
        sh
    };
    let surf_c = if dark {
        prof.surface_chroma_dark * safe_scale
    } else {
        prof.surface_chroma_light * safe_scale
    };

    let ladder = build_elevation_ladder(req, base_hue, surf_c, base_preset.elevation);
    let all_opaque_and_glass = ladder.all_opaque_and_glass();
    let surface_sunken = ladder.surface_sunken;
    let background = ladder.background;
    let surface_low = ladder.surface_low;
    let surface_card = ladder.surface_card;
    let surface_high = ladder.surface_high;
    let surface_highest = ladder.surface_highest;
    let elevation = ladder.elevation;
    let worst_glass_card = ladder.worst_glass_card;

    let ink_c = if prof.monochrome { 0.0 } else { 0.012 };
    let ink = solve_oklch_contrast(
        if dark { 0.94 } else { 0.18 },
        ink_c,
        base_hue,
        &all_opaque_and_glass,
        dark,
        WCAG_AAA_NORMAL,
        APCA_STRONG_BODY_LC,
    );

    let ink_secondary = solve_oklch_contrast(
        if dark { 0.84 } else { 0.28 },
        ink_c * 1.1,
        base_hue,
        &[background, surface_card, surface_high],
        dark,
        WCAG_AAA_NORMAL,
        75.0,
    )
    .enforce_contrast(ink_pole, worst_glass_card, WCAG_AA_NORMAL);

    let ink_muted = solve_oklch_contrast(
        if dark { 0.72 } else { 0.40 },
        ink_c * 1.2,
        base_hue,
        &[
            background,
            surface_card,
            surface_high,
            surface_highest,
            worst_glass_card,
        ],
        dark,
        WCAG_AA_NORMAL,
        60.0,
    );

    // Accent & secondary in OKLCH with constant-hue WCAG AA + APCA enforcement.
    let accent_c = if prof.monochrome {
        0.0
    } else {
        (sc.clamp(prof.accent_chroma_min, prof.accent_chroma_max) * safe_scale).clamp(0.0, 0.30)
    };
    let accent_l = if dark { 0.76 } else { 0.44 };
    let accent = solve_oklch_contrast(
        accent_l,
        accent_c,
        base_hue,
        &[surface_card, background, surface_high],
        dark,
        WCAG_AA_NORMAL,
        60.0,
    );
    let accent_hover = accent
        .mix(ink_pole, 0.16)
        .enforce_contrast(ink_pole, surface_card, WCAG_AA_NORMAL);
    let on_accent = accent.ideal_on_color(if dark { Rgb::hex("#051316") } else { Rgb::WHITE });
    let container_pole = if dark { Rgb::BLACK } else { Rgb::WHITE };
    let derive_container = |tint: Rgb, light_w: f64| -> (Rgb, Rgb) {
        let raw = surface_card.mix(tint, if dark { 0.18 } else { light_w });
        // Guarantee WCAG AAA headroom against `ink_pole` even under `NightWarm` or bright seeds.
        let container = if ink_pole.contrast_ratio(raw) >= WCAG_AAA_NORMAL {
            raw
        } else {
            raw.enforce_contrast(container_pole, ink_pole, WCAG_AAA_NORMAL)
        };
        let on_container = ink.enforce_contrast(ink_pole, container, WCAG_AAA_NORMAL);
        (container, on_container)
    };
    let (accent_container, on_accent_container) = derive_container(accent, 0.16);

    let secondary_h = (base_hue + prof.secondary_hue_shift).rem_euclid(360.0);
    let secondary_c = if prof.monochrome {
        0.0
    } else {
        (accent_c * prof.secondary_chroma_scale).clamp(0.03, 0.24)
    };
    let secondary = solve_oklch_contrast(
        if dark { 0.75 } else { 0.43 },
        secondary_c,
        secondary_h,
        &[surface_card, background, surface_high],
        dark,
        WCAG_AA_NORMAL,
        60.0,
    );
    let on_secondary =
        secondary.ideal_on_color(if dark { Rgb::hex("#180610") } else { Rgb::WHITE });
    let (secondary_container, on_secondary_container) = derive_container(secondary, 0.15);

    // Semantic statuses (green/amber/red) harmonized gently while keeping strict readability.
    let guard_semantic = |hue: f64| -> Rgb {
        let base_c = if prof.monochrome { 0.0 } else { 0.15 };
        let mut c = solve_oklch_contrast(
            if dark { 0.74 } else { 0.42 },
            base_c,
            hue,
            &[surface_sunken, background, surface_card, surface_high],
            dark,
            WCAG_AA_NORMAL,
            60.0,
        );
        let danger_t = if dark { 0.18 } else { 0.10 };
        let badge_t = if dark { 0.16 } else { 0.10 };
        for _ in 0..2 {
            let danger_bg = surface_high.mix(c, danger_t);
            let badge_bg = surface_sunken.mix(c, badge_t);
            c = c
                .enforce_contrast(ink_pole, danger_bg, 4.6)
                .enforce_contrast(ink_pole, badge_bg, 4.6);
        }
        c
    };

    let success = guard_semantic(145.0);
    let on_success = success.ideal_on_color(if dark { Rgb::BLACK } else { Rgb::WHITE });
    let warning = guard_semantic(82.0);
    let on_warning = warning.ideal_on_color(if dark { Rgb::BLACK } else { Rgb::WHITE });
    let error = guard_semantic(25.0);
    let on_error = error.ideal_on_color(if dark { Rgb::BLACK } else { Rgb::WHITE });

    let hairline = ink.composite_over(f64::from(elevation.hairline_alpha), surface_card);
    let hairline_strong =
        ink.composite_over(f64::from(elevation.hairline_strong_alpha), surface_card);

    let ansi = derive_ansi_palette(&AnsiPaletteInputs {
        seed: req.seed,
        dark,
        ink_pole,
        surface_sunken,
        background,
        surface_high,
        ink,
        ink_secondary,
        ink_muted,
        monochrome: prof.monochrome,
    });

    let sanitized_scale = req
        .font_scale
        .filter(|v| v.is_finite())
        .map(|v| v.clamp(MIN_FONT_SCALE, MAX_FONT_SCALE))
        .unwrap_or(1.0);
    let base_size_px =
        ((base_preset.typography.base_size_px * sanitized_scale) * 10.0).round() / 10.0;
    let mono_size_pt =
        ((base_preset.typography.mono_size_pt * sanitized_scale) * 10.0).round() / 10.0;

    ResolvedTheme {
        preset_id: format_dynamic_preset_id(req.variant, req.seed),
        label_en: format!("Dynamic · {}", req.variant.label(UiLocale::EnUs)),
        label_zh: format!("动态配色 · {}", req.variant.label(UiLocale::ZhCn)),
        mode: req.mode,
        eye_care: req.eye_care,
        corner_profile: req.corner_profile,
        geometry: req.corner_profile.geometry(),
        elevation,
        ui_sans_family: base_preset.typography.ui_sans_family.to_string(),
        cjk_fallback_family: base_preset.typography.cjk_fallback_family.to_string(),
        display_family: base_preset.typography.display_family.to_string(),
        mono_family: base_preset.typography.mono_family.to_string(),
        base_size_px,
        mono_size_pt,
        font_scale: sanitized_scale,
        opacity_override: ladder.sanitized_opacity,
        icon_theme_override: None,
        optical_frost_ring: req.optical_frost_ring,
        tabular_numerals: base_preset.typography.tabular_numerals,
        headline_weight: base_preset.typography.headline_weight,
        body_weight: base_preset.typography.body_weight,
        overline_tracking_px: base_preset.typography.overline_tracking_px,
        reduced_motion: req.reduced_motion,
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
