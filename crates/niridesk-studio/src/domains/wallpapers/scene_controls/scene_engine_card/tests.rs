//! Pure unit tests for `scene_engine_card` finite clamping, snapping, layer mapping, and sibling
//! `scene_controls::helpers` slider/color edge cases.
//!
//! - **What this file owns**: Verifying edge cases (`NaN`, `±inf`, `-0.0`, subnormals, out-of-range
//!   bounds, rounding, malformed RGB strings, and locale/toggle badge states) without requiring a
//!   GTK display server or live daemon IPC socket.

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
    let subnormal = f64::MIN_POSITIVE / 2.0;

    for non_finite in [f64::NAN, -f64::NAN, qnan, f64::INFINITY, f64::NEG_INFINITY] {
        assert_eq!(clamp_playback_speed(non_finite), SPEED_DEFAULT);
        assert_eq!(snap_playback_speed(non_finite), SPEED_DEFAULT);
    }

    assert_eq!(clamp_playback_speed(-0.0), SPEED_MIN);
    assert_eq!(clamp_playback_speed(0.0), SPEED_MIN);
    assert_eq!(clamp_playback_speed(f64::MIN_POSITIVE), SPEED_MIN);
    assert_eq!(clamp_playback_speed(subnormal), SPEED_MIN);
    assert_eq!(clamp_playback_speed(-f64::MAX), SPEED_MIN);
    assert_eq!(clamp_playback_speed(f64::MAX), SPEED_MAX);
    assert_eq!(clamp_playback_speed(SPEED_MIN), SPEED_MIN);
    assert_eq!(clamp_playback_speed(SPEED_MAX), SPEED_MAX);
    assert_eq!(clamp_playback_speed(SPEED_DEFAULT), SPEED_DEFAULT);

    assert_eq!(snap_playback_speed(-0.0), SPEED_MIN);
    assert_eq!(snap_playback_speed(subnormal), SPEED_MIN);
    assert_eq!(snap_playback_speed(0.24), SPEED_MIN);
    assert_eq!(snap_playback_speed(0.27), 0.25);
    assert_eq!(snap_playback_speed(0.28), 0.3);
    assert_eq!(snap_playback_speed(1.02), 1.0);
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
    let subnormal = f64::MIN_POSITIVE / 2.0;

    for non_finite in [f64::NAN, -f64::NAN, qnan, f64::INFINITY, f64::NEG_INFINITY] {
        assert_eq!(clamp_audio_volume(non_finite), 0);
    }

    assert_eq!(clamp_audio_volume(-0.0), 0);
    assert_eq!(clamp_audio_volume(-0.49), 0);
    assert_eq!(clamp_audio_volume(0.0), 0);
    assert_eq!(clamp_audio_volume(subnormal), 0);
    assert_eq!(clamp_audio_volume(f64::MIN_POSITIVE), 0);
    assert_eq!(clamp_audio_volume(0.49), 0);
    assert_eq!(clamp_audio_volume(0.5), 1);
    assert_eq!(clamp_audio_volume(99.49), 99);
    assert_eq!(clamp_audio_volume(99.5), 100);
    assert_eq!(clamp_audio_volume(100.0), 100);
    assert_eq!(clamp_audio_volume(100.4), 100);
    assert_eq!(clamp_audio_volume(f64::MIN), 0);
    assert_eq!(clamp_audio_volume(f64::MAX), 100);
}

#[test]
fn layer_name_maps_bottom_toggle_to_expected_strings() {
    assert_eq!(layer_name_from_bottom(true), "bottom");
    assert_eq!(layer_name_from_bottom(false), "background");
}

#[test]
fn scene_slider_bounds_covers_non_finite_and_precision_edge_cases() {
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

    let precision_capped = sanitize_scene_slider_bounds(2.0, f64::NEG_INFINITY, f64::INFINITY, 10.0, 9);
    assert_eq!(precision_capped.min, 2.0);
    assert!((precision_capped.max - 2.0001).abs() < 1e-12);
    assert!((precision_capped.step - 0.0001).abs() < 1e-12);
    assert!((precision_capped.default - 2.0001).abs() < 1e-12);

    let degenerate = sanitize_scene_slider_bounds(0.0, 0.0, -1.0, -5.0, 3);
    assert_eq!(degenerate.min, 0.0);
    assert_eq!(degenerate.max, 0.0);
    assert!((degenerate.adj_max - 0.001).abs() < 1e-12);
    assert!((degenerate.step - 0.001).abs() < 1e-12);
    assert_eq!(degenerate.default, 0.0);

    let vals = [f64::NAN, f64::INFINITY, f64::NEG_INFINITY, -2.0, 0.0, 2.0];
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
fn scene_slider_value_and_formatting_handle_negative_zero_and_non_finite_bounds() {
    assert_eq!(clamp_scene_slider_value(0.5, f64::NAN, f64::INFINITY, 0.25), 0.5);
    assert_eq!(clamp_scene_slider_value(f64::NAN, f64::NAN, f64::INFINITY, 9.0), 1.0);
    assert_eq!(clamp_scene_slider_value(f64::NEG_INFINITY, 10.0, 5.0, 7.5), 7.5);
    assert_eq!(clamp_scene_slider_value(12.0, 10.0, 5.0, 7.5), 10.0);
    assert_eq!(clamp_scene_slider_value(-3.0, 10.0, 5.0, 7.5), 5.0);
    assert_eq!(clamp_scene_slider_value(f64::INFINITY, 10.0, 5.0, f64::NEG_INFINITY), 5.0);
    assert_eq!(clamp_scene_slider_value(f64::NAN, 0.0, f64::NAN, -5.0), 0.0);

    assert_eq!(format_scene_slider_value(f64::NEG_INFINITY, 3), "0");
    assert_eq!(format_scene_slider_value(f64::NAN, 2), "0");
    assert_eq!(format_scene_slider_value(-0.0, 0), "0");
    assert_eq!(format_scene_slider_value(-0.0, 2), "0");
    assert_eq!(format_scene_slider_value(-0.001, 2), "0");
    assert_eq!(format_scene_slider_value(2.000, 3), "2");
    assert_eq!(format_scene_slider_value(-1.250, 3), "-1.25");
    assert_eq!(format_scene_slider_value(3.7, 0), "4");

    assert_eq!(format_signed_percent(0), "0%");
    assert_eq!(format_signed_percent(-100), "-100%");
    assert_eq!(format_signed_percent(1), "+1%");
}

#[test]
fn lwe_rgb_tuple_parsing_rejects_malformed_and_out_of_range_inputs() {
    assert_eq!(parse_lwe_rgb_tuple_strict("#000000"), Some((0.0, 0.0, 0.0)));
    let (r, g, b) = parse_lwe_rgb_tuple_strict("  #FF8000  ").expect("valid hex RGB");
    assert!((r - 1.0).abs() < 1e-12);
    assert!((g - 128.0 / 255.0).abs() < 1e-12);
    assert!(b.abs() < 1e-12);

    assert_eq!(parse_lwe_rgb_tuple_strict("1.0, 0.0, 1.0"), Some((1.0, 0.0, 1.0)));
    assert_eq!(parse_lwe_rgb_tuple_strict("0, 0, 0"), Some((0.0, 0.0, 0.0)));
    let (r2, g2, b2) = parse_lwe_rgb_tuple_strict("2 0 0").expect("0..255 tuple scaled down");
    assert!((r2 - 2.0 / 255.0).abs() < 1e-12);
    assert_eq!((g2, b2), (0.0, 0.0));

    for bad in [
        "",
        "   ",
        "#fff",
        "#12345678",
        "#12345g",
        "NaN 0.5 0.5",
        "inf 0 0",
        "-0.1 0.5 0.5",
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

    let zh = scene_preview_fallback_notice(UiLocale::ZhCn);
    let en = scene_preview_fallback_notice(UiLocale::EnUs);
    assert!(!zh.is_empty() && !en.is_empty() && zh != en);
}
