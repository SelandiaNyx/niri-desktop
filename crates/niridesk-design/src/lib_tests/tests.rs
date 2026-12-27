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
    assert!(
        validate_schedule(&DayNightSchedule::SolarLatitude {
            latitude_deg: 90.0001
        })
        .is_err()
    );
    assert!(
        validate_schedule(&DayNightSchedule::SolarLatitude {
            latitude_deg: -90.0001
        })
        .is_err()
    );

    for doy in [0u16, 1, 172, 355, 365, 366, u16::MAX] {
        let win = compute_solar_window(39.9, doy);
        assert!(win.solar_noon_min < 1440);
    }
    for mins in [0u16, 1439, 1440, u16::MAX] {
        let formatted = format_hhmm(mins);
        assert_eq!(formatted.len(), 5);
        assert_eq!(formatted.as_bytes()[2], b':');
    }
}

const BIDI_CONTROLS: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}',
    '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
    '\u{FEFF}',
];

const UNICODE_WS_NON_CTRL: [char; 18] = [
    '\u{00A0}', '\u{1680}', '\u{2000}', '\u{2001}', '\u{2002}', '\u{2003}', '\u{2004}', '\u{2005}',
    '\u{2006}', '\u{2007}', '\u{2008}', '\u{2009}', '\u{200A}', '\u{2028}', '\u{2029}', '\u{202F}',
    '\u{205F}', '\u{3000}',
];

fn c0_c1_controls() -> Vec<char> {
    ('\u{0000}'..='\u{001F}')
        .chain(std::iter::once('\u{007F}'))
        .chain('\u{0080}'..='\u{009F}')
        .collect()
}

#[test]
fn css_color_parsing_formatting_and_premul_oklab_edge_cases() {
    assert_eq!(parse_css_color("TRANSPARENT"), Some((Rgb::BLACK, 0.0)));
    assert_eq!(parse_css_color("Black"), Some((Rgb::BLACK, 1.0)));
    assert_eq!(parse_css_color("WHITE"), Some((Rgb::WHITE, 1.0)));
    assert_eq!(parse_css_color("#f0a"), Some((Rgb::new(255, 0, 170), 1.0)));
    assert_eq!(
        parse_css_color("#11223380"),
        Some((Rgb::new(0x11, 0x22, 0x33), 128.0 / 255.0))
    );
    assert_eq!(
        parse_css_color("rgb(100%, 0%, 50%)"),
        Some((Rgb::new(255, 0, 128), 1.0))
    );
    assert_eq!(
        parse_css_color("rgb(300, -10, 128)"),
        Some((Rgb::new(255, 0, 128), 1.0))
    );
    assert_eq!(
        parse_css_color("rgba(0, 0, 0, 150%)"),
        Some((Rgb::BLACK, 1.0))
    );
    assert_eq!(
        parse_css_color("rgba(0, 0, 0, -50%)"),
        Some((Rgb::BLACK, 0.0))
    );

    for bad in [
        "",
        "#",
        "#1",
        "#12",
        "#1234",
        "#12345",
        "#1234567",
        "#123456789",
        "#ggg",
        "rgb(1, 2)",
        "rgb(1, 2, 3, 4)",
        "rgba(1, 2, 3)",
        "rgba(1, 2, 3, 4, 5)",
        "rgb(NaN, 0, 0)",
        "rgb(inf, 0, 0)",
        "rgba(0, 0, 0, NaN)",
        "rgba(0, 0, 0, -inf)",
    ] {
        assert_eq!(parse_css_color(bad), None, "expected None for {bad:?}");
    }

    assert_eq!(format_css_color(Rgb::hex("#39c5bb"), 0.0), "rgba(0, 0, 0, 0.000)");
    assert_eq!(
        format_css_color(Rgb::hex("#39c5bb"), 0.0005),
        "rgba(0, 0, 0, 0.000)"
    );
    assert_eq!(format_css_color(Rgb::hex("#39c5bb"), 0.9995), "#39c5bb");
    assert_eq!(format_css_color(Rgb::hex("#39c5bb"), 5.0), "#39c5bb");
    assert_eq!(format_css_color(Rgb::hex("#39c5bb"), -5.0), "rgba(0, 0, 0, 0.000)");
    for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        assert_eq!(format_css_color(Rgb::hex("#39c5bb"), bad), "rgba(0, 0, 0, 0.000)");
    }

    // Premultiplied OKLab mixing: zero weights, full transparency, partial weight sum, non-finite inputs.
    let accent = (Rgb::hex("#39c5bb"), 1.0);
    let transp = (Rgb::BLACK, 0.0);
    assert_eq!(mix_oklab_premul(accent, transp, 0.0, 0.0), "rgba(0, 0, 0, 0.000)");
    assert_eq!(mix_oklab_premul(transp, transp, 0.5, 0.5), "rgba(0, 0, 0, 0.000)");
    assert_eq!(mix_oklab_premul(accent, transp, 0.4, 0.6), "rgba(57, 197, 187, 0.400)");
    assert_eq!(mix_oklab_premul(accent, transp, 0.25, 0.25), "rgba(57, 197, 187, 0.250)");
    for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        let out = mix_oklab_premul((Rgb::WHITE, bad), accent, bad, 0.5);
        assert!(parse_css_color(&out).is_some(), "invalid CSS color emitted: {out}");
    }
}

#[test]
fn css_flatten_malformed_expressions_and_comment_ident_guards() {
    let tokens = vec![("--nd-accent", "#39c5bb".to_string())];

    for bad_css in [
        ":root { --a: 1;",
        ":root --a: 1;",
        ".a { color: var(--nd-accent; }",
        ".a { color: var(--missing); }",
        ".a { background: color-mix(in oklab, #fff, #000; }",
        ".a { background: color-mix(in oklab, #fff); }",
        ".a { background: color-mix(in oklab, #fff, #000, #111); }",
        ".a { background: color-mix(in srgb, #fff, #000); }",
        ".a { background: color-mix(in oklab, #fff NaN%, #000); }",
        ".a { background: color-mix(in oklab, #fff, inf% #000); }",
    ] {
        assert!(
            flatten_gtk4_css(bad_css, &tokens).is_err(),
            "expected error for malformed CSS: {bad_css}"
        );
    }

    // Fallbacks (including nested parens), `:root` inside comments, and `myvar(` identifiers.
    let valid_css = concat!(
        "/* :root { --keep: 1; } */\n",
        ".a { color: var(--missing, rgba(10, 20, 30, 0.5)); ",
        "background: myvar(--untouched); ",
        "border-color: var(--nd-accent, #000000); }"
    );
    let out = flatten_gtk4_css(valid_css, &tokens).expect("valid CSS with guards flattens");
    assert!(out.contains("/* :root { --keep: 1; } */"));
    assert!(out.contains("rgba(10, 20, 30, 0.5)"));
    assert!(out.contains("myvar(--untouched)"));
    assert!(out.contains("#39c5bb"));
}

#[test]
fn unicode_17_bidi_65_c0c1_and_18_ws_across_css_and_i18n_copy() {
    let controls = c0_c1_controls();
    assert_eq!(controls.len(), 65);
    assert_eq!(BIDI_CONTROLS.len(), 17);
    assert_eq!(UNICODE_WS_NON_CTRL.len(), 18);

    let tokens = vec![("--nd-accent", "#39c5bb".to_string())];

    // Non-control Unicode whitespace: `str::trim()` strips all 18 in `parse_css_color`, and
    // `:root` / `color-mix(...)` tolerate them without panicking or leaving GTK 4.16 tokens.
    for ws in UNICODE_WS_NON_CTRL {
        assert_eq!(
            parse_css_color(&format!("{ws}#ff0000{ws}")),
            Some((Rgb::new(255, 0, 0), 1.0))
        );
        let css = format!(
            ":root{ws}{{ --x: 1; }}\n.c {{ color: var(--nd-accent); background: color-mix(in{ws}oklab, #ff0000{ws}50%, transparent); }}"
        );
        let out = flatten_gtk4_css(&css, &tokens).expect("unicode ws CSS flattens");
        assert!(find_gtk416_css_tokens(&out).is_empty());
    }

    // 17 Bidi + 65 C0/C1 controls: `parse_css_color` rejects non-WS controls safely, and
    // `validate_single_language_copy` / `contains_cjk` / `flatten_gtk4_css` never panic.
    for ch in controls.iter().chain(BIDI_CONTROLS.iter()) {
        if !ch.is_whitespace() {
            assert_eq!(parse_css_color(&format!("{ch}#ff0000")), None);
            assert_eq!(parse_css_color(&format!("#ff0000{ch}")), None);
        }
        let css = format!("/* {ch} */ .a {{ color: var(--nd-accent); }}");
        let out = flatten_gtk4_css(&css, &tokens).expect("control in comment flattens");
        assert!(out.contains("#39c5bb"));

        let zh = format!("外观主题{ch}同步");
        let en = format!("Theme{ch}sync");
        assert!(validate_single_language_copy(UiLocale::ZhCn, &zh).is_ok());
        assert!(validate_single_language_copy(UiLocale::EnUs, &en).is_ok());
        assert!(contains_cjk(&zh));
        assert!(!contains_cjk(&en));
    }

    // Bidi/invisible format chars and control chars are NOT CSS identifier chars, so
    // `:root\u{200B}{ ... }` and siblings cannot bypass `:root` stripping.
    for ch in BIDI_CONTROLS
        .iter()
        .chain(controls.iter().filter(|c| !c.is_whitespace()))
    {
        let crafted = format!(":root{ch}{{ --a: 1; }}");
        let stripped = flatten_gtk4_css(&crafted, &tokens).expect("crafted :root flattens");
        assert!(stripped.is_empty(), "bypassed :root strip with U+{:04X}: {stripped:?}", *ch as u32);
    }
}

#[test]
fn single_language_purity_and_apca_monotonicity() {
    // Valid pure copy with technical allowlist tokens.
    assert!(validate_single_language_copy(
        UiLocale::ZhCn,
        "Wayland 桌面 · 160Hz · 3840x2160 · 65°C · vm.swappiness · config.kdl · libpam.so.0 · Asia/Shanghai · UTC+8 · #39c5bb · @archuser"
    )
    .is_ok());
    assert!(validate_single_language_copy(UiLocale::ZhCn, "按 Super+F1 或 Mod+Left 切换").is_ok());
    assert!(validate_single_language_copy(UiLocale::EnUs, "Display & theme settings (160Hz)").is_ok());

    // Disallowed mixed-language copy fails closed.
    assert!(matches!(
        validate_single_language_copy(UiLocale::ZhCn, "主题 settings"),
        Err(CopyViolation::DisallowedEnglishInChinese { .. })
    ));
    assert!(matches!(
        validate_single_language_copy(UiLocale::ZhCn, "外观 · Appearance settings"),
        Err(CopyViolation::BilingualConcatenation { .. })
    ));
    assert!(matches!(
        validate_single_language_copy(UiLocale::ZhCn, "外观 | dark mode"),
        Err(CopyViolation::BilingualConcatenation { .. })
    ));
    assert!(matches!(
        validate_single_language_copy(UiLocale::EnUs, "Theme · 主题"),
        Err(CopyViolation::CjkInEnglishCopy { .. })
    ));
    assert!(validate_single_language_copy(UiLocale::ZhCn, "主题\u{200B}settings").is_err());

    // APCA polarity, magnitude equality, and strict monotonicity along grayscale ramp.
    assert_eq!(apca_lc(Rgb::hex("#123456"), Rgb::hex("#123456")), 0.0);
    assert!(apca_lc(Rgb::BLACK, Rgb::WHITE) > APCA_STRONG_BODY_LC);
    assert!(apca_lc(Rgb::WHITE, Rgb::BLACK) < -APCA_STRONG_BODY_LC);
    assert_eq!(
        apca_abs_lc(Rgb::WHITE, Rgb::BLACK),
        apca_lc(Rgb::WHITE, Rgb::BLACK).abs()
    );
    let mut prev_on_black = -1.0_f64;
    let mut prev_on_white = 200.0_f64;
    for step in (0u8..=255).step_by(16) {
        let gray = Rgb::new(step, step, step);
        let wob = apca_abs_lc(gray, Rgb::BLACK);
        let bow = apca_abs_lc(gray, Rgb::WHITE);
        assert!(wob >= prev_on_black, "WoB non-monotonic at gray={step}");
        assert!(bow <= prev_on_white, "BoW non-monotonic at gray={step}");
        prev_on_black = wob;
        prev_on_white = bow;
    }
}
