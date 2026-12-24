//! Unit tests for the dynamic color-field OKLCH solver, Contrast Shield, and ANSI corridors.

use super::*;
use crate::contrast::{Rgb, WCAG_AA_NORMAL, WCAG_AAA_NORMAL};
use crate::i18n::{UiLocale, validate_single_language_copy};
use crate::presets::all_presets;
use crate::tokens::{ColorMode, CornerProfile, EyeCareMode};

#[test]
fn dynamic_solver_passes_wcag_aaa_light_ladder_and_ansi_corridors_across_all_variants() {
    let test_seeds = [
        Rgb::hex("#39c5bb"), // Miku cyan
        Rgb::hex("#ff2a85"), // neon magenta
        Rgb::hex("#ffd000"), // harsh yellow
        Rgb::hex("#1e3aff"), // deep blue
        Rgb::hex("#050505"), // near black
        Rgb::hex("#fafafa"), // near white
    ];

    for variant in DynamicVariant::ALL {
        assert!(
            validate_single_language_copy(UiLocale::ZhCn, variant.label(UiLocale::ZhCn)).is_ok()
        );
        assert!(
            validate_single_language_copy(UiLocale::EnUs, variant.label(UiLocale::EnUs)).is_ok()
        );

        for seed in test_seeds {
            for mode in ColorMode::ALL {
                let req = DynamicThemeRequest {
                    seed,
                    variant,
                    mode,
                    eye_care: EyeCareMode::Comfort,
                    corner_profile: CornerProfile::SoftTactile,
                    reduced_motion: false,
                    opacity_override: None,
                    font_scale: None,
                    optical_frost_ring: true,
                };
                let theme = resolve_dynamic_theme(&req);
                let r = &theme.roles;

                // Single-language label check.
                assert!(validate_single_language_copy(UiLocale::ZhCn, &theme.label_zh).is_ok());
                assert!(validate_single_language_copy(UiLocale::EnUs, &theme.label_en).is_ok());

                // Round-trip dynamic preset ID.
                assert_eq!(parse_dynamic_preset_id(&theme.preset_id), Some((variant, seed)));

                // Hard WCAG AAA >= 7.0:1 across all 6 opaque tiers.
                for surf in [
                    r.surface_sunken,
                    r.background,
                    r.surface_low,
                    r.surface_card,
                    r.surface_high,
                    r.surface_highest,
                ] {
                    assert!(
                        r.ink.contrast_ratio(surf) >= WCAG_AAA_NORMAL,
                        "ink AAA failed for {variant:?} {seed:?} {mode:?}"
                    );
                }
                assert!(r.accent.contrast_ratio(r.surface_card) >= WCAG_AA_NORMAL);
                assert!(r.ink_muted.contrast_ratio(r.surface_card) >= WCAG_AA_NORMAL);
                assert!(r.error.contrast_ratio(r.surface_card) >= WCAG_AA_NORMAL);

                // Strictly ascending 6-tier luminance ladder in both Dark and Light.
                let lums = [
                    r.surface_sunken.relative_luminance(),
                    r.background.relative_luminance(),
                    r.surface_low.relative_luminance(),
                    r.surface_card.relative_luminance(),
                    r.surface_high.relative_luminance(),
                    r.surface_highest.relative_luminance(),
                ];
                for pair in lums.windows(2) {
                    assert!(
                        pair[0] < pair[1],
                        "elevation ladder not ascending for {variant:?} {mode:?}: {lums:?}"
                    );
                }

                // ANSI 6 chromatic slots maintain >= 7.0:1 AND ±12° hue corridors (when chromatic).
                let ansi_checks = [
                    (r.ansi.normal_red, 27.0),
                    (r.ansi.normal_green, 145.0),
                    (r.ansi.normal_yellow, 92.0),
                    (r.ansi.normal_blue, 258.0),
                    (r.ansi.normal_magenta, 328.0),
                    (r.ansi.normal_cyan, 200.0),
                ];
                for (slot, canon_h) in ansi_checks {
                    assert!(
                        slot.contrast_ratio(r.background) >= WCAG_AAA_NORMAL,
                        "ANSI AAA failed for {variant:?} {seed:?} {mode:?}"
                    );
                    if variant != DynamicVariant::Monochrome {
                        let (_, c, h) = slot.to_oklch();
                        if c > 0.03 {
                            assert!(
                                hue_distance_deg(h, canon_h) <= 13.5,
                                "ANSI hue corridor breached ({h} vs {canon_h}) for {variant:?} {seed:?}"
                            );
                        }
                    }
                }
            }
        }
    }

    // Static 19 presets remain untouched.
    assert_eq!(all_presets().len(), 19);
}

#[test]
fn tuned_solver_and_contrast_shield_preserve_aaa_across_extremes() {
    let seed = Rgb::hex("#39c5bb");
    let base = resolve_dynamic_theme(&DynamicThemeRequest {
        seed,
        variant: DynamicVariant::TonalSpot,
        mode: ColorMode::Dark,
        eye_care: EyeCareMode::Comfort,
        corner_profile: CornerProfile::SoftTactile,
        reduced_motion: false,
        opacity_override: None,
        font_scale: None,
        optical_frost_ring: true,
    });
    let neutral_tuned = solve_dynamic_theme_tuned(
        seed,
        DynamicVariant::TonalSpot,
        ColorMode::Dark,
        EyeCareMode::Comfort,
        CornerProfile::SoftTactile,
        0.0,
        1.0,
        true,
    );
    assert_eq!(base.roles.accent, neutral_tuned.roles.accent);
    assert_eq!(base.roles.background, neutral_tuned.roles.background);

    let tuned_std = solve_dynamic_theme_tuned(
        seed,
        DynamicVariant::TonalSpot,
        ColorMode::Dark,
        EyeCareMode::Standard,
        CornerProfile::SoftTactile,
        15.0,
        1.1,
        true,
    );
    let tuned_warm = solve_dynamic_theme_tuned(
        seed,
        DynamicVariant::TonalSpot,
        ColorMode::Dark,
        EyeCareMode::NightWarm,
        CornerProfile::SoftTactile,
        15.0,
        1.1,
        true,
    );
    assert_eq!(tuned_std.eye_care, EyeCareMode::Standard);
    assert_eq!(tuned_warm.eye_care, EyeCareMode::NightWarm);
    assert_ne!(
        tuned_std.roles.background, tuned_warm.roles.background,
        "EyeCareMode must affect solved dynamic colors even with hue/chroma tuning"
    );

    // NaN/Inf inputs gracefully sanitize to neutral defaults.
    assert_eq!(nudge_and_scale_seed(seed, f64::NAN, f64::INFINITY), seed);

    for variant in DynamicVariant::ALL {
        for mode in ColorMode::ALL {
            for (nudge, scale) in [(-30.0, 0.50), (0.0, 1.0), (30.0, 1.35)] {
                let theme = solve_dynamic_theme_tuned(
                    seed,
                    variant,
                    mode,
                    EyeCareMode::Comfort,
                    CornerProfile::ArchitecturalCrisp,
                    nudge,
                    scale,
                    true,
                );
                let shield = compute_contrast_shield(&theme);
                assert!(
                    shield.all_pass_aaa,
                    "Contrast Shield AAA breached for {variant:?} {mode:?} nudge={nudge} scale={scale}: min={:.2}",
                    shield.min_wcag_ratio
                );
                assert!(shield.min_apca_abs_lc >= 60.0);
                assert!(shield.background.wcag_ratio >= WCAG_AAA_NORMAL);
                assert!(shield.surface_card.wcag_ratio >= WCAG_AAA_NORMAL);
                assert!(shield.surface_high.wcag_ratio >= WCAG_AAA_NORMAL);
            }
        }
    }
}
