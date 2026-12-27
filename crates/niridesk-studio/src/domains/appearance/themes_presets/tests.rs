//! Unit tests for WCAG tier badges, geometry readout formatting, and non-finite slider clamping
//! in `themes_presets`.
//!
//! - **Owns**: Offline pure-logic tests without requiring a live GTK display.
//! - **Does NOT own**: Cairo pixel assertions or live theme writes.

use niridesk_design::{ColorMode, CornerProfile, EyeCareMode, all_presets, contains_cjk};
use niridesk_ipc::UiLocale;

use super::super::format_wcag_contrast_badge;
use super::super::sync_hooks::compact_theme_badge_label;
use super::{
    FONT_SCALE_PCT_DEFAULT, FONT_SCALE_PCT_MAX, FONT_SCALE_PCT_MIN, OPACITY_PCT_DEFAULT,
    OPACITY_PCT_MAX, OPACITY_PCT_MIN, clamp_slider_pct, font_scale_from_slider,
    format_geometry_badge, opacity_ratio_from_slider,
};

type ClampCase = (f64, f64, f64, f64, f64);

const ALL_17_BIDI_INVISIBLE: &str = concat!(
    "\u{061C}",
    "\u{200B}\u{200C}\u{200D}\u{200E}\u{200F}",
    "\u{202A}\u{202B}\u{202C}\u{202D}\u{202E}",
    "\u{2060}",
    "\u{2066}\u{2067}\u{2068}\u{2069}",
    "\u{FEFF}",
);

const UNICODE_WHITESPACES: &[char] = &[
    '\u{00A0}', '\u{1680}', '\u{2000}', '\u{2001}', '\u{2002}', '\u{2003}', '\u{2004}',
    '\u{2005}', '\u{2006}', '\u{2007}', '\u{2008}', '\u{2009}', '\u{200A}', '\u{2028}',
    '\u{2029}', '\u{202F}', '\u{205F}', '\u{3000}',
];

fn all_65_c0_del_c1() -> String {
    (0x00u32..=0x1F)
        .chain(std::iter::once(0x7F))
        .chain(0x80u32..=0x9F)
        .filter_map(char::from_u32)
        .collect()
}

fn to_design_locale(loc: UiLocale) -> niridesk_design::UiLocale {
    match loc {
        UiLocale::ZhCn => niridesk_design::UiLocale::ZhCn,
        UiLocale::EnUs => niridesk_design::UiLocale::EnUs,
    }
}

fn assert_no_bidi_or_control(text: &str, ctx: &str) {
    for ch in text.chars() {
        assert!(
            !ALL_17_BIDI_INVISIBLE.contains(ch),
            "{ctx}: leaked bidi/invisible char U+{:04X} in {text:?}",
            ch as u32
        );
        assert!(
            !ch.is_control(),
            "{ctx}: leaked control char U+{:04X} in {text:?}",
            ch as u32
        );
    }
}

fn assert_close_f64(actual: f64, expected: f64, tol: f64, ctx: &str) {
    assert!(
        (actual - expected).abs() <= tol,
        "{ctx}: expected {expected}, got {actual}"
    );
}

#[test]
fn canonical_character_sets_have_exact_distinct_counts() {
    const { assert!(UNICODE_WHITESPACES.len() == 18) };
    let mut bidi: Vec<char> = ALL_17_BIDI_INVISIBLE.chars().collect();
    assert_eq!(bidi.len(), 17);
    bidi.sort_unstable();
    bidi.dedup();
    assert_eq!(bidi.len(), 17);

    let mut ctrls: Vec<char> = all_65_c0_del_c1().chars().collect();
    assert_eq!(ctrls.len(), 65);
    ctrls.sort_unstable();
    ctrls.dedup();
    assert_eq!(ctrls.len(), 65);

    let mut ws = UNICODE_WHITESPACES.to_vec();
    ws.sort_unstable();
    ws.dedup();
    assert_eq!(ws.len(), 18);
    assert!(
        UNICODE_WHITESPACES
            .iter()
            .all(|c| c.is_whitespace() && !c.is_ascii() && !c.is_control())
    );
}

#[test]
fn slider_constants_satisfy_ordering_and_default_invariants() {
    const {
        assert!(OPACITY_PCT_MIN.is_finite());
        assert!(OPACITY_PCT_MAX.is_finite());
        assert!(OPACITY_PCT_DEFAULT.is_finite());
        assert!(OPACITY_PCT_MIN > 0.0);
        assert!(OPACITY_PCT_MIN < OPACITY_PCT_MAX);
        assert!(OPACITY_PCT_MAX <= 100.0);
        assert!(OPACITY_PCT_DEFAULT >= OPACITY_PCT_MIN);
        assert!(OPACITY_PCT_DEFAULT <= OPACITY_PCT_MAX);

        assert!(FONT_SCALE_PCT_MIN.is_finite());
        assert!(FONT_SCALE_PCT_MAX.is_finite());
        assert!(FONT_SCALE_PCT_DEFAULT.is_finite());
        assert!(FONT_SCALE_PCT_MIN > 0.0);
        assert!(FONT_SCALE_PCT_MIN < FONT_SCALE_PCT_DEFAULT);
        assert!(FONT_SCALE_PCT_DEFAULT < FONT_SCALE_PCT_MAX);
        assert!(FONT_SCALE_PCT_DEFAULT == 100.0);
    }

    assert_close_f64(
        f64::from(opacity_ratio_from_slider(OPACITY_PCT_DEFAULT)),
        OPACITY_PCT_DEFAULT / 100.0,
        1e-6,
        "opacity default ratio",
    );
    assert_close_f64(
        f64::from(font_scale_from_slider(FONT_SCALE_PCT_DEFAULT)),
        FONT_SCALE_PCT_DEFAULT / 100.0,
        1e-6,
        "font scale default ratio",
    );
}

#[test]
fn wcag_tier_badge_reports_aaa_aa_and_low_contrast() {
    assert_eq!(
        format_wcag_contrast_badge(12.4, UiLocale::EnUs),
        "WCAG AAA 12.4:1"
    );
    assert_eq!(
        format_wcag_contrast_badge(5.2, UiLocale::EnUs),
        "WCAG AA 5.2:1"
    );
    assert_eq!(
        format_wcag_contrast_badge(3.1, UiLocale::EnUs),
        "Low Contrast 3.1:1"
    );
    assert_eq!(
        format_wcag_contrast_badge(3.1, UiLocale::ZhCn),
        "对比度偏低 3.1:1"
    );
}

#[test]
fn wcag_tier_badge_normalizes_non_finite_and_non_positive_inputs() {
    let invalid_ratios = [
        f64::NAN,
        f64::from_bits(0x7ff8_0000_0000_0001),
        f64::INFINITY,
        f64::NEG_INFINITY,
        f64::MIN,
        -21.0,
        -0.01,
        -0.0,
        0.0,
    ];
    for ratio in invalid_ratios {
        assert_eq!(
            format_wcag_contrast_badge(ratio, UiLocale::EnUs),
            "Low Contrast 0.0:1",
            "EnUs for {ratio:?}"
        );
        assert_eq!(
            format_wcag_contrast_badge(ratio, UiLocale::ZhCn),
            "对比度偏低 0.0:1",
            "ZhCn for {ratio:?}"
        );
    }
    assert_eq!(
        format_wcag_contrast_badge(f64::MIN_POSITIVE, UiLocale::EnUs),
        "Low Contrast 0.0:1"
    );
}

#[test]
fn wcag_tier_badge_checks_exact_thresholds_and_bilingual_purity() {
    // Tier selection compares the raw unrounded ratio while displayed tenths floor downward,
    // so values strictly below a threshold never visually round up into the next tier.
    let cases = [
        (4.44, "Low Contrast 4.4:1", "对比度偏低 4.4:1"),
        (4.49, "Low Contrast 4.4:1", "对比度偏低 4.4:1"),
        (4.5 - 1e-12, "Low Contrast 4.4:1", "对比度偏低 4.4:1"),
        (
            f64::from_bits(4.5_f64.to_bits() - 1),
            "Low Contrast 4.4:1",
            "对比度偏低 4.4:1",
        ),
        (4.5, "WCAG AA 4.5:1", "WCAG AA 4.5:1"),
        (
            f64::from_bits(4.5_f64.to_bits() + 1),
            "WCAG AA 4.5:1",
            "WCAG AA 4.5:1",
        ),
        (6.94, "WCAG AA 6.9:1", "WCAG AA 6.9:1"),
        (6.99, "WCAG AA 6.9:1", "WCAG AA 6.9:1"),
        (7.0 - 1e-12, "WCAG AA 6.9:1", "WCAG AA 6.9:1"),
        (
            f64::from_bits(7.0_f64.to_bits() - 1),
            "WCAG AA 6.9:1",
            "WCAG AA 6.9:1",
        ),
        (7.0, "WCAG AAA 7.0:1", "WCAG AAA 7.0:1"),
        (
            f64::from_bits(7.0_f64.to_bits() + 1),
            "WCAG AAA 7.0:1",
            "WCAG AAA 7.0:1",
        ),
        (21.0, "WCAG AAA 21.0:1", "WCAG AAA 21.0:1"),
        (42.56, "WCAG AAA 42.5:1", "WCAG AAA 42.5:1"),
        (f64::from_bits(1), "Low Contrast 0.0:1", "对比度偏低 0.0:1"),
    ];
    for (ratio, expected_en, expected_zh) in cases {
        let en = format_wcag_contrast_badge(ratio, UiLocale::EnUs);
        let zh = format_wcag_contrast_badge(ratio, UiLocale::ZhCn);
        assert_eq!(en, expected_en, "EnUs mismatch for {ratio}");
        assert_eq!(zh, expected_zh, "ZhCn mismatch for {ratio}");
        assert!(!contains_cjk(&en), "EnUs badge leaked CJK: {en}");
        assert_no_bidi_or_control(&en, "wcag badge en");
        assert_no_bidi_or_control(&zh, "wcag badge zh");
        assert_eq!(
            niridesk_design::validate_single_language_copy(to_design_locale(UiLocale::EnUs), &en),
            Ok(())
        );
        assert!(en.ends_with(":1") && zh.ends_with(":1"));
    }

    // Values straddling the `1e15` skip-scaling threshold must stay finite and well-formed.
    for huge in [1e15 - 0.5, 1e15, f64::MAX] {
        let huge_en = format_wcag_contrast_badge(huge, UiLocale::EnUs);
        assert!(huge_en.starts_with("WCAG AAA ") && huge_en.ends_with(":1"));
        assert!(!huge_en.contains("inf") && !huge_en.contains("NaN"));
        assert_no_bidi_or_control(&huge_en, "wcag huge badge");
    }
}

#[test]
fn compact_theme_badge_label_sanitizes_bidi_controls_and_unicode_ws() {
    let presets = all_presets();
    for preset in presets {
        for mode in [ColorMode::Dark, ColorMode::Light] {
            let resolved = preset.resolve(mode, EyeCareMode::Standard, false);
            let en = compact_theme_badge_label(&resolved, UiLocale::EnUs);
            let zh = compact_theme_badge_label(&resolved, UiLocale::ZhCn);
            assert!(en.contains(" · ") && en.ends_with(":1"));
            assert!(zh.contains(" · ") && zh.ends_with(":1"));
            assert!(!en.starts_with("NiriDesk "), "prefix not stripped: {en}");
            assert!(!contains_cjk(&en), "EnUs compact badge leaked CJK: {en}");
            assert_no_bidi_or_control(&en, "compact badge en");
            assert_no_bidi_or_control(&zh, "compact badge zh");
        }
    }

    let c0_del_c1 = all_65_c0_del_c1();
    let unicode_ws: String = UNICODE_WHITESPACES.iter().collect();
    let mut poisoned = presets[0].resolve(ColorMode::Dark, EyeCareMode::Standard, false);
    poisoned.label_en = format!("NiriDesk {ALL_17_BIDI_INVISIBLE}Alpha{c0_del_c1}{unicode_ws}Beta");
    poisoned.label_zh = format!("极夜{ALL_17_BIDI_INVISIBLE}{c0_del_c1}{unicode_ws}青锋");
    let clean_en = compact_theme_badge_label(&poisoned, UiLocale::EnUs);
    let clean_zh = compact_theme_badge_label(&poisoned, UiLocale::ZhCn);
    assert_no_bidi_or_control(&clean_en, "poisoned compact badge en");
    assert_no_bidi_or_control(&clean_zh, "poisoned compact badge zh");
    assert!(clean_en.contains(" · ") && clean_en.ends_with(":1"));
    assert!(clean_zh.contains(" · ") && clean_zh.ends_with(":1"));
    assert!(!clean_en.contains('\n') && !clean_en.contains('\r') && !clean_en.contains('\t'));
    assert!(!clean_zh.contains('\n') && !clean_zh.contains('\r') && !clean_zh.contains('\t'));
}

#[test]
fn wcag_tier_badge_all_presets_stay_finite_and_pass_aa_floor() {
    let presets = all_presets();
    assert_eq!(presets.len(), 19);
    for preset in presets {
        for mode in [ColorMode::Dark, ColorMode::Light] {
            for eye in [EyeCareMode::Standard, EyeCareMode::Comfort, EyeCareMode::NightWarm] {
                let resolved = preset.resolve(mode, eye, false);
                let ratio = resolved.roles.ink.contrast_ratio(resolved.roles.surface_card);
                assert!(ratio.is_finite() && ratio > 0.0, "invalid ratio for {}", preset.id);
                for locale in [UiLocale::ZhCn, UiLocale::EnUs] {
                    let badge = format_wcag_contrast_badge(ratio, locale);
                    assert!(
                        badge.starts_with("WCAG AA ") || badge.starts_with("WCAG AAA "),
                        "preset {} ({mode:?}/{eye:?}/{locale:?}) fell below AA: {badge}",
                        preset.id
                    );
                    if locale == UiLocale::EnUs {
                        assert!(!contains_cjk(&badge));
                    }
                }
            }
        }
    }
}

#[test]
fn clamp_slider_pct_guards_bounds_and_non_finite_values() {
    assert_eq!(clamp_slider_pct(f64::NAN, 65.0, 100.0, 95.0), 95.0);
    assert_eq!(clamp_slider_pct(f64::INFINITY, 65.0, 100.0, 95.0), 95.0);
    assert_eq!(clamp_slider_pct(f64::NEG_INFINITY, 85.0, 135.0, 100.0), 100.0);
    assert_eq!(clamp_slider_pct(42.3, 65.0, 100.0, 95.0), 65.0);
    assert_eq!(clamp_slider_pct(149.8, 85.0, 135.0, 100.0), 135.0);
    assert_eq!(clamp_slider_pct(92.6, 65.0, 100.0, 95.0), 93.0);
}

#[test]
fn clamp_slider_pct_handles_swapped_or_non_finite_bounds() {
    assert_eq!(clamp_slider_pct(150.0, 100.0, 65.0, 95.0), 100.0);
    assert_eq!(clamp_slider_pct(40.0, 100.0, 65.0, 95.0), 65.0);
    assert_eq!(clamp_slider_pct(f64::NAN, 100.0, 65.0, f64::NAN), 65.0);
    assert_eq!(clamp_slider_pct(120.0, f64::NAN, 100.0, 50.0), 100.0);
    assert_eq!(clamp_slider_pct(f64::INFINITY, f64::NAN, f64::INFINITY, 50.0), 50.0);

    let extra_cases: [ClampCase; 10] = [
        (-5.0, f64::NEG_INFINITY, 100.0, 50.0, 0.0),
        (55.4, 0.0, f64::INFINITY, 50.0, 55.0),
        (f64::NAN, f64::NAN, f64::NAN, f64::INFINITY, 0.0),
        (f64::NAN, f64::NAN, f64::INFINITY, 150.0, 100.0),
        (f64::from_bits(1), 0.0, 100.0, 50.0, 0.0),
        (f64::NAN, 135.0, 85.0, 200.0, 135.0),
        (f64::NEG_INFINITY, 135.0, 85.0, 10.0, 85.0),
        (f64::NAN, 65.0, 100.0, f64::NEG_INFINITY, 65.0),
        (f64::MAX, 65.0, 100.0, 95.0, 100.0),
        (f64::MIN, 65.0, 100.0, 95.0, 65.0),
    ];
    for (raw, min, max, fallback, expected) in extra_cases {
        let got = clamp_slider_pct(raw, min, max, fallback);
        assert!(got.is_finite(), "non-finite output for ({raw}, {min}, {max}, {fallback})");
        assert_close_f64(got, expected, 0.0, "swapped/non-finite bound case");
    }
}

#[test]
fn clamp_slider_pct_rounding_fallback_and_degenerate_range() {
    let cases: [ClampCase; 15] = [
        // Half-away-from-zero rounding on finite inputs.
        (92.4, 65.0, 100.0, 95.0, 92.0),
        (92.5, 65.0, 100.0, 95.0, 93.0),
        (64.4, 65.0, 100.0, 95.0, 65.0),
        (64.5, 65.0, 100.0, 95.0, 65.0),
        (100.4, 65.0, 100.0, 95.0, 100.0),
        (100.5, 65.0, 100.0, 95.0, 100.0),
        (-2.5, -10.0, -2.0, -5.0, -3.0),
        (-2.4, -10.0, -2.0, -5.0, -2.0),
        // Subnormal and negative zero collapse numerically to lower bound.
        (f64::MIN_POSITIVE, 0.0, 100.0, 50.0, 0.0),
        (-0.0, 0.0, 100.0, 50.0, 0.0),
        // Fallback is rounded and clamped consistently with finite readings.
        (f64::NAN, 65.0, 100.0, 95.4, 95.0),
        (f64::INFINITY, 65.0, 100.0, 95.5, 96.0),
        (f64::NEG_INFINITY, 65.0, 100.0, 64.4, 65.0),
        // Degenerate single-point range collapses every input to that value.
        (10.0, 80.0, 80.0, 95.0, 80.0),
        (f64::NAN, 80.0, 80.0, 50.0, 80.0),
    ];
    for (raw, min, max, fallback, expected) in cases {
        let got = clamp_slider_pct(raw, min, max, fallback);
        assert_close_f64(got, expected, 1e-12, "rounding/fallback case");
    }

    // Rounding and clamping must be idempotent for finite readings.
    for pct in -20..=160 {
        let raw = f64::from(pct) + 0.3;
        let once = clamp_slider_pct(raw, 65.0, 100.0, 95.0);
        let twice = clamp_slider_pct(once, 65.0, 100.0, 95.0);
        assert_close_f64(once, twice, 0.0, "clamp idempotence");
    }
}

#[test]
fn opacity_and_font_scale_helpers_stay_finite_and_bounded() {
    let op_lo = (OPACITY_PCT_MIN as f32) / 100.0;
    let op_hi = (OPACITY_PCT_MAX as f32) / 100.0;
    let op_def = (OPACITY_PCT_DEFAULT as f32) / 100.0;
    assert_eq!(opacity_ratio_from_slider(f64::NAN), op_def);
    assert_eq!(opacity_ratio_from_slider(f64::INFINITY), op_def);
    assert_eq!(opacity_ratio_from_slider(f64::NEG_INFINITY), op_def);
    assert_eq!(opacity_ratio_from_slider(10.0), op_lo);
    assert_eq!(opacity_ratio_from_slider(180.0), op_hi);
    assert!(opacity_ratio_from_slider(91.4).is_finite());

    let fs_lo = (FONT_SCALE_PCT_MIN as f32) / 100.0;
    let fs_hi = (FONT_SCALE_PCT_MAX as f32) / 100.0;
    let fs_def = (FONT_SCALE_PCT_DEFAULT as f32) / 100.0;
    assert_eq!(font_scale_from_slider(f64::NAN), fs_def);
    assert_eq!(font_scale_from_slider(f64::INFINITY), fs_def);
    assert_eq!(font_scale_from_slider(f64::NEG_INFINITY), fs_def);
    assert_eq!(font_scale_from_slider(50.0), fs_lo);
    assert_eq!(font_scale_from_slider(250.0), fs_hi);
    assert!((font_scale_from_slider(114.6) - 1.15).abs() < 1e-6);
}

#[test]
fn opacity_and_font_scale_helpers_are_monotone_across_full_sweep() {
    let op_lo = (OPACITY_PCT_MIN as f32) / 100.0;
    let op_hi = (OPACITY_PCT_MAX as f32) / 100.0;
    let fs_lo = (FONT_SCALE_PCT_MIN as f32) / 100.0;
    let fs_hi = (FONT_SCALE_PCT_MAX as f32) / 100.0;

    let mut prev_op = opacity_ratio_from_slider(-10.0);
    let mut prev_fs = font_scale_from_slider(-10.0);
    for pct in 0..=200 {
        let raw = f64::from(pct);
        let op = opacity_ratio_from_slider(raw);
        let fs = font_scale_from_slider(raw);
        assert!(op.is_finite() && op >= op_lo && op <= op_hi);
        assert!(fs.is_finite() && fs >= fs_lo && fs <= fs_hi);
        assert!(op >= prev_op, "opacity decreased at {pct}%");
        assert!(fs >= prev_fs, "font scale decreased at {pct}%");
        if (OPACITY_PCT_MIN as i32 + 1..=OPACITY_PCT_MAX as i32).contains(&pct) {
            assert!(op > prev_op, "opacity step collapsed at {pct}%");
        }
        if (FONT_SCALE_PCT_MIN as i32 + 1..=FONT_SCALE_PCT_MAX as i32).contains(&pct) {
            assert!(fs > prev_fs, "font scale step collapsed at {pct}%");
        }
        prev_op = op;
        prev_fs = fs;
    }

    assert!((opacity_ratio_from_slider(64.5) - op_lo).abs() < 1e-6);
    assert!((opacity_ratio_from_slider(65.5) - 0.66).abs() < 1e-6);
    assert!((opacity_ratio_from_slider(99.4) - 0.99).abs() < 1e-6);
    assert!((opacity_ratio_from_slider(99.5) - op_hi).abs() < 1e-6);
    assert!((opacity_ratio_from_slider(-0.0) - op_lo).abs() < 1e-6);
    assert!(opacity_ratio_from_slider(-0.0).is_sign_positive());
    assert!((opacity_ratio_from_slider(f64::from_bits(0x7ff8_0000_0000_0001)) - 0.95).abs() < 1e-6);
    assert!((font_scale_from_slider(84.5) - fs_lo).abs() < 1e-6);
    assert!((font_scale_from_slider(85.5) - 0.86).abs() < 1e-6);
    assert!((font_scale_from_slider(134.4) - 1.34).abs() < 1e-6);
    assert!((font_scale_from_slider(134.5) - fs_hi).abs() < 1e-6);
    assert!(font_scale_from_slider(-0.0).is_sign_positive());
    assert!((font_scale_from_slider(f64::MAX) - fs_hi).abs() < 1e-6);
    assert!((font_scale_from_slider(f64::MIN) - fs_lo).abs() < 1e-6);
}

#[test]
fn format_geometry_badge_distinguishes_fields_profiles_and_locales() {
    let base_preset = &all_presets()[0];
    let mut resolved = base_preset.resolve(ColorMode::Dark, EyeCareMode::Standard, false);
    resolved.geometry.rail_width_px = 41;
    resolved.geometry.window_radius_px = 17;
    resolved.geometry.card_radius_px = 9;
    assert_eq!(
        format_geometry_badge(&resolved, UiLocale::ZhCn),
        "侧栏 41px · 窗口 17px · 卡片 9px"
    );
    assert_eq!(
        format_geometry_badge(&resolved, UiLocale::EnUs),
        "Rail 41px · Window 17px · Card 9px"
    );

    resolved.geometry.rail_width_px = 0;
    resolved.geometry.window_radius_px = u16::MAX;
    resolved.geometry.card_radius_px = 1;
    assert_eq!(
        format_geometry_badge(&resolved, UiLocale::EnUs),
        "Rail 0px · Window 65535px · Card 1px"
    );

    for profile in CornerProfile::ALL {
        let mut prof_theme = base_preset.resolve(ColorMode::Light, EyeCareMode::Standard, false);
        prof_theme.geometry = profile.geometry();
        let g = prof_theme.geometry;
        let zh = format_geometry_badge(&prof_theme, UiLocale::ZhCn);
        let en = format_geometry_badge(&prof_theme, UiLocale::EnUs);
        assert_eq!(
            zh,
            format!("侧栏 {}px · 窗口 {}px · 卡片 {}px", g.rail_width_px, g.window_radius_px, g.card_radius_px)
        );
        assert_eq!(
            en,
            format!("Rail {}px · Window {}px · Card {}px", g.rail_width_px, g.window_radius_px, g.card_radius_px)
        );
        assert!(!contains_cjk(&en), "EnUs geometry badge leaked CJK: {en}");
    }
}

#[test]
fn format_geometry_badge_handles_all_presets_without_empty_or_mixed_copy() {
    for preset in all_presets() {
        for mode in [ColorMode::Dark, ColorMode::Light] {
            let resolved = preset.resolve(mode, EyeCareMode::Standard, false);
            let g = &resolved.geometry;
            let zh = format_geometry_badge(&resolved, UiLocale::ZhCn);
            let en = format_geometry_badge(&resolved, UiLocale::EnUs);
            assert!(zh.contains(&format!("{}px", g.rail_width_px)));
            assert!(zh.contains(&format!("{}px", g.window_radius_px)));
            assert!(zh.contains(&format!("{}px", g.card_radius_px)));
            assert!(en.starts_with("Rail ") && en.contains(" · Window ") && en.contains(" · Card "));
            assert!(!contains_cjk(&en));
            assert_no_bidi_or_control(&zh, "geometry badge zh");
            assert_no_bidi_or_control(&en, "geometry badge en");
            assert_eq!(
                niridesk_design::validate_single_language_copy(
                    to_design_locale(UiLocale::ZhCn),
                    &zh
                ),
                Ok(())
            );
            assert_eq!(
                niridesk_design::validate_single_language_copy(
                    to_design_locale(UiLocale::EnUs),
                    &en
                ),
                Ok(())
            );
        }
    }
}
