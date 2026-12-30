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
    clamp_zoom_percent,
};
use super::super::shared::take_slot;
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
    let bidi: Vec<char> = ALL_17_BIDI_INVISIBLE.chars().collect();
    let mut bidi_sorted = bidi.clone();
    bidi_sorted.sort_unstable();
    bidi_sorted.dedup();
    assert_eq!(bidi.len(), 17);
    assert_eq!(bidi_sorted.len(), 17);

    let ctrls: Vec<char> = all_65_c0_del_c1().chars().collect();
    let mut ctrls_sorted = ctrls.clone();
    ctrls_sorted.sort_unstable();
    ctrls_sorted.dedup();
    assert_eq!(ctrls.len(), 65);
    assert_eq!(ctrls_sorted.len(), 65);

    let mut ws_sorted = UNICODE_WHITESPACES.to_vec();
    ws_sorted.sort_unstable();
    ws_sorted.dedup();
    assert_eq!(ws_sorted.len(), 18);
    assert!(
        UNICODE_WHITESPACES
            .iter()
            .all(|c| c.is_whitespace() && !c.is_ascii() && !c.is_control())
    );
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

#[test]
fn scene_fallback_badges_and_fit_copy_pass_single_language_validation() {
    for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
        let d_loc = to_design_locale(loc);
        let notice = scene_preview_fallback_notice(loc);
        assert!(!notice.is_empty());
        assert_no_bidi_or_control(notice, "scene_preview_fallback_notice");
        assert_eq!(
            niridesk_design::validate_single_language_copy(d_loc, notice),
            Ok(())
        );
        assert!(!notice.contains("paru") && !notice.contains("linux-wallpaperengine-git"));

        for (is_bottom, mouse_on) in [(true, true), (true, false), (false, true), (false, false)] {
            let badge = format_scene_layer_badge(is_bottom, mouse_on, loc);
            assert!(!badge.is_empty());
            assert_no_bidi_or_control(badge, "format_scene_layer_badge");
            assert_eq!(
                niridesk_design::validate_single_language_copy(d_loc, badge),
                Ok(()),
                "is_bottom={is_bottom} mouse_on={mouse_on} loc={loc:?} badge={badge:?}"
            );
        }
        assert_ne!(
            format_scene_layer_badge(true, true, loc),
            format_scene_layer_badge(true, false, loc)
        );
        assert_ne!(
            format_scene_layer_badge(true, false, loc),
            format_scene_layer_badge(false, false, loc)
        );
        assert_eq!(
            format_scene_layer_badge(false, true, loc),
            format_scene_layer_badge(false, false, loc)
        );

        for mode in WallpaperFitMode::ALL {
            let label = fit_mode_label(mode, loc);
            let tip = fit_mode_tooltip(mode, loc);
            assert!(!label.is_empty() && !tip.is_empty());
            assert_no_bidi_or_control(label, "fit_mode_label");
            assert_no_bidi_or_control(tip, "fit_mode_tooltip");
            assert_eq!(
                niridesk_design::validate_single_language_copy(d_loc, label),
                Ok(())
            );
            assert_eq!(
                niridesk_design::validate_single_language_copy(d_loc, tip),
                Ok(())
            );
        }
    }
    assert_ne!(
        scene_preview_fallback_notice(UiLocale::ZhCn),
        scene_preview_fallback_notice(UiLocale::EnUs)
    );
    assert_ne!(
        format_scene_layer_badge(true, true, UiLocale::ZhCn),
        format_scene_layer_badge(true, true, UiLocale::EnUs)
    );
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
        // Pure integer/zero tuples with a channel in `(1.0, 255.0]` divide all channels by 255;
        // mixed-scale unit fractions and near-one fractional typos are rejected below.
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
    // Mixed-scale and near-one fractional typos are rejected rather than mis-scaled by 255.
    assert_eq!(parse_lwe_rgb_tuple_strict("0.5, 0.5, 2"), None);
    assert_eq!(parse_lwe_rgb_tuple_strict("2, 0.5, 0"), None);
    assert_eq!(parse_lwe_rgb_tuple_strict("1.0001 0 0"), None);
    assert_eq!(parse_lwe_rgb_tuple_strict("0 1.5 2.0"), None);
    assert!(rgb_approx_eq(
        parse_lwe_rgb_tuple_strict("2.0, 2.0, 2.0"),
        Some((2.0 / 255.0, 2.0 / 255.0, 2.0 / 255.0))
    ));
    assert!(rgb_approx_eq(
        parse_lwe_rgb_tuple_strict("1.0, 255.0, 0.0"),
        Some((1.0 / 255.0, 1.0, 0.0))
    ));
    assert!(rgb_approx_eq(
        parse_lwe_rgb_tuple_strict("1e-1 2e-1 3e-1"),
        Some((0.1, 0.2, 0.3))
    ));
    assert!(rgb_approx_eq(
        parse_lwe_rgb_tuple_strict("#aAbBcC"),
        Some((0xAA as f64 / 255.0, 0xBB as f64 / 255.0, 0xCC as f64 / 255.0))
    ));
    assert!(rgb_approx_eq(
        parse_lwe_rgb_tuple_strict(",0.5,,0.5,1.0,"),
        Some((0.5, 0.5, 1.0))
    ));
    let neg_zero = parse_lwe_rgb_tuple_strict("-0.0, -0.0, -0.0").expect("valid zero tuple");
    assert!(
        neg_zero.0.is_sign_positive()
            && neg_zero.1.is_sign_positive()
            && neg_zero.2.is_sign_positive()
    );

    let c0_del_c1 = all_65_c0_del_c1();
    for ch in ALL_17_BIDI_INVISIBLE.chars() {
        assert_eq!(
            parse_lwe_rgb_tuple_strict(&format!("{ch}#39c5bb{ch}")),
            None,
            "bidi surround U+{:04X}",
            ch as u32
        );
        assert_eq!(
            parse_lwe_rgb_tuple_strict(&format!("#39c{ch}5bb")),
            None,
            "bidi inside hex U+{:04X}",
            ch as u32
        );
        assert_eq!(
            parse_lwe_rgb_tuple_strict(&format!("0.5{ch}0.5{ch}1.0")),
            None,
            "bidi between channels U+{:04X}",
            ch as u32
        );
    }
    for ch in c0_del_c1.chars() {
        assert_eq!(
            parse_lwe_rgb_tuple_strict(&format!("#39c{ch}5bb")),
            None,
            "ctrl inside hex U+{:04X}",
            ch as u32
        );
        if ch.is_whitespace() {
            assert_eq!(
                parse_lwe_rgb_tuple_strict(&format!("{ch}0.5{ch}0.25{ch}1.0{ch}")),
                Some((0.5, 0.25, 1.0)),
                "ascii ws delimiter U+{:04X}",
                ch as u32
            );
        } else {
            assert_eq!(
                parse_lwe_rgb_tuple_strict(&format!("{ch}0.5 0.5 1.0")),
                None,
                "ctrl prefix U+{:04X}",
                ch as u32
            );
            assert_eq!(
                parse_lwe_rgb_tuple_strict(&format!("0.5{ch}0.5 1.0")),
                None,
                "ctrl delimiter U+{:04X}",
                ch as u32
            );
        }
    }
    assert_eq!(
        parse_lwe_rgb_tuple_strict(&format!("{c0_del_c1}0.5 0.5 1.0")),
        None
    );

    for &ws in UNICODE_WHITESPACES {
        assert_eq!(
            parse_lwe_rgb_tuple_strict(&format!("{ws}0.5{ws}0.25{ws}1.0{ws}")),
            Some((0.5, 0.25, 1.0)),
            "unicode ws U+{:04X}",
            ws as u32
        );
        assert!(rgb_approx_eq(
            parse_lwe_rgb_tuple_strict(&format!("{ws}#ff8000{ws}")),
            Some((1.0, 128.0 / 255.0, 0.0))
        ));
        assert_eq!(
            parse_lwe_rgb_tuple_strict(&format!("#ff8{ws}000")),
            None,
            "unicode ws inside hex U+{:04X}",
            ws as u32
        );
    }

    // Fallback wrapper returns the canonical slate-blue tuple on any invalid input.
    assert_eq!(parse_lwe_rgb_tuple("bad-color"), (0.5, 0.6, 0.8));
    assert_eq!(parse_lwe_rgb_tuple("\u{202E}#39c5bb"), (0.5, 0.6, 0.8));
    assert_eq!(parse_lwe_rgb_tuple("0.5, 0.5, 2"), (0.5, 0.6, 0.8));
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

#[test]
fn align_zoom_and_slider_edge_cases_cover_nan_payloads_subnormals_and_extremes() {
    let qnan_payload = f64::from_bits(0x7ff8_0000_0000_0001);
    let subnormal = f64::from_bits(1);
    assert_eq!(clamp_align_percent(qnan_payload), 0);
    assert_eq!(clamp_align_percent(subnormal), 0);
    assert_eq!(clamp_align_percent(f64::MIN_POSITIVE), 0);
    assert_eq!(clamp_zoom_percent(qnan_payload), 100);
    assert_eq!(clamp_zoom_percent(subnormal), 50);
    assert_eq!(clamp_zoom_percent(f64::MIN_POSITIVE), 50);

    for pct in -120..=270 {
        let a1 = clamp_align_percent(f64::from(pct) + 0.2);
        assert_eq!(a1, clamp_align_percent(f64::from(a1)));
        let z1 = clamp_zoom_percent(f64::from(pct) + 0.2);
        assert_eq!(z1, clamp_zoom_percent(f64::from(z1)));
    }

    let max_deg = sanitize_scene_slider_bounds(f64::MAX, f64::MAX, 1.0, f64::MAX, 2);
    assert_eq!(max_deg.min, f64::MAX);
    assert_eq!(max_deg.max, f64::MAX);
    assert_eq!(max_deg.adj_max, f64::MAX);
    assert_eq!(max_deg.default, f64::MAX);

    let min_half = sanitize_scene_slider_bounds(-f64::MAX, f64::NEG_INFINITY, 1.0, f64::NAN, 1);
    assert_eq!(min_half.min, -f64::MAX);
    assert!(min_half.max.is_finite() && min_half.max >= min_half.min);

    let tiny_step = sanitize_scene_slider_bounds(0.0, 0.0, f64::MIN_POSITIVE, 0.0, 2);
    assert!(tiny_step.adj_max > tiny_step.min && tiny_step.adj_max.is_finite());

    assert_eq!(clamp_scene_slider_value(qnan_payload, 0.0, 2.0, 1.0), 1.0);
    assert_eq!(
        clamp_scene_slider_value(qnan_payload, f64::NAN, f64::INFINITY, f64::NEG_INFINITY),
        0.0
    );
    assert_eq!(clamp_scene_slider_value(f64::MIN, -1.0, 1.0, 0.0), -1.0);
    assert_eq!(clamp_scene_slider_value(f64::MAX, -1.0, 1.0, 0.0), 1.0);
    assert_eq!(format_scene_slider_value(-0.4, 0), "0");
    assert_eq!(format_scene_slider_value(0.0004, 2), "0");
    assert_eq!(format_scene_slider_value(-0.0004, 2), "0");
    // Huge finite floats (`>= 1e15`) format via `{:.0}` instead of saturating `as i64`.
    assert_eq!(format_scene_slider_value(1e15, 0), "1000000000000000");
    assert_eq!(format_scene_slider_value(-1e15, 0), "-1000000000000000");
    assert_eq!(format_scene_slider_value(1e20, 0), format!("{:.0}", 1e20_f64));
    assert_eq!(format_scene_slider_value(-1e20, 0), format!("{:.0}", -1e20_f64));
    assert_ne!(format_scene_slider_value(1e20, 0), i64::MAX.to_string());
    assert_ne!(format_scene_slider_value(-1e20, 0), i64::MIN.to_string());
}
