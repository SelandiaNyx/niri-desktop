//! Focused unit tests for the split OKLCH contrast solver, ANSI corridor lock,
//! elevation ladder sanitization, and dual-polarity theme pair synthesis.

use super::contrast::{derive_corridor_ansi_slot, solve_oklch_contrast};
use super::resolve_dynamic_theme_pair;
use super::surfaces::build_elevation_ladder;
use crate::color_field::quantize::hue_distance_deg;
use crate::color_field::variants::{DynamicThemeRequest, DynamicVariant};
use crate::contrast::{Rgb, WCAG_AAA_NORMAL};
use crate::presets::default_preset;
use crate::tokens::{
    ColorMode, CornerProfile, EyeCareMode, MAX_FONT_SCALE, MAX_OPACITY_OVERRIDE, MIN_FONT_SCALE,
    MIN_OPACITY_OVERRIDE,
};

#[test]
fn solve_oklch_contrast_hits_targets_and_falls_back_cleanly() {
    let dark_surfaces = [Rgb::hex("#12161c"), Rgb::hex("#242b35")];
    let solved_dark = solve_oklch_contrast(0.50, 0.14, 210.0, &dark_surfaces, true, 7.0, 75.0);
    for s in dark_surfaces {
        assert!(solved_dark.contrast_ratio(s) >= 7.0);
    }

    let light_surfaces = [Rgb::hex("#eff2f6"), Rgb::hex("#dfe5ec")];
    let solved_light = solve_oklch_contrast(0.60, 0.14, 210.0, &light_surfaces, false, 7.0, 75.0);
    for s in light_surfaces {
        assert!(solved_light.contrast_ratio(s) >= 7.0);
    }

    // Extreme opposing surfaces cannot both satisfy >= 7:1; solver must still return cleanly.
    let extreme = solve_oklch_contrast(
        0.55,
        0.16,
        30.0,
        &[Rgb::BLACK, Rgb::WHITE],
        true,
        WCAG_AAA_NORMAL,
        90.0,
    );
    assert!(extreme.relative_luminance() >= 0.0);
}

#[test]
fn derive_corridor_ansi_slot_protects_hues_and_monochrome() {
    let bg = Rgb::hex("#101419");
    let high = Rgb::hex("#232b36");
    let vivid_seed = Rgb::hex("#ff00aa");

    for canonical_hue in [27.0, 145.0, 92.0, 258.0, 328.0, 200.0] {
        let slot = derive_corridor_ansi_slot(canonical_hue, vivid_seed, true, bg, high, false);
        assert!(slot.contrast_ratio(bg) >= WCAG_AAA_NORMAL);
        assert!(slot.contrast_ratio(high) >= WCAG_AAA_NORMAL);
        let (_, c, h) = slot.to_oklch();
        if c > 0.03 {
            // Allow minor 8-bit sRGB quantization slack around the strict ±12° lock.
            assert!(
                hue_distance_deg(h, canonical_hue) <= 13.5,
                "corridor breached for hue {canonical_hue}: got {h} (c={c})"
            );
        }
    }

    let mono = derive_corridor_ansi_slot(145.0, vivid_seed, true, bg, high, true);
    let (_, mono_c, _) = mono.to_oklch();
    assert!(mono_c <= 0.005, "monochrome ANSI must stay achromatic");
    assert!(mono.contrast_ratio(bg) >= WCAG_AAA_NORMAL);
    assert!(mono.contrast_ratio(high) >= WCAG_AAA_NORMAL);
}

#[test]
fn elevation_ladder_enforces_ascending_luminance_and_sanitizes_overrides() {
    let base_elev = default_preset().elevation;
    let req_nan = DynamicThemeRequest {
        seed: Rgb::hex("#1a1005"),
        variant: DynamicVariant::Expressive,
        mode: ColorMode::Dark,
        eye_care: EyeCareMode::NightWarm,
        corner_profile: CornerProfile::SoftTactile,
        reduced_motion: false,
        opacity_override: Some(f32::NAN),
        font_scale: Some(f32::INFINITY),
        optical_frost_ring: true,
    };
    let ladder_nan = build_elevation_ladder(&req_nan, 32.0, 0.03, base_elev);
    assert_eq!(ladder_nan.sanitized_opacity, None);
    let lums = [
        ladder_nan.surface_sunken.relative_luminance(),
        ladder_nan.background.relative_luminance(),
        ladder_nan.surface_low.relative_luminance(),
        ladder_nan.surface_card.relative_luminance(),
        ladder_nan.surface_high.relative_luminance(),
        ladder_nan.surface_highest.relative_luminance(),
    ];
    for pair in lums.windows(2) {
        assert!(pair[0] < pair[1], "luminance ladder not ascending: {lums:?}");
    }

    let req_low = DynamicThemeRequest {
        opacity_override: Some(-5.0),
        font_scale: Some(0.1),
        ..req_nan
    };
    let ladder_low = build_elevation_ladder(&req_low, 32.0, 0.03, base_elev);
    assert_eq!(ladder_low.sanitized_opacity, Some(MIN_OPACITY_OVERRIDE));
    assert_eq!(ladder_low.elevation.rail_opacity, MIN_OPACITY_OVERRIDE);
    assert_eq!(ladder_low.elevation.terminal_opacity, MIN_OPACITY_OVERRIDE);

    let req_high = DynamicThemeRequest {
        opacity_override: Some(9.0),
        font_scale: Some(9.0),
        ..req_nan
    };
    let ladder_high = build_elevation_ladder(&req_high, 32.0, 0.03, base_elev);
    assert_eq!(ladder_high.sanitized_opacity, Some(MAX_OPACITY_OVERRIDE));
    assert_eq!(ladder_high.elevation.studio_opacity, MAX_OPACITY_OVERRIDE);

    let (dark, light) = resolve_dynamic_theme_pair(&req_low);
    assert_eq!(dark.font_scale, MIN_FONT_SCALE);
    assert_eq!(light.font_scale, MIN_FONT_SCALE);
    let (dark_hi, _) = resolve_dynamic_theme_pair(&req_high);
    assert_eq!(dark_hi.font_scale, MAX_FONT_SCALE);
}

#[test]
fn resolve_dynamic_theme_pair_shares_identity_and_guarantees_dual_aaa() {
    let req = DynamicThemeRequest {
        seed: Rgb::hex("#39c5bb"),
        variant: DynamicVariant::AnimePop,
        mode: ColorMode::Dark,
        eye_care: EyeCareMode::Comfort,
        corner_profile: CornerProfile::SoftTactile,
        reduced_motion: true,
        opacity_override: Some(0.84),
        font_scale: Some(1.1),
        optical_frost_ring: true,
    };
    let (dark, light) = resolve_dynamic_theme_pair(&req);
    assert_eq!(dark.preset_id, light.preset_id);
    assert_eq!(dark.mode, ColorMode::Dark);
    assert_eq!(light.mode, ColorMode::Light);
    assert!(dark.reduced_motion && light.reduced_motion);
    assert!(dark.roles.background.relative_luminance() < light.roles.background.relative_luminance());
    assert!(dark.roles.ink.contrast_ratio(dark.roles.background) >= WCAG_AAA_NORMAL);
    assert!(light.roles.ink.contrast_ratio(light.roles.background) >= WCAG_AAA_NORMAL);
}
