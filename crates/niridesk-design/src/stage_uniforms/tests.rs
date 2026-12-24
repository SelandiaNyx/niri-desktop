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
