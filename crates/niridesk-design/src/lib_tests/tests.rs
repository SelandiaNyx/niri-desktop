//! OKLab/OKLCH gamut clamping, APCA finiteness, and WCAG floor invariants across all 19 presets.

use crate::*;

#[test]
fn all_19_presets_dark_and_light_oklab_gamut_and_wcag_floor_invariants() {
    let presets = all_presets();
    assert_eq!(presets.len(), 19);

    for preset in presets {
        for mode in ColorMode::ALL {
            for eye_care in EyeCareMode::ALL {
                let theme = preset.resolve(mode, eye_care, false);
                let r = &theme.roles;
                let all_colors = [
                    r.surface_sunken,
                    r.background,
                    r.surface_low,
                    r.surface_card,
                    r.surface_high,
                    r.surface_highest,
                    r.ink,
                    r.ink_secondary,
                    r.ink_muted,
                    r.accent,
                    r.accent_hover,
                    r.on_accent,
                    r.accent_container,
                    r.on_accent_container,
                    r.secondary,
                    r.on_secondary,
                    r.secondary_container,
                    r.on_secondary_container,
                    r.success,
                    r.on_success,
                    r.warning,
                    r.on_warning,
                    r.error,
                    r.on_error,
                    r.hairline,
                    r.hairline_strong,
                    r.ansi.normal_black,
                    r.ansi.normal_red,
                    r.ansi.normal_green,
                    r.ansi.normal_yellow,
                    r.ansi.normal_blue,
                    r.ansi.normal_magenta,
                    r.ansi.normal_cyan,
                    r.ansi.normal_white,
                    r.ansi.bright_black,
                    r.ansi.bright_red,
                    r.ansi.bright_green,
                    r.ansi.bright_yellow,
                    r.ansi.bright_blue,
                    r.ansi.bright_magenta,
                    r.ansi.bright_cyan,
                    r.ansi.bright_white,
                ];

                for color in all_colors {
                    let lum = color.relative_luminance();
                    assert!(
                        lum.is_finite() && (0.0..=1.0).contains(&lum),
                        "non-finite or out-of-range luminance {lum} for {} {mode:?} {eye_care:?} {color}",
                        preset.id
                    );
                    let (ok_l, ok_a, ok_b) = color.to_oklab();
                    assert!(
                        ok_l.is_finite()
                            && ok_a.is_finite()
                            && ok_b.is_finite()
                            && (-1e-4..=1.0 + 1e-4).contains(&ok_l)
                            && ok_a.abs() <= 0.5
                            && ok_b.abs() <= 0.5,
                        "OKLab out of bounds ({ok_l}, {ok_a}, {ok_b}) for {} {mode:?} {color}",
                        preset.id
                    );
                    let (lch_l, lch_c, lch_h) = color.to_oklch();
                    assert!(
                        lch_l.is_finite()
                            && lch_c.is_finite()
                            && lch_h.is_finite()
                            && (-1e-4..=1.0 + 1e-4).contains(&lch_l)
                            && (0.0..=0.5).contains(&lch_c)
                            && (0.0..360.0).contains(&lch_h),
                        "OKLCH out of bounds ({lch_l}, {lch_c}, {lch_h}) for {} {mode:?} {color}",
                        preset.id
                    );
                    let roundtrip_lab = Rgb::from_oklab(ok_l, ok_a, ok_b);
                    let roundtrip_lch = Rgb::from_oklch(lch_l, lch_c, lch_h);
                    assert!(roundtrip_lab.delta_e_oklab(color) <= 0.02);
                    assert!(roundtrip_lch.delta_e_oklab(color) <= 0.02);

                    let gamut_clamped = Rgb::from_oklch(lch_l, lch_c + 0.35, lch_h);
                    let (_, clamped_c, clamped_h) = gamut_clamped.to_oklch();
                    assert!(
                        clamped_c.is_finite()
                            && clamped_h.is_finite()
                            && (0.0..=0.5).contains(&clamped_c)
                    );
                }

                // Contrast ratio and APCA finiteness + WCAG floors across semantic pairs.
                for (fg, bg, floor, label) in [
                    (r.ink, r.background, WCAG_AAA_NORMAL, "ink/bg"),
                    (r.ink, r.surface_card, WCAG_AAA_NORMAL, "ink/card"),
                    (r.ink_secondary, r.surface_card, WCAG_AAA_NORMAL, "ink2/card"),
                    (r.ink_muted, r.surface_card, WCAG_AA_NORMAL, "muted/card"),
                    (r.accent, r.surface_card, WCAG_AA_NORMAL, "accent/card"),
                    (r.accent_hover, r.surface_card, WCAG_AA_NORMAL, "accent_hover/card"),
                    (r.secondary, r.surface_card, WCAG_AA_NORMAL, "secondary/card"),
                    (r.on_accent, r.accent, WCAG_AA_NORMAL, "on_accent/accent"),
                    (r.on_secondary, r.secondary, WCAG_AA_NORMAL, "on_secondary/secondary"),
                    (r.on_success, r.success, WCAG_AA_NORMAL, "on_success/success"),
                    (r.on_warning, r.warning, WCAG_AA_NORMAL, "on_warning/warning"),
                    (r.on_error, r.error, WCAG_AA_NORMAL, "on_error/error"),
                    (r.on_accent_container, r.accent_container, WCAG_AAA_NORMAL, "on_accent_ctr"),
                    (
                        r.on_secondary_container,
                        r.secondary_container,
                        WCAG_AAA_NORMAL,
                        "on_secondary_ctr",
                    ),
                ] {
                    let cr = fg.contrast_ratio(bg);
                    assert!(
                        cr.is_finite() && (floor..=21.0).contains(&cr),
                        "{label} contrast {cr:.3} below floor {floor} for {} {mode:?} {eye_care:?}",
                        preset.id
                    );
                    let lc = apca_abs_lc(fg, bg);
                    assert!(lc.is_finite() && (0.0..=110.0).contains(&lc));
                }

                // Bright ANSI chromatic slots also preserve WCAG AAA >= 7.0:1 on background.
                for slot in [
                    r.ansi.bright_red,
                    r.ansi.bright_green,
                    r.ansi.bright_yellow,
                    r.ansi.bright_blue,
                    r.ansi.bright_magenta,
                    r.ansi.bright_cyan,
                ] {
                    let cr = slot.contrast_ratio(r.background);
                    assert!(
                        cr.is_finite() && (WCAG_AAA_NORMAL..=21.0).contains(&cr),
                        "bright ANSI contrast {cr:.3} < 7.0 for {} {mode:?} {eye_care:?}",
                        preset.id
                    );
                }
            }
        }
    }
}

#[test]
fn oklab_and_oklch_sanitize_non_finite_inputs_without_panicking() {
    assert_eq!(Rgb::from_oklab(f64::NAN, 0.0, 0.0), Rgb::BLACK);
    assert_eq!(Rgb::from_oklab(0.5, f64::INFINITY, 0.0), Rgb::BLACK);
    assert_eq!(Rgb::from_oklab(0.5, 0.0, f64::NEG_INFINITY), Rgb::BLACK);

    assert_eq!(Rgb::from_oklch(f64::NAN, 0.15, 200.0), Rgb::BLACK);
    assert_eq!(Rgb::from_oklch(f64::NEG_INFINITY, 0.15, 200.0), Rgb::BLACK);
    assert_eq!(Rgb::from_oklch(f64::INFINITY, 0.15, 200.0), Rgb::WHITE);

    // Non-finite chroma collapses safely to neutral gray at the requested lightness.
    let expected_gray = Rgb::from_oklch(0.5, 0.0, 0.0);
    assert_eq!(Rgb::from_oklch(0.5, f64::NAN, 200.0), expected_gray);
    assert_eq!(Rgb::from_oklch(0.5, f64::INFINITY, 200.0), expected_gray);
    assert_eq!(Rgb::from_oklch(0.5, f64::NEG_INFINITY, 200.0), expected_gray);

    // Non-finite hue collapses safely to `0.0°` rather than poisoning RGB to `#000000`.
    let expected_h0 = Rgb::from_oklch(0.5, 0.15, 0.0);
    assert_eq!(Rgb::from_oklch(0.5, 0.15, f64::NAN), expected_h0);
    assert_eq!(Rgb::from_oklch(0.5, 0.15, f64::INFINITY), expected_h0);
    assert_eq!(Rgb::from_oklch(0.5, 0.15, f64::NEG_INFINITY), expected_h0);
    assert!(expected_h0.relative_luminance() > 0.01);

    let bg = Rgb::hex("#112233");
    let fg = Rgb::hex("#eeddcc");
    for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        let out = fg.composite_over(bad, bg);
        assert!(out.relative_luminance().is_finite());
        let out_srgb = fg.composite_over_srgb(bad, bg);
        assert!(out_srgb.relative_luminance().is_finite());
    }
}

#[test]
fn dynamic_clamp_boundaries_handle_extremes_and_non_finite_values() {
    for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
        assert_eq!(resolve_opacity_override(bad, Some(true)), None);
        assert_eq!(resolve_opacity_override(bad, Some(false)), None);
        assert_eq!(resolve_opacity_override(bad, None), None);
    }
    assert_eq!(
        resolve_opacity_override(-2.0, Some(true)),
        Some(MIN_OPACITY_OVERRIDE)
    );
    assert_eq!(
        resolve_opacity_override(2.0, Some(true)),
        Some(MAX_OPACITY_OVERRIDE)
    );

    let preset = default_preset();
    for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
        let resolved =
            preset.resolve_with_overrides(ColorMode::Dark, EyeCareMode::Standard, false, Some(bad), Some(bad));
        assert_eq!(resolved.opacity_override, None);
        assert_eq!(resolved.font_scale, 1.0);
        let mut with_bad_scale = resolved.clone();
        with_bad_scale.font_scale = bad;
        let updated = with_bad_scale.with_font_overrides(None, None, Some(12.0));
        assert!((updated.mono_size_pt - 12.0).abs() < 0.05);
    }

    let clamped_low = preset.resolve_with_overrides(
        ColorMode::Light,
        EyeCareMode::Comfort,
        false,
        Some(-5.0),
        Some(0.1),
    );
    assert_eq!(clamped_low.elevation.rail_opacity, MIN_OPACITY_OVERRIDE);
    assert_eq!(clamped_low.font_scale, MIN_FONT_SCALE);
    assert!(clamped_low.elevation.deck_opacity >= clamped_low.elevation.rail_opacity);
    assert!(clamped_low.elevation.studio_opacity >= clamped_low.elevation.rail_opacity);

    let clamped_hi = preset.resolve_with_overrides(
        ColorMode::Dark,
        EyeCareMode::NightWarm,
        false,
        Some(9.0),
        Some(9.0),
    );
    assert_eq!(clamped_hi.elevation.rail_opacity, MAX_OPACITY_OVERRIDE);
    assert_eq!(clamped_hi.elevation.deck_opacity, MAX_OPACITY_OVERRIDE);
    assert_eq!(clamped_hi.elevation.studio_opacity, MAX_OPACITY_OVERRIDE);
    assert_eq!(clamped_hi.elevation.osd_opacity, MAX_OPACITY_OVERRIDE);
    assert_eq!(clamped_hi.font_scale, MAX_FONT_SCALE);

    let seed = Rgb::hex("#39c5bb");
    for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY, -999.0, 999.0] {
        let nudged = nudge_and_scale_seed(seed, bad, bad);
        assert!(nudged.relative_luminance().is_finite());
        for variant in DynamicVariant::ALL {
            let solved = solve_dynamic_theme_tuned(
                seed,
                variant,
                ColorMode::Dark,
                EyeCareMode::Standard,
                CornerProfile::SoftTactile,
                bad,
                bad,
                true,
            );
            assert!(
                solved.roles.ink.contrast_ratio(solved.roles.background) >= WCAG_AAA_NORMAL,
                "WCAG AAA violated for {variant:?} with bad tune={bad}"
            );
        }
    }

    let mut bad_pack = ThemePack {
        glass_opacity: f32::NAN,
        ..ThemePack::default()
    };
    assert!(resolve_theme_pack(&bad_pack).is_err());
    bad_pack.glass_opacity = MIN_OPACITY_OVERRIDE;
    bad_pack.font_scale = MAX_FONT_SCALE;
    bad_pack.hue_nudge_deg = Some(MAX_HUE_NUDGE_DEG);
    bad_pack.chroma_scale = Some(MIN_CHROMA_SCALE);
    let packed = resolve_theme_pack(&bad_pack).expect("boundary theme pack resolves");
    assert_eq!(packed.elevation.rail_opacity, MIN_OPACITY_OVERRIDE);
    assert_eq!(packed.font_scale, MAX_FONT_SCALE);
}

#[test]
fn niri_kdl_and_css_flatten_guard_non_finite_shadow_and_multibyte_utf8() {
    for mode in ColorMode::ALL {
        for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            let mut theme = default_preset().resolve(mode, EyeCareMode::Standard, false);
            theme.elevation.shadow_alpha = bad;
            let kdl = render_niri_kdl(&theme);
            // Island shadows clamp to calibrated floor (`0.18` Dark -> 0x2e, `0.08` Light -> 0x14)
            // instead of collapsing to `#00000000` when `shadow_alpha` is non-finite.
            assert!(
                kdl.contains("color \"#0000002e\"") || kdl.contains("color \"#00000014\""),
                "expected clamped floor island shadow for {mode:?} shadow_alpha={bad}:\n{kdl}"
            );
            assert!(!kdl.to_ascii_lowercase().contains("nan"));
            assert!(!kdl.to_ascii_lowercase().contains("inf"));
        }
    }

    // Multi-byte UTF-8 whitespace (`\u{3000}` ideographic space, `\u{00A0}` NBSP) and CJK text
    // around `color-mix(...)`, `var(...)`, and `:root` must never panic on byte-index slicing.
    let tokens = vec![("--nd-accent", "#39c5bb".to_string())];
    let css = concat!(
        ":root {\u{3000}--nd-note: \"中文\"; }\n",
        ".中文 { color: var(--nd-accent); ",
        "border-color: color-mix(in oklab, #ff0000\u{3000}40%, 60%\u{00A0}#0000ff); ",
        "background: color-mix(in\u{00A0}oklab, var(--nd-accent)\u{3000}50%, transparent); }"
    );
    let out = flatten_gtk4_css(css, &tokens).expect("multibyte CSS flattens cleanly");
    assert!(out.contains("rgba(57, 197, 187, 0.500)"));
    assert!(find_gtk416_css_tokens(&out).is_empty());

    assert_eq!(parse_css_color("#中"), None);
    assert_eq!(parse_css_color("#你好世界"), None);
    assert_eq!(parse_css_color("rgba(中, 0, 0, 1)"), None);
}

#[test]
fn ubo_and_solar_boundaries_stay_finite() {
    let dark = default_preset().resolve(ColorMode::Dark, EyeCareMode::Standard, false);
    let light = default_preset().resolve(ColorMode::Light, EyeCareMode::Comfort, false);
    let ubo_d = ThemeUniformBlock::from_resolved_theme(&dark, [f32::NAN; 4], f32::NAN);
    assert_eq!(ubo_d.effective_refraction_px(), 0.0);
    assert_eq!(ubo_d.fresnel_strength(), 0.0);
    let ubo_l = ThemeUniformBlock::from_resolved_theme(&light, [f32::INFINITY; 4], f32::INFINITY);
    for bad_t in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY, -2.0, 2.0] {
        let blended = ThemeUniformBlock::lerp_oklch(&ubo_d, &ubo_l, bad_t);
        let bytes = blended.to_std140_bytes();
        assert_eq!(bytes.len(), 256);
    }

    for bad_lat in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY, -90.0, 90.0] {
        let win = compute_solar_window(bad_lat, 0);
        assert!(win.solar_noon_min < 1440);
        let win_hi = compute_solar_window(bad_lat, 400);
        assert!(win_hi.solar_noon_min < 1440);
    }
    assert!(validate_schedule(&DayNightSchedule::SolarLatitude { latitude_deg: f64::NAN }).is_err());
    assert!(
        validate_schedule(&DayNightSchedule::SolarLatitude {
            latitude_deg: f64::INFINITY
        })
        .is_err()
    );
    assert!(validate_schedule(&DayNightSchedule::SolarLatitude { latitude_deg: 90.0 }).is_ok());
    assert!(validate_schedule(&DayNightSchedule::SolarLatitude { latitude_deg: -90.0 }).is_ok());
}
