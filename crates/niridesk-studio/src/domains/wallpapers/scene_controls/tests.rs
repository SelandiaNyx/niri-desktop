//! Unit tests for `scene_controls` fallback copy, layer badges, fit labels/tooltips,
//! strict RGB parsing, finite-safe slider/display-fit clamping, and non-panicking slot clearing.
//!
//! Pure-Rust deterministic coverage only: zero GTK display, zero `env::set_var`,
//! zero hardcoded host paths.

use std::cell::RefCell;

use niridesk_ipc::UiLocale;
use niridesk_sys::WallpaperFitMode;

use super::display_fit_card::{
    ALIGN_PCT_MAX, ALIGN_PCT_MIN, ZOOM_PCT_MAX, ZOOM_PCT_MIN, clamp_align_percent,
    clamp_zoom_percent, take_slot,
};
use super::helpers::{
    clamp_scene_slider_value, format_scene_layer_badge, format_scene_slider_value,
    format_signed_percent, parse_lwe_rgb_tuple, parse_lwe_rgb_tuple_strict,
    sanitize_scene_slider_bounds, scene_preview_fallback_notice,
};
use crate::domains::wallpapers::{fit_mode_label, fit_mode_tooltip};

type ClampCase = (f64, i32);
type SliderFormatCase = (f64, usize, &'static str);
type RgbCase<'a> = (&'a str, Option<(f64, f64, f64)>);
type SignedPctCase = (i32, &'static str);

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

fn rgb_approx_eq(lhs: Option<(f64, f64, f64)>, rhs: Option<(f64, f64, f64)>) -> bool {
    match (lhs, rhs) {
        (None, None) => true,
        (Some((r1, g1, b1)), Some((r2, g2, b2))) => {
            (r1 - r2).abs() < 1e-6 && (g1 - g2).abs() < 1e-6 && (b1 - b2).abs() < 1e-6
        }
        _ => false,
    }
}

#[test]
fn compile_time_bounds_and_character_sets_are_canonical() {
    const { assert!(ALIGN_PCT_MIN == -100.0) };
    const { assert!(ALIGN_PCT_MAX == 100.0) };
    const { assert!(ALIGN_PCT_MIN < 0.0 && ALIGN_PCT_MAX > 0.0) };
    const { assert!(ZOOM_PCT_MIN == 50.0) };
    const { assert!(ZOOM_PCT_MAX == 250.0) };
    const { assert!(ZOOM_PCT_MIN < 100.0 && ZOOM_PCT_MAX > 100.0) };
    const { assert!(UNICODE_WHITESPACES.len() == 18) };
    assert_eq!(ALL_17_BIDI_INVISIBLE.chars().count(), 17);
    assert_eq!(all_65_c0_del_c1().chars().count(), 65);
    assert!(
        UNICODE_WHITESPACES
            .iter()
            .all(|c| c.is_whitespace() && !c.is_ascii())
    );
}

#[test]
fn scene_fallback_badges_and_fit_copy_pass_single_language_validation() {
    for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
        let d_loc = to_design_locale(loc);
        let notice = scene_preview_fallback_notice(loc);
        assert_eq!(
            niridesk_design::validate_single_language_copy(d_loc, notice),
            Ok(())
        );
        assert!(!notice.contains("paru") && !notice.contains("linux-wallpaperengine-git"));

        for (is_bottom, mouse_on) in [(true, true), (true, false), (false, true), (false, false)] {
            let badge = format_scene_layer_badge(is_bottom, mouse_on, loc);
            assert_eq!(
                niridesk_design::validate_single_language_copy(d_loc, badge),
                Ok(()),
                "is_bottom={is_bottom} mouse_on={mouse_on} loc={loc:?} badge={badge:?}"
            );
        }
        assert_eq!(
            format_scene_layer_badge(false, true, loc),
            format_scene_layer_badge(false, false, loc)
        );

        for mode in WallpaperFitMode::ALL {
            assert_eq!(
                niridesk_design::validate_single_language_copy(d_loc, fit_mode_label(mode, loc)),
                Ok(())
            );
            assert_eq!(
                niridesk_design::validate_single_language_copy(d_loc, fit_mode_tooltip(mode, loc)),
                Ok(())
            );
        }
    }
}

#[test]
fn parse_lwe_rgb_tuple_strict_covers_hex_numeric_malformed_and_control_chars() {
    let cases: [RgbCase<'_>; 22] = [
        ("#000000", Some((0.0, 0.0, 0.0))),
        ("#FFFFFF", Some((1.0, 1.0, 1.0))),
        ("#39c5bb", Some((57.0 / 255.0, 197.0 / 255.0, 187.0 / 255.0))),
        ("  #ff8000\u{3000}", Some((1.0, 128.0 / 255.0, 0.0))),
        ("0.5 0.5 1.0", Some((0.5, 0.5, 1.0))),
        ("255, 0, 0", Some((1.0, 0.0, 0.0))),
        ("0, 255, 127.5", Some((0.0, 1.0, 0.5))),
        ("  0.25 , 0.50 \t 0.75  ", Some((0.25, 0.5, 0.75))),
        // NOTE: Values in `(1.0, 255.0]` trigger `/ 255.0` normalization across
        // all three channels whenever any single component exceeds `1.0`.
        ("0.0, 2.0, 0.0", Some((0.0, 2.0 / 255.0, 0.0))),
        ("", None),
        ("   ", None),
        ("#", None),
        ("#abc", None),
        ("#12345678", None),
        ("#39c5bg", None),
        ("39c5bb", None),
        ("0.5 0.5", None),
        ("0.5 0.5 0.5 0.5", None),
        ("-0.1 0.5 0.5", None),
        ("255.1 0 0", None),
        ("NaN 0 0", None),
        ("inf 0 0", None),
    ];
    for (raw, expected) in cases {
        let got = parse_lwe_rgb_tuple_strict(raw);
        assert!(
            rgb_approx_eq(got, expected),
            "raw={raw:?} got={got:?} expected={expected:?}"
        );
    }

    assert_eq!(parse_lwe_rgb_tuple_strict("-inf 0 0"), None);
    assert_eq!(parse_lwe_rgb_tuple_strict("bad-color"), None);

    let c0_del_c1 = all_65_c0_del_c1();
    for ch in ALL_17_BIDI_INVISIBLE.chars() {
        let injected = format!("{ch}#39c5bb{ch}");
        assert_eq!(parse_lwe_rgb_tuple_strict(&injected), None);
    }
    assert_eq!(
        parse_lwe_rgb_tuple_strict(&format!("{c0_del_c1}0.5 0.5 1.0")),
        None
    );

    let unicode_ws: String = UNICODE_WHITESPACES.iter().collect();
    assert_eq!(
        parse_lwe_rgb_tuple_strict(&format!("{unicode_ws}0.5{unicode_ws}0.25{unicode_ws}1.0")),
        Some((0.5, 0.25, 1.0))
    );

    // Fallback wrapper returns the canonical slate-blue tuple on any invalid input.
    assert_eq!(parse_lwe_rgb_tuple("bad-color"), (0.5, 0.6, 0.8));
    assert_eq!(parse_lwe_rgb_tuple("#000000"), (0.0, 0.0, 0.0));
}

#[test]
fn align_and_zoom_percent_clamp_round_and_reject_non_finite() {
    let align_cases: [ClampCase; 14] = [
        (f64::NAN, 0),
        (f64::INFINITY, 0),
        (f64::NEG_INFINITY, 0),
        (f64::MIN, -100),
        (f64::MAX, 100),
        (-140.7, -100),
        (-100.4, -100),
        (100.4, 100),
        (140.7, 100),
        (24.6, 25),
        (-0.4, 0),
        (-0.5, -1),
        (0.5, 1),
        (-0.0, 0),
    ];
    for (raw, expected) in align_cases {
        assert_eq!(clamp_align_percent(raw), expected, "align raw={raw:?}");
    }

    let zoom_cases: [ClampCase; 12] = [
        (f64::NAN, 100),
        (f64::INFINITY, 100),
        (f64::NEG_INFINITY, 100),
        (f64::MIN, 50),
        (f64::MAX, 250),
        (10.0, 50),
        (49.4, 50),
        (250.6, 250),
        (399.9, 250),
        (127.4, 127),
        (127.5, 128),
        (127.6, 128),
    ];
    for (raw, expected) in zoom_cases {
        assert_eq!(clamp_zoom_percent(raw), expected, "zoom raw={raw:?}");
    }
}

#[test]
fn display_fit_normalized_ratios_and_signed_percents_stay_bounded() {
    let inputs = [
        f64::NAN,
        f64::INFINITY,
        f64::NEG_INFINITY,
        f64::MIN,
        f64::MAX,
        -1000.0,
        -100.0,
        -0.5,
        -0.0,
        0.0,
        50.0,
        100.0,
        250.0,
        1000.0,
    ];
    for raw in inputs {
        let align = f64::from(clamp_align_percent(raw)) / 100.0;
        let zoom = f64::from(clamp_zoom_percent(raw)) / 100.0;
        assert!(align.is_finite() && (-1.0..=1.0).contains(&align));
        assert!(zoom.is_finite() && (0.5..=2.5).contains(&zoom));
    }

    let pct_cases: [SignedPctCase; 7] = [
        (0, "0%"),
        (1, "+1%"),
        (-1, "-1%"),
        (25, "+25%"),
        (100, "+100%"),
        (-100, "-100%"),
        (i32::MAX, "+2147483647%"),
    ];
    for (pct, expected) in pct_cases {
        assert_eq!(format_signed_percent(pct), expected);
    }
    assert_eq!(format_signed_percent(i32::MIN), "-2147483648%");
}

#[test]
fn take_slot_clears_once_and_skips_active_shared_or_exclusive_borrows() {
    let empty: RefCell<Option<u64>> = RefCell::new(None);
    assert_eq!(take_slot(&empty), None);

    let populated: RefCell<Option<u64>> = RefCell::new(Some(42));
    assert_eq!(take_slot(&populated), Some(42));
    assert_eq!(take_slot(&populated), None);

    let mut_borrowed: RefCell<Option<u64>> = RefCell::new(Some(7));
    {
        let _guard = mut_borrowed.borrow_mut();
        assert_eq!(take_slot(&mut_borrowed), None);
    }
    assert_eq!(take_slot(&mut_borrowed), Some(7));
    assert_eq!(take_slot(&mut_borrowed), None);

    let shared_borrowed: RefCell<Option<u64>> = RefCell::new(Some(9));
    {
        let _guard = shared_borrowed.borrow();
        assert_eq!(take_slot(&shared_borrowed), None);
    }
    assert_eq!(take_slot(&shared_borrowed), Some(9));
}

#[test]
fn scene_slider_bounds_sanitizes_non_finite_reversed_and_precision_caps() {
    let rev = sanitize_scene_slider_bounds(2.0, -1.0, 0.25, 9.0, 2);
    assert_eq!(rev.min, -1.0);
    assert_eq!(rev.max, 2.0);
    assert_eq!(rev.adj_max, 2.0);
    assert_eq!(rev.step, 0.25);
    assert_eq!(rev.default, 2.0);

    let bad = sanitize_scene_slider_bounds(f64::NAN, f64::INFINITY, -0.5, f64::NEG_INFINITY, 2);
    assert_eq!(bad.min, 0.0);
    assert_eq!(bad.max, 1.0);
    assert_eq!(bad.adj_max, 1.0);
    assert!((bad.step - 0.01).abs() < 1e-12);
    assert_eq!(bad.default, 0.0);

    // Precision cap clamps fallback step exponent to `precision.min(4)` -> `1e-4`.
    let capped = sanitize_scene_slider_bounds(0.0, 1.0, f64::NAN, 0.5, usize::MAX);
    assert!((capped.step - 1e-4).abs() < 1e-12);
    let zero_prec = sanitize_scene_slider_bounds(0.0, 10.0, 0.0, -5.0, 0);
    assert!((zero_prec.step - 1.0).abs() < 1e-12);
    assert_eq!(zero_prec.default, 0.0);

    let deg = sanitize_scene_slider_bounds(0.5, 0.5, 0.1, 0.5, 1);
    assert_eq!(deg.min, 0.5);
    assert_eq!(deg.max, 0.5);
    assert!((deg.adj_max - 0.6).abs() < 1e-12);

    let half_inf_lo = sanitize_scene_slider_bounds(3.0, f64::INFINITY, 0.5, f64::NAN, 1);
    assert_eq!(half_inf_lo.min, 3.0);
    assert_eq!(half_inf_lo.max, 3.5);
    assert_eq!(half_inf_lo.default, 3.0);

    let half_inf_hi = sanitize_scene_slider_bounds(f64::NEG_INFINITY, 3.0, 0.5, 10.0, 1);
    assert_eq!(half_inf_hi.min, 2.5);
    assert_eq!(half_inf_hi.max, 3.0);
    assert_eq!(half_inf_hi.default, 3.0);
}

#[test]
fn scene_slider_value_clamps_and_formats_edge_cases() {
    assert_eq!(clamp_scene_slider_value(f64::NAN, 0.0, 2.0, 1.25), 1.25);
    assert_eq!(clamp_scene_slider_value(f64::INFINITY, 0.0, 2.0, 1.25), 1.25);
    assert_eq!(
        clamp_scene_slider_value(f64::NEG_INFINITY, 0.0, 2.0, 9.0),
        2.0
    );
    assert_eq!(clamp_scene_slider_value(f64::NAN, 2.0, 0.0, f64::NAN), 0.0);
    assert_eq!(clamp_scene_slider_value(1.5, f64::NAN, 2.0, 0.5), 1.0);
    assert_eq!(clamp_scene_slider_value(1.5, 0.0, f64::INFINITY, 0.5), 1.0);
    assert_eq!(clamp_scene_slider_value(-3.0, 0.0, 2.0, 1.0), 0.0);
    assert_eq!(clamp_scene_slider_value(7.0, 0.0, 2.0, 1.0), 2.0);
    assert_eq!(clamp_scene_slider_value(0.5, 1.0, 1.0, 0.0), 1.0);

    let fmt_cases: [SliderFormatCase; 10] = [
        (1.500, 2, "1.5"),
        (2.000, 3, "2"),
        (-0.001, 2, "0"),
        (-0.0, 2, "0"),
        (-0.0, 0, "0"),
        (12.6, 0, "13"),
        (-12.6, 0, "-13"),
        (f64::NAN, 2, "0"),
        (f64::INFINITY, 0, "0"),
        (f64::NEG_INFINITY, 4, "0"),
    ];
    for (val, prec, expected) in fmt_cases {
        assert_eq!(
            format_scene_slider_value(val, prec),
            expected,
            "val={val:?} prec={prec}"
        );
    }
}
