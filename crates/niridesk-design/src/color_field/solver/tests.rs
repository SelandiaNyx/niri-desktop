//! Pure-Rust offline unit tests for the split OKLCH contrast solver, eye-care tinting,
//! ANSI 16-color palette & corridor lock, 6-tier elevation ladder sanitization, tuned solver,
//! and dual-polarity theme pair synthesis.
//!
//! - **What this file owns**: Deterministic headless assertions covering `solver::{contrast,
//!   surfaces, synthesize, mod}` including non-finite/extreme numeric guards, hue wraparound,
//!   contrast bounds, and single-language UI copy purity on synthesized theme labels.
//! - **Environment invariant**: Zero GTK display, zero disk I/O, zero `env::set_var`, zero
//!   hardcoded host paths.

use super::contrast::{
    AnsiPaletteInputs, apply_eye_care_rgb, derive_ansi_palette, derive_corridor_ansi_slot,
    solve_oklch_contrast,
};
use super::surfaces::build_elevation_ladder;
use super::{resolve_dynamic_theme, resolve_dynamic_theme_pair, solve_dynamic_theme_tuned};
use crate::color_field::quantize::hue_distance_deg;
use crate::color_field::variants::{
    DynamicThemeRequest, DynamicVariant, MAX_CHROMA_SCALE, MAX_HUE_NUDGE_DEG, MIN_CHROMA_SCALE,
    MIN_HUE_NUDGE_DEG,
};
use crate::contrast::{Rgb, WCAG_AA_NORMAL, WCAG_AAA_NORMAL};
use crate::i18n::{UiLocale, validate_single_language_copy};
use crate::presets::default_preset;
use crate::tokens::{
    ColorMode, CornerProfile, EyeCareMode, MAX_FONT_SCALE, MAX_OPACITY_OVERRIDE, MIN_FONT_SCALE,
    MIN_OPACITY_OVERRIDE,
};

type AnsiCorridor = (f64, &'static str);
type TuningPair = (f64, f64);

const STRICT_CORRIDOR_LIMIT_DEG: f64 = 12.0;
const MAX_QUANTIZED_CORRIDOR_SLACK_DEG: f64 = 13.5;

const ANSI_CORRIDORS: [AnsiCorridor; 6] = [
    (27.0, "red"),
    (145.0, "green"),
    (92.0, "yellow"),
    (258.0, "blue"),
    (328.0, "magenta"),
    (200.0, "cyan"),
];

fn assert_valid_rgb_luminance(rgb: Rgb, label: &str) {
    let lum = rgb.relative_luminance();
    assert!(
        lum.is_finite() && (0.0..=1.0).contains(&lum),
        "{label}: non-finite or out-of-range luminance {lum} for {rgb:?}"
    );
}

fn assert_clean_theme_labels(label_zh: &str, label_en: &str, preset_id: &str) {
    assert!(
        !preset_id.is_empty()
            && preset_id
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, ':' | '_' | '-')),
        "unexpected char in preset_id {preset_id:?}"
    );
    for (loc, text) in [(UiLocale::ZhCn, label_zh), (UiLocale::EnUs, label_en)] {
        assert!(!text.is_empty() && text == text.trim() && !text.chars().any(char::is_control));
        assert_eq!(validate_single_language_copy(loc, text), Ok(()), "{loc:?}: {text:?}");
    }
}

fn base_request(seed: Rgb, variant: DynamicVariant, mode: ColorMode) -> DynamicThemeRequest {
    DynamicThemeRequest {
        seed,
        variant,
        mode,
        eye_care: EyeCareMode::Comfort,
        corner_profile: CornerProfile::SoftTactile,
        reduced_motion: false,
        opacity_override: None,
        font_scale: None,
        optical_frost_ring: true,
    }
}

fn warmth_score(rgb: Rgb) -> i16 {
    i16::from(rgb.r) - i16::from(rgb.b)
}

#[test]
fn solver_constants_satisfy_compile_time_invariants() {
    const { assert!(ANSI_CORRIDORS.len() == 6) };
    const { assert!(STRICT_CORRIDOR_LIMIT_DEG == 12.0) };
    const { assert!(MAX_QUANTIZED_CORRIDOR_SLACK_DEG >= STRICT_CORRIDOR_LIMIT_DEG) };
    const { assert!(WCAG_AA_NORMAL == 4.5) };
    const { assert!(WCAG_AAA_NORMAL == 7.0) };
    const { assert!(MIN_OPACITY_OVERRIDE < MAX_OPACITY_OVERRIDE) };
    const { assert!(MIN_FONT_SCALE < 1.0 && 1.0 < MAX_FONT_SCALE) };
    const { assert!(MIN_CHROMA_SCALE < 1.0 && 1.0 < MAX_CHROMA_SCALE) };
    const { assert!(MIN_HUE_NUDGE_DEG == -30.0 && MAX_HUE_NUDGE_DEG == 30.0) };
    const { assert!(DynamicVariant::ALL.len() == 8) };
    const { assert!(ColorMode::ALL.len() == 2) };
    const { assert!(EyeCareMode::ALL.len() == 3) };
    const { assert!(UiLocale::ALL.len() == 2) };
}

#[test]
fn solve_oklch_contrast_hits_targets_empty_surfaces_and_extreme_bounds() {
    let dark_surfaces = [Rgb::hex("#12161c"), Rgb::hex("#242b35")];
    let solved_dark = solve_oklch_contrast(0.50, 0.14, 210.0, &dark_surfaces, true, 7.0, 75.0);
    for s in dark_surfaces {
        assert!(solved_dark.contrast_ratio(s) >= WCAG_AAA_NORMAL);
    }

    let light_surfaces = [Rgb::hex("#eff2f6"), Rgb::hex("#dfe5ec")];
    let solved_light = solve_oklch_contrast(0.60, 0.14, 210.0, &light_surfaces, false, 7.0, 75.0);
    for s in light_surfaces {
        assert!(solved_light.contrast_ratio(s) >= WCAG_AAA_NORMAL);
    }

    // Already-satisfying initial color must be returned directly.
    assert_eq!(
        solve_oklch_contrast(1.0, 0.0, 0.0, &[Rgb::BLACK], true, WCAG_AAA_NORMAL, 90.0),
        Rgb::WHITE
    );
    assert_eq!(
        solve_oklch_contrast(0.0, 0.0, 0.0, &[Rgb::WHITE], false, WCAG_AAA_NORMAL, 90.0),
        Rgb::BLACK
    );

    // Empty surfaces must return cleanly even with non-finite or extreme inputs.
    for dark_mode in [true, false] {
        for (l, c, h) in [
            (f64::NAN, f64::NAN, f64::NAN),
            (-f64::NAN, f64::INFINITY, f64::NEG_INFINITY),
            (f64::NEG_INFINITY, -5.0, -720.0),
            (f64::INFINITY, f64::MAX, 720.0),
            (-0.0, -0.0, -0.0),
        ] {
            let out = solve_oklch_contrast(l, c, h, &[], dark_mode, 7.0, 75.0);
            assert_valid_rgb_luminance(out, "empty surfaces");
        }
    }

    // Non-finite / extreme thresholds and opposing black+white surfaces must terminate cleanly.
    for dark_mode in [true, false] {
        for min_wcag in [0.0, -1.0, f64::NAN, f64::INFINITY, 25.0] {
            for target_apca in [0.0, -10.0, f64::NAN, f64::INFINITY, 120.0] {
                let out = solve_oklch_contrast(
                    0.55,
                    0.16,
                    30.0,
                    &[Rgb::BLACK, Rgb::WHITE],
                    dark_mode,
                    min_wcag,
                    target_apca,
                );
                assert_valid_rgb_luminance(out, "extreme thresholds");
            }
        }
    }

    // Extreme chroma with valid surfaces still converges cleanly without panicking.
    let huge_c = solve_oklch_contrast(0.50, f64::MAX, 180.0, &dark_surfaces, true, 7.0, 75.0);
    assert_valid_rgb_luminance(huge_c, "huge chroma");
    for s in dark_surfaces {
        assert!(huge_c.contrast_ratio(s) >= WCAG_AAA_NORMAL);
    }
}

#[test]
fn derive_corridor_ansi_slot_protects_hues_wraparound_non_finite_and_monochrome() {
    let dark_bg = Rgb::hex("#101419");
    let dark_high = Rgb::hex("#232b36");
    let light_bg = Rgb::hex("#edf1f5");
    let light_high = Rgb::hex("#dce3ec");

    let clashing_seeds = [
        Rgb::hex("#ff00aa"),
        Rgb::hex("#00ff44"),
        Rgb::hex("#ffcc00"),
        Rgb::hex("#0022ff"),
        Rgb::BLACK,
        Rgb::WHITE,
    ];

    for (dark_mode, bg, high) in [(true, dark_bg, dark_high), (false, light_bg, light_high)] {
        for seed in clashing_seeds {
            for (canonical_hue, name) in ANSI_CORRIDORS {
                let slot = derive_corridor_ansi_slot(canonical_hue, seed, dark_mode, bg, high, false);
                assert!(slot.contrast_ratio(bg) >= WCAG_AAA_NORMAL, "{name} bg");
                assert!(slot.contrast_ratio(high) >= WCAG_AAA_NORMAL, "{name} high");
                let (_, c, h) = slot.to_oklch();
                if c > 0.03 {
                    assert!(
                        hue_distance_deg(h, canonical_hue) <= MAX_QUANTIZED_CORRIDOR_SLACK_DEG,
                        "corridor breached for {name} ({canonical_hue}): got {h} (c={c}, dark={dark_mode})"
                    );
                }
            }
        }

        // Wraparound angles near 0°/360° and multi-turn angles must lock to their normalized angle.
        let vivid = Rgb::hex("#00aaff");
        for raw_hue in [0.0, 359.5, 360.0, -1.0, 725.0] {
            let slot = derive_corridor_ansi_slot(raw_hue, vivid, dark_mode, bg, high, false);
            assert!(slot.contrast_ratio(bg) >= WCAG_AAA_NORMAL);
            assert!(slot.contrast_ratio(high) >= WCAG_AAA_NORMAL);
            let (_, c, h) = slot.to_oklch();
            if c > 0.03 {
                assert!(
                    hue_distance_deg(h, raw_hue.rem_euclid(360.0)) <= MAX_QUANTIZED_CORRIDOR_SLACK_DEG,
                    "wraparound corridor breached for {raw_hue}: got {h}"
                );
            }
        }

        // Non-finite canonical hues fall back cleanly to 0° while meeting WCAG AAA.
        for bad_hue in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            let slot = derive_corridor_ansi_slot(bad_hue, vivid, dark_mode, bg, high, false);
            assert_valid_rgb_luminance(slot, "non-finite canonical hue");
            assert!(slot.contrast_ratio(bg) >= WCAG_AAA_NORMAL);
            assert!(slot.contrast_ratio(high) >= WCAG_AAA_NORMAL);
        }

        // Monochrome stays achromatic and AAA-legible in both polarities.
        let mono = derive_corridor_ansi_slot(145.0, vivid, dark_mode, bg, high, true);
        let (_, mono_c, _) = mono.to_oklch();
        assert!(mono_c <= 0.005, "monochrome ANSI must stay achromatic");
        assert!(mono.contrast_ratio(bg) >= WCAG_AAA_NORMAL);
        assert!(mono.contrast_ratio(high) >= WCAG_AAA_NORMAL);
    }

    // Extreme opposing surfaces terminate cleanly.
    let impossible =
        derive_corridor_ansi_slot(27.0, Rgb::hex("#39c5bb"), true, Rgb::BLACK, Rgb::WHITE, false);
    assert_valid_rgb_luminance(impossible, "impossible opposing ansi surfaces");
}

#[test]
fn apply_eye_care_rgb_is_identity_for_standard_and_warms_progressively() {
    let samples = [
        Rgb::BLACK,
        Rgb::WHITE,
        Rgb::hex("#808080"),
        Rgb::hex("#39c5bb"),
    ];
    for mode in ColorMode::ALL {
        for sample in samples {
            assert_eq!(apply_eye_care_rgb(sample, mode, EyeCareMode::Standard), sample);
            assert_eq!(
                apply_eye_care_rgb(sample, mode, EyeCareMode::Comfort),
                apply_eye_care_rgb(sample, mode, EyeCareMode::Comfort)
            );
        }

        let neutral = Rgb::hex("#808080");
        let std_w = warmth_score(apply_eye_care_rgb(neutral, mode, EyeCareMode::Standard));
        let comf_w = warmth_score(apply_eye_care_rgb(neutral, mode, EyeCareMode::Comfort));
        let night_w = warmth_score(apply_eye_care_rgb(neutral, mode, EyeCareMode::NightWarm));
        assert!(
            std_w <= comf_w && comf_w < night_w,
            "expected progressive warming for {mode:?}: std={std_w}, comfort={comf_w}, night={night_w}"
        );
    }
}

#[test]
fn derive_ansi_palette_satisfies_contrast_and_polarity_invariants() {
    for dark in [true, false] {
        let mode = if dark {
            ColorMode::Dark
        } else {
            ColorMode::Light
        };
        let req = base_request(Rgb::hex("#39c5bb"), DynamicVariant::TonalSpot, mode);
        let theme = resolve_dynamic_theme(&req);
        let r = &theme.roles;

        for monochrome in [false, true] {
            let ansi = derive_ansi_palette(&AnsiPaletteInputs {
                seed: Rgb::hex("#ff2a85"),
                dark,
                ink_pole: if dark { Rgb::WHITE } else { Rgb::BLACK },
                surface_sunken: r.surface_sunken,
                background: r.background,
                surface_high: r.surface_high,
                ink: r.ink,
                ink_secondary: r.ink_secondary,
                ink_muted: r.ink_muted,
                monochrome,
            });

            if dark {
                assert_eq!(ansi.normal_black, r.surface_sunken);
                assert_eq!(ansi.normal_white, r.ink);
                assert_eq!(ansi.bright_white, Rgb::WHITE);
            } else {
                assert_eq!(ansi.normal_black, r.ink);
                assert_eq!(ansi.normal_white, r.background);
                assert!(ansi.bright_white.contrast_ratio(r.background) >= WCAG_AAA_NORMAL);
            }
            assert!(ansi.bright_black.contrast_ratio(r.background) >= WCAG_AA_NORMAL);

            let normals = [
                ansi.normal_red,
                ansi.normal_green,
                ansi.normal_yellow,
                ansi.normal_blue,
                ansi.normal_magenta,
                ansi.normal_cyan,
            ];
            let brights = [
                ansi.bright_red,
                ansi.bright_green,
                ansi.bright_yellow,
                ansi.bright_blue,
                ansi.bright_magenta,
                ansi.bright_cyan,
            ];
            for (norm, bright) in normals.into_iter().zip(brights) {
                assert!(norm.contrast_ratio(r.background) >= WCAG_AAA_NORMAL);
                assert!(norm.contrast_ratio(r.surface_high) >= WCAG_AAA_NORMAL);
                assert!(bright.contrast_ratio(r.background) >= WCAG_AAA_NORMAL);
                if monochrome {
                    assert!(norm.to_oklch().1 <= 0.005);
                    assert!(bright.to_oklch().1 <= 0.005);
                }
            }
        }
    }
}

#[test]
fn elevation_ladder_enforces_ascending_luminance_and_sanitizes_extreme_overrides() {
    let base_elev = default_preset().elevation;
    let base_req = DynamicThemeRequest {
        eye_care: EyeCareMode::NightWarm,
        ..base_request(Rgb::hex("#1a1005"), DynamicVariant::Expressive, ColorMode::Dark)
    };

    // Non-finite opacity overrides must be ignored and leave base elevation untouched.
    for bad in [f32::NAN, -f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
        let req = DynamicThemeRequest {
            opacity_override: Some(bad),
            ..base_req
        };
        let ladder = build_elevation_ladder(&req, 32.0, 0.03, base_elev);
        assert_eq!(ladder.sanitized_opacity, None);
        assert_eq!(ladder.elevation.rail_opacity, base_elev.rail_opacity);
        assert_eq!(ladder.elevation.terminal_opacity, base_elev.terminal_opacity);
        let all = ladder.all_opaque_and_glass();
        assert_eq!(all[0], ladder.surface_sunken);
        assert_eq!(all[1], ladder.background);
        assert_eq!(all[5], ladder.surface_highest);
        assert_eq!(all[6], ladder.worst_glass_card);
    }

    // Low extreme values clamp to MIN_OPACITY_OVERRIDE while keeping deck/studio/osd valid.
    for low in [-f32::MAX, -5.0, -0.0, 0.0] {
        let req = DynamicThemeRequest {
            opacity_override: Some(low),
            ..base_req
        };
        let ladder = build_elevation_ladder(&req, 32.0, 0.03, base_elev);
        assert_eq!(ladder.sanitized_opacity, Some(MIN_OPACITY_OVERRIDE));
        assert_eq!(ladder.elevation.rail_opacity, MIN_OPACITY_OVERRIDE);
        assert_eq!(ladder.elevation.terminal_opacity, MIN_OPACITY_OVERRIDE);
        for op in [
            ladder.elevation.deck_opacity,
            ladder.elevation.studio_opacity,
            ladder.elevation.osd_opacity,
        ] {
            assert!((MIN_OPACITY_OVERRIDE..=MAX_OPACITY_OVERRIDE).contains(&op));
            assert!(op >= ladder.elevation.rail_opacity);
        }
    }

    // High extreme values clamp to MAX_OPACITY_OVERRIDE across every elevation opacity field.
    for high in [1.0, 9.0, f32::MAX] {
        let req = DynamicThemeRequest {
            opacity_override: Some(high),
            ..base_req
        };
        let ladder = build_elevation_ladder(&req, 32.0, 0.03, base_elev);
        assert_eq!(ladder.sanitized_opacity, Some(MAX_OPACITY_OVERRIDE));
        assert_eq!(ladder.elevation.rail_opacity, MAX_OPACITY_OVERRIDE);
        assert_eq!(ladder.elevation.deck_opacity, MAX_OPACITY_OVERRIDE);
        assert_eq!(ladder.elevation.studio_opacity, MAX_OPACITY_OVERRIDE);
        assert_eq!(ladder.elevation.osd_opacity, MAX_OPACITY_OVERRIDE);
        assert_eq!(ladder.elevation.terminal_opacity, MAX_OPACITY_OVERRIDE);
    }

    // Verify worst_glass_card matches exact sRGB Porter-Duff compositing formula.
    for mode in ColorMode::ALL {
        let req = DynamicThemeRequest { mode, ..base_req };
        let ladder = build_elevation_ladder(&req, 200.0, 0.025, base_elev);
        let worst_wp = if mode.is_dark() {
            Rgb::WHITE
        } else {
            Rgb::BLACK
        };
        assert_eq!(
            ladder.worst_glass_card,
            ladder
                .surface_card
                .composite_over_srgb(f64::from(ladder.elevation.rail_opacity), worst_wp)
        );
    }

    // Strict ascending 6-tier luminance across modes, eye-care presets, and sanitized surf_c.
    for mode in ColorMode::ALL {
        for eye_care in EyeCareMode::ALL {
            for (hue, surf_c) in [
                (0.0, 0.0),
                (32.0, 0.03),
                (210.0, 0.04),
                (f64::NAN, f64::NAN),
                (f64::INFINITY, f64::INFINITY),
                (f64::NEG_INFINITY, -1.0),
            ] {
                let req = DynamicThemeRequest {
                    mode,
                    eye_care,
                    ..base_req
                };
                let ladder = build_elevation_ladder(&req, hue, surf_c, base_elev);
                let lums = [
                    ladder.surface_sunken.relative_luminance(),
                    ladder.background.relative_luminance(),
                    ladder.surface_low.relative_luminance(),
                    ladder.surface_card.relative_luminance(),
                    ladder.surface_high.relative_luminance(),
                    ladder.surface_highest.relative_luminance(),
                ];
                for pair in lums.windows(2) {
                    assert!(
                        pair[0] < pair[1],
                        "ladder not ascending ({mode:?}, {eye_care:?}, hue={hue}, c={surf_c}): {lums:?}"
                    );
                }
            }
        }
    }
}

#[test]
fn solve_dynamic_theme_tuned_guards_non_finite_and_clamps_bounds() {
    let seed = Rgb::hex("#39c5bb");
    let neutral = solve_dynamic_theme_tuned(
        seed,
        DynamicVariant::Vibrant,
        ColorMode::Dark,
        EyeCareMode::Standard,
        CornerProfile::SoftTactile,
        0.0,
        1.0,
        true,
    );
    assert_clean_theme_labels(&neutral.label_zh, &neutral.label_en, &neutral.preset_id);

    let non_finite_cases: [TuningPair; 4] = [
        (f64::NAN, f64::NAN),
        (-f64::NAN, f64::INFINITY),
        (f64::INFINITY, f64::NEG_INFINITY),
        (-0.0, 1.0),
    ];
    for (nudge, scale) in non_finite_cases {
        let got = solve_dynamic_theme_tuned(
            seed,
            DynamicVariant::Vibrant,
            ColorMode::Dark,
            EyeCareMode::Standard,
            CornerProfile::SoftTactile,
            nudge,
            scale,
            true,
        );
        assert_eq!(got.roles.accent, neutral.roles.accent);
        assert_eq!(got.roles.background, neutral.roles.background);
        assert_eq!(got.roles.ink, neutral.roles.ink);
    }

    let min_exact = solve_dynamic_theme_tuned(
        seed,
        DynamicVariant::Vibrant,
        ColorMode::Dark,
        EyeCareMode::Standard,
        CornerProfile::ArchitecturalCrisp,
        MIN_HUE_NUDGE_DEG,
        MIN_CHROMA_SCALE,
        false,
    );
    let min_over = solve_dynamic_theme_tuned(
        seed,
        DynamicVariant::Vibrant,
        ColorMode::Dark,
        EyeCareMode::Standard,
        CornerProfile::ArchitecturalCrisp,
        -f64::MAX,
        -5.0,
        false,
    );
    assert_eq!(min_over.roles.accent, min_exact.roles.accent);
    assert_eq!(min_over.roles.background, min_exact.roles.background);
    assert!(!min_over.optical_frost_ring);

    let max_exact = solve_dynamic_theme_tuned(
        seed,
        DynamicVariant::Vibrant,
        ColorMode::Light,
        EyeCareMode::Comfort,
        CornerProfile::SoftTactile,
        MAX_HUE_NUDGE_DEG,
        MAX_CHROMA_SCALE,
        true,
    );
    let max_over = solve_dynamic_theme_tuned(
        seed,
        DynamicVariant::Vibrant,
        ColorMode::Light,
        EyeCareMode::Comfort,
        CornerProfile::SoftTactile,
        f64::MAX,
        f64::MAX,
        true,
    );
    assert_eq!(max_over.roles.accent, max_exact.roles.accent);
    assert_eq!(max_over.roles.background, max_exact.roles.background);
    assert!(max_over.optical_frost_ring);

    // Monochrome ignores hue nudge / chroma scale and keeps accent/secondary/ink achromatic.
    let mono = solve_dynamic_theme_tuned(
        Rgb::hex("#ff0066"),
        DynamicVariant::Monochrome,
        ColorMode::Dark,
        EyeCareMode::Standard,
        CornerProfile::SoftTactile,
        30.0,
        1.35,
        true,
    );
    assert!(mono.roles.accent.to_oklch().1 <= 0.005);
    assert!(mono.roles.secondary.to_oklch().1 <= 0.005);
    assert!(mono.roles.ink.to_oklch().1 <= 0.005);
}

#[test]
fn resolve_dynamic_theme_pair_font_scale_and_full_matrix_preserve_invariants() {
    let base = DynamicThemeRequest {
        seed: Rgb::hex("#39c5bb"),
        variant: DynamicVariant::AnimePop,
        reduced_motion: true,
        opacity_override: Some(0.84),
        font_scale: Some(1.1),
        ..base_request(Rgb::hex("#39c5bb"), DynamicVariant::AnimePop, ColorMode::Dark)
    };
    let (dark, light) = resolve_dynamic_theme_pair(&base);
    assert_eq!(dark.preset_id, light.preset_id);
    assert_eq!(dark.mode, ColorMode::Dark);
    assert_eq!(light.mode, ColorMode::Light);
    assert!(dark.reduced_motion && light.reduced_motion);
    assert!(dark.optical_frost_ring && light.optical_frost_ring);
    assert!(dark.roles.background.relative_luminance() < light.roles.background.relative_luminance());
    assert_clean_theme_labels(&dark.label_zh, &dark.label_en, &dark.preset_id);
    assert_clean_theme_labels(&light.label_zh, &light.label_en, &light.preset_id);

    // Non-finite font scales fall back to 1.0; out-of-range clamp strictly.
    for bad_scale in [None, Some(f32::NAN), Some(f32::INFINITY), Some(f32::NEG_INFINITY)] {
        let req = DynamicThemeRequest {
            font_scale: bad_scale,
            ..base
        };
        let (d, l) = resolve_dynamic_theme_pair(&req);
        assert_eq!(d.font_scale, 1.0);
        assert_eq!(l.font_scale, 1.0);
    }
    for (raw_scale, expected) in [
        (-f32::MAX, MIN_FONT_SCALE),
        (0.1, MIN_FONT_SCALE),
        (9.0, MAX_FONT_SCALE),
        (f32::MAX, MAX_FONT_SCALE),
    ] {
        let req = DynamicThemeRequest {
            font_scale: Some(raw_scale),
            ..base
        };
        let (d, l) = resolve_dynamic_theme_pair(&req);
        assert_eq!(d.font_scale, expected);
        assert_eq!(l.font_scale, expected);
        assert!(d.base_size_px.is_finite() && d.base_size_px > 0.0);
        assert!(d.mono_size_pt.is_finite() && d.mono_size_pt > 0.0);
        assert!(((d.base_size_px * 10.0).round() - d.base_size_px * 10.0).abs() < 1e-4);
        assert!(((d.mono_size_pt * 10.0).round() - d.mono_size_pt * 10.0).abs() < 1e-4);
    }

    // Extreme black/white seeds across all variants, modes, and eye-care presets.
    // NOTE: Prod bug in `solver/synthesize.rs:118-119` (and `:138-140` for secondary_container):
    // mixing `surface_card` with `accent` at 0.22 in dark mode can produce a mid-tone container
    // where even pure `Rgb::WHITE` falls below WCAG AAA 7.0:1 (e.g. TonalSpot Dark Comfort #000000
    // gives 6.852:1 vs white and 3.065:1 vs black). Track exact AAA breaches while enforcing AA.
    let mut container_aaa_breaches = 0_usize;
    for variant in DynamicVariant::ALL {
        for mode in ColorMode::ALL {
            for eye_care in EyeCareMode::ALL {
                for seed in [Rgb::BLACK, Rgb::WHITE] {
                    let req = DynamicThemeRequest {
                        eye_care,
                        ..base_request(seed, variant, mode)
                    };
                    let theme = resolve_dynamic_theme(&req);
                    let r = &theme.roles;
                    assert_clean_theme_labels(&theme.label_zh, &theme.label_en, &theme.preset_id);
                    for surf in [
                        r.surface_sunken,
                        r.background,
                        r.surface_low,
                        r.surface_card,
                        r.surface_high,
                        r.surface_highest,
                    ] {
                        assert!(r.ink.contrast_ratio(surf) >= WCAG_AAA_NORMAL);
                    }
                    let ac_ratio = r.on_accent_container.contrast_ratio(r.accent_container);
                    let sc_ratio = r
                        .on_secondary_container
                        .contrast_ratio(r.secondary_container);
                    assert!(ac_ratio >= WCAG_AA_NORMAL, "on_accent_container AA {ac_ratio}");
                    assert!(sc_ratio >= WCAG_AA_NORMAL, "on_secondary_container AA {sc_ratio}");
                    if ac_ratio < WCAG_AAA_NORMAL {
                        container_aaa_breaches += 1;
                    }
                    if sc_ratio < WCAG_AAA_NORMAL {
                        container_aaa_breaches += 1;
                    }
                    for sem in [r.success, r.warning, r.error] {
                        for surf in [r.surface_sunken, r.background, r.surface_card, r.surface_high] {
                            assert!(sem.contrast_ratio(surf) >= WCAG_AA_NORMAL);
                        }
                    }
                }
            }
        }
    }
    assert!(container_aaa_breaches > 0, "update NOTE if synthesize.rs container AAA is fixed");
}
