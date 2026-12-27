//! Pure unit tests for `scene_engine_card` finite clamping, snapping, layer mapping, and sibling
//! `scene_controls::helpers` slider/color/locale edge cases.
//!
//! - **What this file owns**: Verifying edge cases (`NaN`, `±inf`, `-0.0`, subnormals, overflow,
//!   out-of-range bounds, rounding, malformed RGB strings, all 17 Bidi / 65 C0+C1 controls / 18
//!   non-control Unicode whitespace chars, and locale/toggle badge purity) without requiring a
//!   GTK display server or live daemon IPC socket.

use niridesk_design::validate_single_language_copy;
use niridesk_ipc::UiLocale;

use super::super::helpers::{
    clamp_scene_slider_value, format_scene_layer_badge, format_scene_slider_value,
    format_signed_percent, parse_lwe_rgb_tuple, parse_lwe_rgb_tuple_strict,
    sanitize_scene_slider_bounds, scene_preview_fallback_notice,
};
use super::persistence::{
    SPEED_DEFAULT, SPEED_MAX, SPEED_MIN, clamp_audio_volume, clamp_playback_speed,
    layer_name_from_bottom, snap_playback_speed,
};

const ALL_17_BIDI: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}',
    '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
    '\u{FEFF}',
];

const NON_CONTROL_UNICODE_WS: [char; 18] = [
    '\u{00A0}', '\u{1680}', '\u{2000}', '\u{2001}', '\u{2002}', '\u{2003}', '\u{2004}', '\u{2005}',
    '\u{2006}', '\u{2007}', '\u{2008}', '\u{2009}', '\u{200A}', '\u{2028}', '\u{2029}', '\u{202F}',
    '\u{205F}', '\u{3000}',
];

fn c0_c1_controls() -> impl Iterator<Item = char> {
    ('\u{0000}'..='\u{001F}')
        .chain(std::iter::once('\u{007F}'))
        .chain('\u{0080}'..='\u{009F}')
}

#[test]
fn playback_speed_clamps_and_snaps_finite_values() {
    assert_eq!(clamp_playback_speed(f64::NAN), SPEED_DEFAULT);
    assert_eq!(clamp_playback_speed(f64::INFINITY), SPEED_DEFAULT);
    assert_eq!(clamp_playback_speed(f64::NEG_INFINITY), SPEED_DEFAULT);
    assert_eq!(clamp_playback_speed(0.05), SPEED_MIN);
    assert_eq!(clamp_playback_speed(9.5), SPEED_MAX);
    assert_eq!(clamp_playback_speed(1.25), 1.25);

    assert_eq!(snap_playback_speed(f64::NAN), SPEED_DEFAULT);
    assert_eq!(snap_playback_speed(1.22), 1.2);
    assert_eq!(snap_playback_speed(1.23), 1.25);
    assert_eq!(snap_playback_speed(5.0), SPEED_MAX);
}

#[test]
fn playback_speed_handles_subnormal_negative_zero_and_snap_boundaries() {
    let qnan = f64::from_bits(0x7ff8_0000_0000_0001);
    let neg_qnan = f64::from_bits(0xfff8_0000_0000_0000);
    let snan_bits = f64::from_bits(0x7ff0_0000_0000_0001);
    let subnormal = f64::MIN_POSITIVE / 2.0;

    for non_finite in [
        f64::NAN,
        -f64::NAN,
        qnan,
        neg_qnan,
        snan_bits,
        f64::INFINITY,
        f64::NEG_INFINITY,
    ] {
        assert_eq!(clamp_playback_speed(non_finite), SPEED_DEFAULT);
        assert_eq!(snap_playback_speed(non_finite), SPEED_DEFAULT);
    }

    assert_eq!(clamp_playback_speed(-0.0), SPEED_MIN);
    assert_eq!(clamp_playback_speed(0.0), SPEED_MIN);
    assert_eq!(clamp_playback_speed(-f64::MIN_POSITIVE), SPEED_MIN);
    assert_eq!(clamp_playback_speed(f64::MIN_POSITIVE), SPEED_MIN);
    assert_eq!(clamp_playback_speed(subnormal), SPEED_MIN);
    assert_eq!(clamp_playback_speed(-f64::MAX), SPEED_MIN);
    assert_eq!(clamp_playback_speed(f64::MAX), SPEED_MAX);
    assert_eq!(clamp_playback_speed(SPEED_MIN - f64::EPSILON), SPEED_MIN);
    assert_eq!(clamp_playback_speed(SPEED_MAX + f64::EPSILON), SPEED_MAX);
    assert_eq!(clamp_playback_speed(SPEED_MIN), SPEED_MIN);
    assert_eq!(clamp_playback_speed(SPEED_MAX), SPEED_MAX);
    assert_eq!(clamp_playback_speed(SPEED_DEFAULT), SPEED_DEFAULT);

    assert_eq!(snap_playback_speed(-0.0), SPEED_MIN);
    assert_eq!(snap_playback_speed(subnormal), SPEED_MIN);
    assert_eq!(snap_playback_speed(0.24), SPEED_MIN);
    assert_eq!(snap_playback_speed(0.27), 0.25);
    assert_eq!(snap_playback_speed(0.275), 0.3);
    assert_eq!(snap_playback_speed(0.28), 0.3);
    assert_eq!(snap_playback_speed(1.02), 1.0);
    assert_eq!(snap_playback_speed(1.025), 1.05);
    assert_eq!(snap_playback_speed(1.03), 1.05);
    assert_eq!(snap_playback_speed(1.97), 1.95);
    assert_eq!(snap_playback_speed(1.98), SPEED_MAX);
    assert_eq!(snap_playback_speed(2.01), SPEED_MAX);

    for step in 5_u32..=40 {
        let exact = f64::from(step) / 20.0;
        let snapped = snap_playback_speed(exact);
        assert!(snapped.is_finite());
        assert!((SPEED_MIN..=SPEED_MAX).contains(&snapped));
        assert!((snapped - exact).abs() < 1e-12);
    }

    // Idempotence across out-of-range and fine-grained inputs.
    for raw in (-10..=250).map(|i| f64::from(i) / 100.0) {
        let clamped = clamp_playback_speed(raw);
        assert_eq!(clamp_playback_speed(clamped), clamped);
        let snapped = snap_playback_speed(raw);
        assert_eq!(snap_playback_speed(snapped), snapped);
        assert!(snapped.is_finite() && snapped.is_sign_positive());
    }
}

#[test]
fn audio_volume_clamps_and_rejects_non_finite_values() {
    assert_eq!(clamp_audio_volume(f64::NAN), 0);
    assert_eq!(clamp_audio_volume(f64::INFINITY), 0);
    assert_eq!(clamp_audio_volume(f64::NEG_INFINITY), 0);
    assert_eq!(clamp_audio_volume(-12.4), 0);
    assert_eq!(clamp_audio_volume(142.8), 100);
    assert_eq!(clamp_audio_volume(47.6), 48);
}

#[test]
fn audio_volume_handles_subnormals_negative_zero_and_rounding_boundaries() {
    let qnan = f64::from_bits(0x7ff8_0000_0000_0001);
    let neg_qnan = f64::from_bits(0xfff8_0000_0000_0000);
    let subnormal = f64::MIN_POSITIVE / 2.0;

    for non_finite in [f64::NAN, -f64::NAN, qnan, neg_qnan, f64::INFINITY, f64::NEG_INFINITY] {
        assert_eq!(clamp_audio_volume(non_finite), 0);
    }

    assert_eq!(clamp_audio_volume(-0.0), 0);
    assert_eq!(clamp_audio_volume(-0.49), 0);
    assert_eq!(clamp_audio_volume(0.0), 0);
    assert_eq!(clamp_audio_volume(-f64::MIN_POSITIVE), 0);
    assert_eq!(clamp_audio_volume(subnormal), 0);
    assert_eq!(clamp_audio_volume(f64::MIN_POSITIVE), 0);
    assert_eq!(clamp_audio_volume(0.5 - 1e-12), 0);
    assert_eq!(clamp_audio_volume(0.5), 1);
    assert_eq!(clamp_audio_volume(0.5 + 1e-12), 1);
    assert_eq!(clamp_audio_volume(99.5 - 1e-12), 99);
    assert_eq!(clamp_audio_volume(99.5), 100);
    assert_eq!(clamp_audio_volume(100.0), 100);
    assert_eq!(clamp_audio_volume(100.0 + 1e-12), 100);
    assert_eq!(clamp_audio_volume(100.4), 100);
    assert_eq!(clamp_audio_volume(-1e300), 0);
    assert_eq!(clamp_audio_volume(1e300), 100);
    assert_eq!(clamp_audio_volume(f64::MIN), 0);
    assert_eq!(clamp_audio_volume(f64::MAX), 100);

    let mut prev = 0_u8;
    for i in -20_i32..=120 {
        let cur = clamp_audio_volume(f64::from(i));
        assert!(cur >= prev);
        assert!(cur <= 100);
        prev = cur;
    }
}

#[test]
fn layer_name_maps_bottom_toggle_to_expected_strings() {
    assert_eq!(layer_name_from_bottom(true), "bottom");
    assert_eq!(layer_name_from_bottom(false), "background");
}

#[test]
fn scene_slider_bounds_covers_non_finite_overflow_and_precision_edge_cases() {
    let finite_max_only = sanitize_scene_slider_bounds(f64::NAN, 5.0, 0.0, f64::INFINITY, 2);
    assert!((finite_max_only.min - 4.99).abs() < 1e-12);
    assert_eq!(finite_max_only.max, 5.0);
    assert!((finite_max_only.adj_max - 5.0).abs() < 1e-12);
    assert!((finite_max_only.step - 0.01).abs() < 1e-12);
    assert!((finite_max_only.default - 4.99).abs() < 1e-12);

    let all_non_finite =
        sanitize_scene_slider_bounds(f64::NEG_INFINITY, f64::NAN, f64::NAN, f64::NAN, 0);
    assert_eq!(all_non_finite.min, 0.0);
    assert_eq!(all_non_finite.max, 1.0);
    assert_eq!(all_non_finite.adj_max, 1.0);
    assert_eq!(all_non_finite.step, 1.0);
    assert_eq!(all_non_finite.default, 0.0);

    // Inverted bounds swap cleanly and clamp default into `[lo, hi]`.
    let inverted = sanitize_scene_slider_bounds(10.0, 2.0, -0.5, 25.0, 1);
    assert_eq!(inverted.min, 2.0);
    assert_eq!(inverted.max, 10.0);
    assert_eq!(inverted.adj_max, 10.0);
    assert!((inverted.step - 0.1).abs() < 1e-12);
    assert_eq!(inverted.default, 10.0);

    // `precision` is capped at 4 even for `usize::MAX`, avoiding overflow in `powi`.
    let precision_capped =
        sanitize_scene_slider_bounds(2.0, f64::NEG_INFINITY, f64::INFINITY, 10.0, usize::MAX);
    assert_eq!(precision_capped.min, 2.0);
    assert!((precision_capped.max - 2.0001).abs() < 1e-12);
    assert!((precision_capped.step - 0.0001).abs() < 1e-12);
    assert!((precision_capped.default - 2.0001).abs() < 1e-12);

    let degenerate = sanitize_scene_slider_bounds(0.0, 0.0, -0.0, -5.0, 3);
    assert_eq!(degenerate.min, 0.0);
    assert_eq!(degenerate.max, 0.0);
    assert!((degenerate.adj_max - 0.001).abs() < 1e-12);
    assert!((degenerate.step - 0.001).abs() < 1e-12);
    assert_eq!(degenerate.default, 0.0);

    // Extreme finite inputs stay finite without overflowing `min + safe_step` / `max - safe_step`.
    let overflow_hi = sanitize_scene_slider_bounds(f64::MAX, f64::NAN, f64::MAX, 0.0, 0);
    assert!(overflow_hi.min.is_finite() && overflow_hi.max.is_finite());
    assert!(overflow_hi.adj_max.is_finite() && overflow_hi.default.is_finite());
    assert_eq!(overflow_hi.max, f64::MAX);
    assert_eq!(overflow_hi.adj_max, f64::MAX);
    let overflow_lo = sanitize_scene_slider_bounds(f64::NAN, -f64::MAX, f64::MAX, 0.0, 0);
    assert!(overflow_lo.min.is_finite() && overflow_lo.max.is_finite());
    assert!(overflow_lo.adj_max.is_finite() && overflow_lo.default.is_finite());
    assert_eq!(overflow_lo.min, -f64::MAX);
    assert_eq!(overflow_lo.adj_max, 0.0);

    // At large magnitude (`1e20`), `lo + safe_step == lo` in f64; `adj_max` advances by 1 ULP.
    let ulp_flat = sanitize_scene_slider_bounds(1e20, 1e20, 0.01, 1e20, 2);
    assert!(ulp_flat.adj_max.is_finite() && ulp_flat.adj_max > ulp_flat.min);
    assert_eq!(ulp_flat.adj_max, 1e20_f64.next_up());

    let vals = [f64::NAN, f64::INFINITY, f64::NEG_INFINITY, -2.0, -0.0, 0.0, 2.0];
    for lo in vals {
        for hi in vals {
            let b = sanitize_scene_slider_bounds(lo, hi, f64::NAN, lo, 2);
            assert!(b.min.is_finite() && b.max.is_finite() && b.adj_max.is_finite());
            assert!(b.step.is_finite() && b.step > 0.0);
            assert!(b.default.is_finite());
            assert!(b.min <= b.max);
            assert!(b.adj_max >= b.min + b.step);
            assert!((b.min..=b.max).contains(&b.default));
        }
    }
}

#[test]
fn scene_slider_value_and_formatting_handle_negative_zero_saturation_and_extremes() {
    assert_eq!(clamp_scene_slider_value(0.5, f64::NAN, f64::INFINITY, 0.25), 0.5);
    assert_eq!(clamp_scene_slider_value(f64::NAN, f64::NAN, f64::INFINITY, 9.0), 1.0);
    assert_eq!(clamp_scene_slider_value(f64::NEG_INFINITY, 10.0, 5.0, 7.5), 7.5);
    assert_eq!(clamp_scene_slider_value(12.0, 10.0, 5.0, 7.5), 10.0);
    assert_eq!(clamp_scene_slider_value(-3.0, 10.0, 5.0, 7.5), 5.0);
    assert_eq!(clamp_scene_slider_value(f64::INFINITY, 10.0, 5.0, f64::NEG_INFINITY), 5.0);
    assert_eq!(clamp_scene_slider_value(f64::NAN, 0.0, f64::NAN, -5.0), 0.0);
    assert_eq!(
        clamp_scene_slider_value(f64::MIN, -10.0, 10.0, f64::NAN),
        -10.0
    );
    assert_eq!(
        clamp_scene_slider_value(f64::MAX, -10.0, 10.0, f64::NAN),
        10.0
    );
    assert_eq!(
        clamp_scene_slider_value(f64::NAN, f64::NAN, f64::NAN, f64::NAN),
        0.0
    );

    assert_eq!(format_scene_slider_value(f64::NEG_INFINITY, 3), "0");
    assert_eq!(format_scene_slider_value(f64::INFINITY, 0), "0");
    assert_eq!(format_scene_slider_value(f64::NAN, 2), "0");
    assert_eq!(format_scene_slider_value(-f64::NAN, 0), "0");
    assert_eq!(format_scene_slider_value(-0.0, 0), "0");
    assert_eq!(format_scene_slider_value(-0.0, 2), "0");
    assert_eq!(format_scene_slider_value(-0.001, 2), "0");
    assert_eq!(format_scene_slider_value(10.0, 2), "10");
    assert_eq!(format_scene_slider_value(2.000, 3), "2");
    assert_eq!(format_scene_slider_value(-1.250, 3), "-1.25");
    assert_eq!(format_scene_slider_value(3.7, 0), "4");
    assert_eq!(format_scene_slider_value(-0.4, 0), "0");

    // `precision == 0` formats large magnitudes via `{:.0}` without `as i64` saturation.
    let pos_huge = format_scene_slider_value(1e25, 0);
    let neg_huge = format_scene_slider_value(-1e25, 0);
    assert_eq!(pos_huge, format!("{:.0}", 1e25_f64.round()));
    assert_eq!(neg_huge, format!("{:.0}", (-1e25_f64).round()));
    assert_ne!(pos_huge, i64::MAX.to_string());
    assert_ne!(neg_huge, i64::MIN.to_string());

    assert_eq!(format_signed_percent(i32::MIN), format!("{}%", i32::MIN));
    assert_eq!(format_signed_percent(-100), "-100%");
    assert_eq!(format_signed_percent(-1), "-1%");
    assert_eq!(format_signed_percent(0), "0%");
    assert_eq!(format_signed_percent(1), "+1%");
    assert_eq!(format_signed_percent(i32::MAX), format!("+{}%", i32::MAX));
}

#[test]
fn lwe_rgb_tuple_handles_all_17_bidi_65_controls_and_18_unicode_ws() {
    for ws in NON_CONTROL_UNICODE_WS {
        assert!(ws.is_whitespace() && !ws.is_control(), "U+{:04X}", u32::from(ws));
        let hex_wrapped = format!("{ws}#FF8000{ws}");
        let (r, g, b) = parse_lwe_rgb_tuple_strict(&hex_wrapped)
            .unwrap_or_else(|| panic!("hex ws U+{:04X} rejected", u32::from(ws)));
        assert!((r - 1.0).abs() < 1e-12);
        assert!((g - 128.0 / 255.0).abs() < 1e-12);
        assert!(b.abs() < 1e-12);

        let tuple_wrapped = format!("{ws}1.0{ws}0.0{ws}0.5{ws}");
        assert_eq!(
            parse_lwe_rgb_tuple_strict(&tuple_wrapped),
            Some((1.0, 0.0, 0.5)),
            "tuple ws U+{:04X}",
            u32::from(ws)
        );
    }

    for ch in ALL_17_BIDI {
        for bad in [
            format!("{ch}#ff0000"),
            format!("#ff0000{ch}"),
            format!("#ff00{ch}0"),
            format!("{ch}1 0 0"),
            format!("1{ch}0 0"),
            format!("1 0{ch} 0"),
            format!("1 0 0{ch}"),
        ] {
            assert_eq!(
                parse_lwe_rgb_tuple_strict(&bad),
                None,
                "bidi U+{:04X} accepted in {bad:?}",
                u32::from(ch)
            );
            assert_eq!(parse_lwe_rgb_tuple(&bad), (0.5, 0.6, 0.8));
        }
    }

    let mut ctrl_count = 0_usize;
    for ch in c0_c1_controls() {
        ctrl_count += 1;
        let is_ws = ch.is_whitespace();
        let hex_wrapped = format!("{ch}#00ff00{ch}");
        let tuple_sep = format!("1{ch}0{ch}0");
        if is_ws {
            assert_eq!(
                parse_lwe_rgb_tuple_strict(&hex_wrapped),
                Some((0.0, 1.0, 0.0)),
                "ws ctrl U+{:04X}",
                u32::from(ch)
            );
            assert_eq!(
                parse_lwe_rgb_tuple_strict(&tuple_sep),
                Some((1.0, 0.0, 0.0)),
                "ws ctrl sep U+{:04X}",
                u32::from(ch)
            );
        } else {
            assert_eq!(parse_lwe_rgb_tuple_strict(&hex_wrapped), None, "ctrl U+{:04X}", u32::from(ch));
            assert_eq!(parse_lwe_rgb_tuple_strict(&tuple_sep), None, "ctrl sep U+{:04X}", u32::from(ch));
        }
        assert_eq!(
            parse_lwe_rgb_tuple_strict(&format!("#00{ch}f00")),
            None,
            "ctrl inside hex U+{:04X}",
            u32::from(ch)
        );
    }
    assert_eq!(ctrl_count, 65);
}

#[test]
fn lwe_rgb_tuple_parsing_covers_scale_boundaries_scientific_and_malformed_inputs() {
    assert_eq!(parse_lwe_rgb_tuple_strict("#000000"), Some((0.0, 0.0, 0.0)));
    assert_eq!(parse_lwe_rgb_tuple_strict("#ffffff"), Some((1.0, 1.0, 1.0)));
    let (r, g, b) = parse_lwe_rgb_tuple_strict("  #Ff8000  ").expect("valid mixed-case hex");
    assert!((r - 1.0).abs() < 1e-12);
    assert!((g - 128.0 / 255.0).abs() < 1e-12);
    assert!(b.abs() < 1e-12);

    assert_eq!(parse_lwe_rgb_tuple_strict("1.0, 0.0, 1.0"), Some((1.0, 0.0, 1.0)));
    assert_eq!(parse_lwe_rgb_tuple_strict("1.0, 1.0, 1.0"), Some((1.0, 1.0, 1.0)));
    assert_eq!(parse_lwe_rgb_tuple_strict("255, 255, 255"), Some((1.0, 1.0, 1.0)));
    assert_eq!(parse_lwe_rgb_tuple_strict("0, 0, 0"), Some((0.0, 0.0, 0.0)));
    assert_eq!(parse_lwe_rgb_tuple_strict("+0.25 +0.5 +0.75"), Some((0.25, 0.5, 0.75)));
    assert_eq!(parse_lwe_rgb_tuple_strict(",,0.1,,,0.2,,0.3,,"), Some((0.1, 0.2, 0.3)));
    assert_eq!(parse_lwe_rgb_tuple_strict("1e-2 2e-2 3e-2"), Some((0.01, 0.02, 0.03)));

    // Reject near-unit fractional typos and ambiguous mixed-scale tuples instead of `/ 255.0`.
    assert_eq!(parse_lwe_rgb_tuple_strict("1.0001 0 0"), None);
    assert_eq!(parse_lwe_rgb_tuple_strict("1.5 0 0"), None);
    assert_eq!(parse_lwe_rgb_tuple_strict("0.5, 0.5, 2"), None);
    assert_eq!(parse_lwe_rgb_tuple_strict("0.5, 128, 255"), None);

    // Negative zero is accepted and normalized to canonical `+0.0`.
    let (zr, zg, zb) = parse_lwe_rgb_tuple_strict("-0.0 0.0 0.0").unwrap();
    assert_eq!(zr.to_bits(), 0.0_f64.to_bits());
    assert_eq!((zg.to_bits(), zb.to_bits()), (0.0_f64.to_bits(), 0.0_f64.to_bits()));
    let (zr2, _, _) = parse_lwe_rgb_tuple_strict("-0.0 255 0").unwrap();
    assert_eq!(zr2.to_bits(), 0.0_f64.to_bits());

    for bad in [
        "",
        "   ",
        "#",
        "#1",
        "#12",
        "#fff",
        "#1234",
        "#12345",
        "#1234567",
        "#12345678",
        "##112233",
        "#12345g",
        "#GG0000",
        "#11 223",
        "NaN 0.5 0.5",
        "-NaN 0.5 0.5",
        "inf 0 0",
        "infinity 0 0",
        "+inf 0 0",
        "-inf 0 0",
        "0x10 0 0",
        "-0.1 0.5 0.5",
        "-1e-300 0 0",
        "255.0001 0 0",
        "256 0 0",
        "0.5 0.5",
        "0.5 0.5 0.5 0.5",
        "0.5, bad, 0.5",
    ] {
        assert_eq!(parse_lwe_rgb_tuple_strict(bad), None, "expected None for {bad:?}");
        assert_eq!(parse_lwe_rgb_tuple(bad), (0.5, 0.6, 0.8), "fallback mismatch for {bad:?}");
    }
}

#[test]
fn scene_layer_badge_and_preview_notice_cover_all_locale_and_toggle_states() {
    assert_eq!(
        format_scene_layer_badge(true, true, UiLocale::ZhCn),
        "底部交互层 · X-Ray 鼠标可用"
    );
    assert_eq!(
        format_scene_layer_badge(true, false, UiLocale::ZhCn),
        "底部交互层 · 鼠标交互已关闭"
    );
    assert_eq!(
        format_scene_layer_badge(false, true, UiLocale::ZhCn),
        "背景概览层 · 不接收桌面鼠标"
    );
    assert_eq!(
        format_scene_layer_badge(false, false, UiLocale::ZhCn),
        "背景概览层 · 不接收桌面鼠标"
    );
    assert_eq!(
        format_scene_layer_badge(true, true, UiLocale::EnUs),
        "Bottom Layer · X-Ray Active"
    );
    assert_eq!(
        format_scene_layer_badge(true, false, UiLocale::EnUs),
        "Bottom Layer · Mouse Disabled"
    );
    assert_eq!(
        format_scene_layer_badge(false, true, UiLocale::EnUs),
        "Background Layer · No Pointer"
    );
    assert_eq!(
        format_scene_layer_badge(false, false, UiLocale::EnUs),
        "Background Layer · No Pointer"
    );

    for loc in UiLocale::ALL {
        for is_bottom in [false, true] {
            for mouse_on in [false, true] {
                let badge = format_scene_layer_badge(is_bottom, mouse_on, loc);
                assert!(!badge.is_empty());
                assert_eq!(validate_single_language_copy(loc, badge), Ok(()));
            }
        }
        let notice = scene_preview_fallback_notice(loc);
        assert!(!notice.is_empty());
        assert_eq!(validate_single_language_copy(loc, notice), Ok(()));
    }
    assert_ne!(
        scene_preview_fallback_notice(UiLocale::ZhCn),
        scene_preview_fallback_notice(UiLocale::EnUs)
    );
}
