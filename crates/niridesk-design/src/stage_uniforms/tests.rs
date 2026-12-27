//! Unit tests for `stage_uniforms` `std140` layout, `adaptive_fade`, finite-safe OKLCH
//! interpolation, and residence/renderer policy copy purity.
//!
//! - **What this file owns**: Offline pure-logic tests without touching EGL/GLES.

use super::*;
use crate::i18n::{UiLocale, validate_single_language_copy};
use crate::presets::{all_presets, default_preset, find_preset};
use crate::tokens::{ColorMode, EyeCareMode};

fn assert_block_finite(block: &ThemeUniformBlock) {
    for field in [
        block.bg_rgba,
        block.surface_card_rgba,
        block.surface_high_rgba,
        block.accent_rgba,
        block.accent_secondary_rgba,
        block.ink_rgba,
        block.ink_muted_rgba,
        block.border_rgba,
        block.warning_rgba,
        block.error_rgba,
        block.success_rgba,
        block.rim_highlight_rgba,
        block.edge_luma_p95,
        block.optical_params,
        block.geometry_params,
        block.motion_flags,
    ] {
        for lane in field {
            assert!(lane.is_finite(), "non-finite uniform lane in {block:?}");
        }
    }
}

#[test]
fn uniform_block_size_alignment_and_std140_byte_layout() {
    assert_eq!(std::mem::size_of::<ThemeUniformBlock>(), 256);
    assert_eq!(std::mem::align_of::<ThemeUniformBlock>(), 16);

    let theme = default_preset()
        .resolve(ColorMode::Dark, EyeCareMode::Comfort, false)
        .with_optical_frost_ring(true);
    let luma = [0.12_f32, 0.34, 0.56, 0.78];
    let block = ThemeUniformBlock::from_resolved_theme(&theme, luma, 1.0);
    assert_block_finite(&block);
    assert!(block.is_dark_mode());
    assert!(!block.is_reduced_motion());
    assert!(block.has_optical_frost_ring());
    assert!((block.geometry_params[0] - 4.0).abs() < 1e-6);

    let bytes = block.to_std140_bytes();
    assert_eq!(bytes.len(), 256);

    let read_f32 = |offset: usize| -> f32 {
        f32::from_ne_bytes(bytes[offset..offset + 4].try_into().unwrap())
    };
    assert_eq!(read_f32(0), block.bg_rgba[0]);
    assert_eq!(read_f32(12), block.bg_rgba[3]);
    assert_eq!(read_f32(192), 0.12);
    assert_eq!(read_f32(196), 0.34);
    assert_eq!(read_f32(200), 0.56);
    assert_eq!(read_f32(204), 0.78);
    assert_eq!(read_f32(208), block.optical_params[0]);
    assert_eq!(read_f32(220), block.optical_params[3]);
    assert_eq!(read_f32(224), 4.0);
    assert_eq!(read_f32(248), 1.0);
}

#[test]
fn adaptive_fade_zero_strictly_zeros_refraction_and_fresnel_across_all_36_states() {
    let mut count = 0usize;
    for preset in all_presets() {
        for mode in ColorMode::ALL {
            count += 1;
            let theme = preset.resolve(mode, EyeCareMode::Comfort, false);

            let open = ThemeUniformBlock::from_resolved_theme(&theme, [0.2; 4], 1.0);
            assert!(
                open.effective_refraction_px() > 0.0,
                "{} {:?}: expected positive refraction when fade=1.0",
                preset.id,
                mode
            );
            assert!(
                open.fresnel_strength() > 0.0,
                "{} {:?}: expected positive fresnel when fade=1.0",
                preset.id,
                mode
            );
            assert_eq!(open.adaptive_fade(), 1.0);

            let half = ThemeUniformBlock::from_resolved_theme(&theme, [0.2; 4], 0.5);
            assert!(
                (half.effective_refraction_px() - open.effective_refraction_px() * 0.5).abs()
                    < 1e-5
            );
            assert!((half.fresnel_strength() - open.fresnel_strength() * 0.5).abs() < 1e-5);

            // Strictly zero at fade=0.0, negative, and NaN (fail-closed!).
            for closed_fade in [0.0_f32, -0.5, f32::NAN] {
                let closed = ThemeUniformBlock::from_resolved_theme(&theme, [0.2; 4], closed_fade);
                assert_eq!(
                    closed.effective_refraction_px(),
                    0.0,
                    "{} {:?} fade={closed_fade}: refraction must be strictly 0.0",
                    preset.id,
                    mode
                );
                assert_eq!(
                    closed.fresnel_strength(),
                    0.0,
                    "{} {:?} fade={closed_fade}: fresnel must be strictly 0.0",
                    preset.id,
                    mode
                );
                assert_eq!(closed.adaptive_fade(), 0.0);
                assert!(
                    closed.geometry_params[1] >= 1.0,
                    "{} {:?}: 1px rim hairline must remain intact",
                    preset.id,
                    mode
                );
            }
        }
    }
    assert_eq!(count, 38);
}

#[test]
fn lerp_oklch_interpolates_smoothly_and_snaps_on_reduced_motion() {
    let dark = find_preset("miku_blueprint")
        .unwrap()
        .resolve(ColorMode::Dark, EyeCareMode::Standard, false);
    let light = find_preset("sakura")
        .unwrap()
        .resolve(ColorMode::Light, EyeCareMode::NightWarm, false);

    let a = ThemeUniformBlock::from_resolved_theme(&dark, [0.1; 4], 1.0);
    let b = ThemeUniformBlock::from_resolved_theme(&light, [0.9; 4], 0.0);

    assert_eq!(ThemeUniformBlock::lerp_oklch(&a, &b, 0.0), a);
    assert_eq!(ThemeUniformBlock::lerp_oklch(&a, &b, -1.0), a);
    assert_eq!(ThemeUniformBlock::lerp_oklch(&a, &b, f32::NAN), a);
    assert_eq!(ThemeUniformBlock::lerp_oklch(&a, &b, 1.0), b);
    assert_eq!(ThemeUniformBlock::lerp_oklch(&a, &b, 2.0), b);

    let mid = ThemeUniformBlock::lerp_oklch(&a, &b, 0.5);
    assert_block_finite(&mid);
    assert!((mid.adaptive_fade() - 0.5).abs() < 1e-5);
    assert!((mid.edge_luma_p95[0] - 0.5).abs() < 1e-5);
    // Background luminance midpoint must sit strictly between dark and light endpoints.
    assert!(mid.bg_rgba[0] > a.bg_rgba[0] && mid.bg_rgba[0] < b.bg_rgba[0]);
    assert!(mid.effective_refraction_px() > 0.0);
    assert!(mid.effective_refraction_px() < a.effective_refraction_px());

    // Reduced motion target snaps immediately even at t=0.25.
    let light_reduced = find_preset("sakura")
        .unwrap()
        .resolve(ColorMode::Light, EyeCareMode::Standard, true);
    let b_reduced = ThemeUniformBlock::from_resolved_theme(&light_reduced, [0.5; 4], 0.4);
    assert!(b_reduced.is_reduced_motion());
    assert_eq!(b_reduced.motion_flags[3], 0.0);
    assert_eq!(ThemeUniformBlock::lerp_oklch(&a, &b_reduced, 0.25), b_reduced);
}

#[test]
fn non_finite_uniform_lanes_are_sanitized_in_lerp_and_std140_bytes() {
    let theme = default_preset().resolve(ColorMode::Dark, EyeCareMode::Standard, false);
    let good = ThemeUniformBlock::from_resolved_theme(&theme, [0.2; 4], 1.0);
    let mut bad = good;
    bad.bg_rgba = [f32::NAN, f32::INFINITY, f32::NEG_INFINITY, f32::NAN];
    bad.accent_rgba = [f32::INFINITY, f32::NAN, 0.5, f32::NEG_INFINITY];
    bad.optical_params = [f32::NAN, f32::INFINITY, f32::NEG_INFINITY, f32::NAN];
    bad.edge_luma_p95 = [f32::NAN, f32::INFINITY, 0.3, f32::NEG_INFINITY];

    let mid = ThemeUniformBlock::lerp_oklch(&bad, &good, 0.5);
    assert_block_finite(&mid);
    for ch in mid.bg_rgba {
        assert!((0.0..=1.0).contains(&ch));
    }
    for ch in mid.accent_rgba {
        assert!((0.0..=1.0).contains(&ch));
    }

    let bytes = bad.to_std140_bytes();
    for offset in (0..256).step_by(4) {
        let val = f32::from_ne_bytes(bytes[offset..offset + 4].try_into().unwrap());
        assert!(val.is_finite(), "non-finite float at byte offset {offset}");
    }
}

#[test]
fn residence_and_renderer_policies_defaults_slugs_and_single_language_copy() {
    assert_eq!(
        StageUiResidencePolicy::default(),
        StageUiResidencePolicy::BalancedResident
    );
    assert_eq!(
        UiGtkRendererPreference::default(),
        UiGtkRendererPreference::VulkanFirst
    );

    for policy in StageUiResidencePolicy::ALL {
        assert_eq!(StageUiResidencePolicy::from_slug(policy.as_str()), Some(policy));
        for locale in UiLocale::ALL {
            assert_eq!(
                validate_single_language_copy(locale, policy.label(locale)),
                Ok(()),
                "policy {:?} label failed {:?}",
                policy,
                locale
            );
            assert_eq!(
                validate_single_language_copy(locale, policy.description(locale)),
                Ok(()),
                "policy {:?} description failed {:?}",
                policy,
                locale
            );
        }
    }

    for pref in UiGtkRendererPreference::ALL {
        assert_eq!(UiGtkRendererPreference::from_slug(pref.as_str()), Some(pref));
        for locale in UiLocale::ALL {
            assert_eq!(
                validate_single_language_copy(locale, pref.label(locale)),
                Ok(()),
                "renderer {:?} label failed {:?}",
                pref,
                locale
            );
            assert_eq!(
                validate_single_language_copy(locale, pref.description(locale)),
                Ok(()),
                "renderer {:?} description failed {:?}",
                pref,
                locale
            );
        }
    }
}

#[test]
fn std140_layout_verifies_every_vec4_offset_and_flag_thresholds() {
    let theme = default_preset()
        .resolve(ColorMode::Dark, EyeCareMode::Comfort, false)
        .with_optical_frost_ring(true);
    let mut block = ThemeUniformBlock::from_resolved_theme(&theme, [0.1, 0.2, 0.3, 0.4], 0.75);
    let bytes = block.to_std140_bytes();
    let expected_vecs = [
        block.bg_rgba,
        block.surface_card_rgba,
        block.surface_high_rgba,
        block.accent_rgba,
        block.accent_secondary_rgba,
        block.ink_rgba,
        block.ink_muted_rgba,
        block.border_rgba,
        block.warning_rgba,
        block.error_rgba,
        block.success_rgba,
        block.rim_highlight_rgba,
        block.edge_luma_p95,
        block.optical_params,
        block.geometry_params,
        block.motion_flags,
    ];
    for (vec_idx, vec) in expected_vecs.iter().enumerate() {
        for (lane_idx, &expected) in vec.iter().enumerate() {
            let offset = vec_idx * 16 + lane_idx * 4;
            let got = f32::from_ne_bytes(bytes[offset..offset + 4].try_into().unwrap());
            assert_eq!(got.to_bits(), expected.to_bits(), "mismatch at {offset}");
        }
    }

    // Boolean flag getters threshold strictly at 0.5; NaN/below-threshold stay false.
    block.motion_flags = [0.4999, 0.5, f32::NAN, 1.0];
    assert!(!block.is_reduced_motion());
    assert!(block.is_dark_mode());
    assert!(!block.has_optical_frost_ring());
    block.motion_flags = [0.5, 0.4999, 0.5, 0.0];
    assert!(block.is_reduced_motion());
    assert!(!block.is_dark_mode());
    assert!(block.has_optical_frost_ring());
}

#[test]
fn optical_params_cover_all_corner_profiles_eye_care_modes_and_rim_branches() {
    use crate::tokens::CornerProfile;

    let base_preset = default_preset();
    let profiles = [
        (CornerProfile::SoftTactile, 14.0_f32, 1.45_f32),
        (CornerProfile::ArchitecturalCrisp, 10.0_f32, 1.45_f32),
        (CornerProfile::TechnicalChamfer, 7.0_f32, 1.38_f32),
    ];
    let eye_modes = [
        (EyeCareMode::Standard, 1.0_f32, 1.0_f32),
        (EyeCareMode::Comfort, 0.95_f32, 1.0_f32),
        (EyeCareMode::NightWarm, 0.85_f32, 0.80_f32),
    ];

    for (profile, base_refract, expected_ior) in profiles {
        for (eye_care, refract_scale, fresnel_scale) in eye_modes {
            for mode in ColorMode::ALL {
                let mut theme = base_preset.resolve(mode, eye_care, false);
                theme.corner_profile = profile;
                theme.geometry.border_width_px = 0; // must clamp up to >= 1.0px

                let b = ThemeUniformBlock::from_resolved_theme(
                    &theme,
                    [-0.5, 1.5, f32::NAN, f32::INFINITY],
                    2.5,
                );
                assert_block_finite(&b);
                assert_eq!(b.edge_luma_p95, [0.0, 1.0, 0.0, 0.0]);
                assert_eq!(b.adaptive_fade(), 1.0);
                assert_eq!(b.geometry_params[1], 1.0);
                assert!((b.optical_params[1] - expected_ior).abs() < 1e-6);
                assert!((b.effective_refraction_px() - base_refract * refract_scale).abs() < 1e-5);
                let base_fresnel = if mode.is_dark() { 0.62 } else { 0.42 };
                assert!((b.fresnel_strength() - base_fresnel * fresnel_scale).abs() < 1e-5);
            }
        }
    }

    // All 4 rim_highlight_rgba branches: (dark/light) x (optical_frost_ring true/false).
    for (mode, frost, expected_alpha) in [
        (ColorMode::Dark, true, 0.58_f32),
        (ColorMode::Light, true, 0.48_f32),
        (ColorMode::Dark, false, 0.50_f32),
        (ColorMode::Light, false, 0.42_f32),
    ] {
        let theme = base_preset
            .resolve(mode, EyeCareMode::Standard, false)
            .with_optical_frost_ring(frost);
        let b = ThemeUniformBlock::from_resolved_theme(&theme, [0.0; 4], 1.0);
        assert!((b.rim_highlight_rgba[3] - expected_alpha).abs() < 1e-6);
        assert_eq!(b.has_optical_frost_ring(), frost);
    }

    // Fail-closed fade=+Inf clamps to 0.0 in from_resolved_theme.
    let theme = base_preset.resolve(ColorMode::Dark, EyeCareMode::Standard, false);
    let inf_fade = ThemeUniformBlock::from_resolved_theme(&theme, [0.5; 4], f32::INFINITY);
    assert_eq!(inf_fade.adaptive_fade(), 0.0);
    assert_eq!(inf_fade.effective_refraction_px(), 0.0);
    assert_eq!(inf_fade.fresnel_strength(), 0.0);
}

#[test]
fn lerp_oklch_handles_inf_bounds_flag_threshold_and_overflow_scalars() {
    let dark = default_preset().resolve(ColorMode::Dark, EyeCareMode::Standard, false);
    let light = default_preset().resolve(ColorMode::Light, EyeCareMode::NightWarm, false);
    let a = ThemeUniformBlock::from_resolved_theme(&dark, [0.0; 4], 1.0);
    let mut b = ThemeUniformBlock::from_resolved_theme(&light, [1.0; 4], 0.2);
    b.motion_flags[2] = 1.0;

    // Fail-closed consistency: `lerp_oklch` delegates to `clamp_unit`, so `+Inf`, `-Inf`, and
    // `NaN` all clamp to `0.0` (returning `from`), matching `from_resolved_theme` and `lerp_f32`.
    for non_finite in [f32::INFINITY, f32::NEG_INFINITY, f32::NAN] {
        assert_eq!(oklch::clamp_unit(non_finite), 0.0);
        assert_eq!(ThemeUniformBlock::lerp_oklch(&a, &b, non_finite), a);
    }
    assert_eq!(ThemeUniformBlock::lerp_oklch(&a, &b, -0.0), a);

    // Discrete flags switch strictly at w >= 0.5 while fft_energy_scale lerps smoothly.
    let below = ThemeUniformBlock::lerp_oklch(&a, &b, 0.499);
    assert!(below.is_dark_mode());
    assert!(!below.has_optical_frost_ring());
    let at_half = ThemeUniformBlock::lerp_oklch(&a, &b, 0.5);
    assert!(!at_half.is_dark_mode());
    assert!(at_half.has_optical_frost_ring());

    // Extreme finite scalar difference (f32::MAX - f32::MIN overflows to +Inf) sanitizes to 0.0.
    assert_eq!(oklch::lerp_f32(f32::MIN, f32::MAX, 0.5), 0.0);
    assert_eq!(oklch::lerp_f32(10.0, 20.0, f32::INFINITY), 10.0);
    assert_eq!(oklch::lerp_f32(f32::NAN, 1.0, 0.5), 0.5);
    assert_eq!(oklch::sanitize_f32(-0.0), -0.0);
    assert_eq!(oklch::sanitize_f32(f32::MIN_POSITIVE), f32::MIN_POSITIVE);
}

#[test]
fn oklch_interpolation_preserves_shortest_arc_gamut_and_achromatic_hue() {
    // Pure black to white stays neutral and finite.
    let mid_gray = oklch::lerp_rgba_oklch([0.0, 0.0, 0.0, 0.2], [1.0, 1.0, 1.0, 0.8], 0.5);
    for ch in mid_gray {
        assert!(ch.is_finite() && (0.0..=1.0).contains(&ch));
    }
    assert!((mid_gray[0] - mid_gray[1]).abs() < 1e-4);
    assert!((mid_gray[1] - mid_gray[2]).abs() < 1e-4);
    assert!((mid_gray[3] - 0.5).abs() < 1e-6);

    // Chromatic wrap-around (magenta/red ~350 deg -> orange ~25 deg) stays warm (r > g && r > b),
    // never sweeping through cyan (~185 deg).
    let magenta_red = [1.0_f32, 0.05, 0.25, 1.0];
    let warm_orange = [1.0_f32, 0.45, 0.05, 1.0];
    let wrap_mid = oklch::lerp_rgba_oklch(magenta_red, warm_orange, 0.5);
    assert!(wrap_mid[0] > wrap_mid[1] && wrap_mid[0] > wrap_mid[2], "{wrap_mid:?}");

    // Achromatic gray -> pure green stays green-dominant (inherits chromatic endpoint hue).
    let gray_to_green = oklch::lerp_rgba_oklch([0.5, 0.5, 0.5, 1.0], [0.0, 1.0, 0.0, 1.0], 0.5);
    assert!(
        gray_to_green[1] > gray_to_green[0] && gray_to_green[1] > gray_to_green[2],
        "{gray_to_green:?}"
    );
    let red_to_gray = oklch::lerp_rgba_oklch([1.0, 0.0, 0.0, 1.0], [0.5, 0.5, 0.5, 1.0], 0.5);
    assert!(
        red_to_gray[0] > red_to_gray[1] && red_to_gray[0] > red_to_gray[2],
        "{red_to_gray:?}"
    );

    // Non-finite channels and out-of-range weights never produce NaN/Inf or out-of-gamut RGB.
    for w in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY, -5.0, 5.0] {
        let out = oklch::lerp_rgba_oklch(
            [f32::NAN, f32::INFINITY, -2.0, f32::NEG_INFINITY],
            [2.0, f32::NEG_INFINITY, f32::NAN, 3.0],
            w,
        );
        for ch in out {
            assert!(ch.is_finite() && (0.0..=1.0).contains(&ch), "w={w} out={out:?}");
        }
    }
}

#[test]
fn policies_slug_aliases_serde_and_unicode_bidi_control_rejection() {
    let bidi_chars: [char; 17] = [
        '\u{061C}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}', '\u{202C}', '\u{202D}',
        '\u{202E}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}', '\u{0590}', '\u{05D0}',
        '\u{0600}', '\u{200B}', '\u{FEFF}',
    ];
    let unicode_ws: [char; 18] = [
        '\u{0009}', '\u{000A}', '\u{000B}', '\u{000C}', '\u{000D}', '\u{0020}', '\u{0085}',
        '\u{00A0}', '\u{1680}', '\u{2000}', '\u{2001}', '\u{2002}', '\u{2003}', '\u{2004}',
        '\u{2005}', '\u{2028}', '\u{2029}', '\u{3000}',
    ];

    // Valid aliases + case-insensitivity + Unicode whitespace trimming.
    for (slug, expected) in [
        ("balanced_resident", StageUiResidencePolicy::BalancedResident),
        ("BALANCED-RESIDENT", StageUiResidencePolicy::BalancedResident),
        ("\u{3000}resident\u{00A0}", StageUiResidencePolicy::BalancedResident),
        ("eco-on-demand", StageUiResidencePolicy::EcoOnDemand),
        ("  ON_DEMAND ", StageUiResidencePolicy::EcoOnDemand),
        ("ultra-low-latency", StageUiResidencePolicy::UltraLowLatency),
        ("prewarm", StageUiResidencePolicy::UltraLowLatency),
    ] {
        assert_eq!(StageUiResidencePolicy::from_slug(slug), Some(expected));
    }
    for (slug, expected) in [
        ("vulkan_first", UiGtkRendererPreference::VulkanFirst),
        ("VULKAN-FIRST", UiGtkRendererPreference::VulkanFirst),
        ("\u{2003}vulkan\u{00A0}", UiGtkRendererPreference::VulkanFirst),
        ("gl_forced", UiGtkRendererPreference::GlForced),
        ("OpenGL", UiGtkRendererPreference::GlForced),
        ("automatic", UiGtkRendererPreference::Auto),
    ] {
        assert_eq!(UiGtkRendererPreference::from_slug(slug), Some(expected));
    }

    // Reject empty, whitespace-only, embedded Bidi, all 65 C0/DEL/C1 controls, and lookalikes.
    for ch in unicode_ws {
        let s = ch.to_string();
        assert_eq!(StageUiResidencePolicy::from_slug(&s), None);
        assert_eq!(UiGtkRendererPreference::from_slug(&s), None);
    }
    for ch in bidi_chars {
        let s1 = format!("eco{ch}");
        let s2 = format!("auto{ch}");
        assert_eq!(StageUiResidencePolicy::from_slug(&s1), None);
        assert_eq!(UiGtkRendererPreference::from_slug(&s2), None);
    }
    let controls = (0x00u8..=0x1F)
        .chain(std::iter::once(0x7F))
        .chain(0x80u8..=0x9F)
        .map(char::from);
    let mut control_count = 0usize;
    for ch in controls {
        control_count += 1;
        let s1 = format!("eco{ch}x");
        let s2 = format!("gl{ch}x");
        assert_eq!(StageUiResidencePolicy::from_slug(&s1), None);
        assert_eq!(UiGtkRendererPreference::from_slug(&s2), None);
    }
    assert_eq!(control_count, 65);
    assert_eq!(StageUiResidencePolicy::from_slug("ｅｃｏ"), None);
    assert_eq!(UiGtkRendererPreference::from_slug("ａｕｔｏ"), None);

    // Serde TOML decode & unknown variant rejection (snake_case contract; `toml` has parse only).
    #[derive(Debug, PartialEq, serde::Deserialize)]
    struct PolicyWrap<T> {
        value: T,
    }
    for policy in StageUiResidencePolicy::ALL {
        let encoded = format!("value = \"{}\"", policy.as_str());
        let decoded: PolicyWrap<StageUiResidencePolicy> = toml::from_str(&encoded).unwrap();
        assert_eq!(decoded.value, policy);
    }
    for pref in UiGtkRendererPreference::ALL {
        let encoded = format!("value = \"{}\"", pref.as_str());
        let decoded: PolicyWrap<UiGtkRendererPreference> = toml::from_str(&encoded).unwrap();
        assert_eq!(decoded.value, pref);
    }
    assert!(toml::from_str::<PolicyWrap<StageUiResidencePolicy>>("value = \"unknown\"").is_err());
    assert!(toml::from_str::<PolicyWrap<UiGtkRendererPreference>>("value = \"software\"").is_err());
}
