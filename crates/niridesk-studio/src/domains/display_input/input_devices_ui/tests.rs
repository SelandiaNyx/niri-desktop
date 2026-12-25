//! Unit tests verifying `InputSettingsKdl` round-trip field preservation, XKB dropdown layout
//! preservation, and strict single-language copy purity.

use niridesk_design::validate_single_language_copy;
use niridesk_ipc::UiLocale;
use niridesk_sys::{InputBusType, InputDeviceCategory, InputSettingsKdl};

use super::helpers::{
    ACCEL_SPEED_DEFAULT, ACCEL_SPEED_MAX, ACCEL_SPEED_MIN, REPEAT_DELAY_DEFAULT_MS,
    REPEAT_DELAY_MAX_MS, REPEAT_DELAY_MIN_MS, REPEAT_RATE_DEFAULT, REPEAT_RATE_MAX,
    REPEAT_RATE_MIN, XKB_CODES, build_xkb_options, clamp_accel_speed, clamp_repeat_delay,
    clamp_repeat_rate, format_input_count_badge, input_bus_label, input_category_copy,
    parse_xkb_option, snap_accel_speed,
};

#[test]
fn input_settings_preserve_advanced_touchpad_and_cursor_fields() {
    let src = r#"
input {
    keyboard {
        xkb { layout "us"; }
        repeat-delay 300
        repeat-rate 35
    }
    touchpad {
        tap
        tap-button-map "left-right-middle"
        dwt
        natural-scroll
    }
    cursor {
        hide-after-inactive-ms 3000
    }
    warp-mouse-to-focus mode="center-xy"
}
"#;
    let mut parsed = InputSettingsKdl::parse_kdl(src);
    assert_eq!(
        parsed.touchpad_tap_button_map.as_deref(),
        Some("left-right-middle")
    );
    assert_eq!(parsed.cursor_hide_after_inactive_ms, Some(3000));
    assert_eq!(parsed.warp_mouse_to_focus.as_deref(), Some("center-xy"));

    parsed.repeat_delay_ms = 240;
    parsed.mouse_accel_speed = 0.25;
    let rendered = parsed.render_kdl().expect("render valid input.kdl");
    let reparsed = InputSettingsKdl::parse_kdl(&rendered);
    assert_eq!(reparsed.repeat_delay_ms, 240);
    assert_eq!(
        reparsed.touchpad_tap_button_map.as_deref(),
        Some("left-right-middle")
    );
    assert_eq!(reparsed.cursor_hide_after_inactive_ms, Some(3000));
    assert_eq!(reparsed.warp_mouse_to_focus.as_deref(), Some("center-xy"));
}

#[test]
fn input_inspector_and_fcitx5_copy_pass_single_language_validation() {
    for loc in UiLocale::ALL {
        for cat in [
            InputDeviceCategory::Keyboard,
            InputDeviceCategory::Mouse,
            InputDeviceCategory::Touchpad,
            InputDeviceCategory::Gamepad,
            InputDeviceCategory::Tablet,
        ] {
            let (lbl, _icon) = input_category_copy(cat, loc);
            assert_eq!(validate_single_language_copy(loc, lbl), Ok(()));
        }
        for bus in [
            InputBusType::Usb,
            InputBusType::Bluetooth,
            InputBusType::Ps2,
            InputBusType::I2c,
            InputBusType::Virtual,
            InputBusType::Other(0x001c),
        ] {
            let lbl = input_bus_label(bus, loc);
            assert_eq!(validate_single_language_copy(loc, lbl), Ok(()));
        }
        for count in [0, 1, 3] {
            let (_k, txt) = format_input_count_badge(count, loc);
            assert_eq!(validate_single_language_copy(loc, &txt), Ok(()));
        }
    }
}

#[test]
fn xkb_options_preserve_arbitrary_non_listed_layouts_and_variants() {
    let (codes, labels, sel) = build_xkb_options("fr", "", UiLocale::ZhCn);
    assert_eq!(sel, 0);
    assert_eq!(codes[0], "fr");
    assert_eq!(labels[0], "fr");
    assert_eq!(parse_xkb_option(&codes[0]), ("fr".into(), String::new()));

    let (codes_v, _labels_v, sel_v) = build_xkb_options("us", "dvorak", UiLocale::EnUs);
    assert_eq!(sel_v, 0);
    assert_eq!(codes_v[0], "us(dvorak)");
    assert_eq!(
        parse_xkb_option(&codes_v[0]),
        ("us".into(), "dvorak".into())
    );

    let (codes_multi, _, sel_m) = build_xkb_options("us,cn", "", UiLocale::EnUs);
    assert_eq!(sel_m, 0);
    assert_eq!(codes_multi[0], "us,cn");

    let (codes_std, _, sel_std) = build_xkb_options("us", "intl", UiLocale::EnUs);
    assert_eq!(codes_std.len(), XKB_CODES.len());
    assert_eq!(codes_std[sel_std], "us(intl)");
}

#[test]
fn clamp_accel_speed_guards_non_finite_and_bounds() {
    let pos_zero_bits = ACCEL_SPEED_DEFAULT.to_bits();
    assert_eq!(clamp_accel_speed(f64::NAN).to_bits(), pos_zero_bits);
    assert_eq!(clamp_accel_speed(f64::INFINITY).to_bits(), pos_zero_bits);
    assert_eq!(clamp_accel_speed(f64::NEG_INFINITY).to_bits(), pos_zero_bits);
    assert_eq!(clamp_accel_speed(-0.0).to_bits(), pos_zero_bits);

    assert_eq!(clamp_accel_speed(-2.5), ACCEL_SPEED_MIN);
    assert_eq!(clamp_accel_speed(3.7), ACCEL_SPEED_MAX);
    assert_eq!(clamp_accel_speed(-0.75), -0.75);
    assert_eq!(clamp_accel_speed(0.23), 0.23);
    assert_eq!(clamp_accel_speed(0.35), 0.35);
}

#[test]
fn snap_accel_speed_snaps_to_005_and_guards_non_finite() {
    let pos_zero_bits = ACCEL_SPEED_DEFAULT.to_bits();
    assert_eq!(snap_accel_speed(f64::NAN).to_bits(), pos_zero_bits);
    assert_eq!(snap_accel_speed(f64::INFINITY).to_bits(), pos_zero_bits);
    assert_eq!(snap_accel_speed(f64::NEG_INFINITY).to_bits(), pos_zero_bits);
    assert_eq!(snap_accel_speed(-0.01).to_bits(), pos_zero_bits);

    assert_eq!(snap_accel_speed(0.23), 0.25);
    assert_eq!(snap_accel_speed(-0.27), -0.25);
    assert_eq!(snap_accel_speed(1.9), ACCEL_SPEED_MAX);
    assert_eq!(snap_accel_speed(-1.9), ACCEL_SPEED_MIN);
}

#[test]
fn clamp_repeat_delay_guards_non_finite_and_bounds() {
    assert_eq!(clamp_repeat_delay(f64::NAN), REPEAT_DELAY_DEFAULT_MS);
    assert_eq!(clamp_repeat_delay(f64::INFINITY), REPEAT_DELAY_DEFAULT_MS);
    assert_eq!(
        clamp_repeat_delay(f64::NEG_INFINITY),
        REPEAT_DELAY_DEFAULT_MS
    );

    assert_eq!(clamp_repeat_delay(-500.0), REPEAT_DELAY_MIN_MS);
    assert_eq!(clamp_repeat_delay(0.0), REPEAT_DELAY_MIN_MS);
    assert_eq!(clamp_repeat_delay(149.4), REPEAT_DELAY_MIN_MS);
    assert_eq!(clamp_repeat_delay(800.6), REPEAT_DELAY_MAX_MS);
    assert_eq!(clamp_repeat_delay(10_000.0), REPEAT_DELAY_MAX_MS);
    assert_eq!(clamp_repeat_delay(274.4), 274);
    assert_eq!(clamp_repeat_delay(274.6), 275);
}

#[test]
fn clamp_repeat_rate_guards_non_finite_and_bounds() {
    assert_eq!(clamp_repeat_rate(f64::NAN), REPEAT_RATE_DEFAULT);
    assert_eq!(clamp_repeat_rate(f64::INFINITY), REPEAT_RATE_DEFAULT);
    assert_eq!(clamp_repeat_rate(f64::NEG_INFINITY), REPEAT_RATE_DEFAULT);

    assert_eq!(clamp_repeat_rate(-50.0), REPEAT_RATE_MIN);
    assert_eq!(clamp_repeat_rate(0.0), REPEAT_RATE_MIN);
    assert_eq!(clamp_repeat_rate(14.4), REPEAT_RATE_MIN);
    assert_eq!(clamp_repeat_rate(80.6), REPEAT_RATE_MAX);
    assert_eq!(clamp_repeat_rate(500.0), REPEAT_RATE_MAX);
    assert_eq!(clamp_repeat_rate(39.4), 39);
    assert_eq!(clamp_repeat_rate(39.6), 40);
}

#[test]
fn clamped_slider_values_match_input_settings_kdl_defaults() {
    let def = InputSettingsKdl::default();
    assert_eq!(clamp_accel_speed(def.mouse_accel_speed), ACCEL_SPEED_DEFAULT);
    assert_eq!(
        clamp_accel_speed(def.touchpad_accel_speed),
        ACCEL_SPEED_DEFAULT
    );
    assert_eq!(
        clamp_repeat_delay(f64::from(def.repeat_delay_ms)),
        REPEAT_DELAY_DEFAULT_MS
    );
    assert_eq!(clamp_repeat_rate(f64::from(def.repeat_rate)), REPEAT_RATE_DEFAULT);
}

#[test]
fn clamped_slider_values_round_trip_through_input_settings_kdl() {
    let cfg = InputSettingsKdl {
        mouse_accel_speed: snap_accel_speed(f64::NAN),
        touchpad_accel_speed: snap_accel_speed(5.0),
        repeat_delay_ms: clamp_repeat_delay(f64::NEG_INFINITY),
        repeat_rate: clamp_repeat_rate(f64::INFINITY),
        ..InputSettingsKdl::default()
    };
    let rendered = cfg.render_kdl().expect("render clamped input.kdl");
    let reparsed = InputSettingsKdl::parse_kdl(&rendered);
    assert_eq!(reparsed.mouse_accel_speed, ACCEL_SPEED_DEFAULT);
    assert_eq!(reparsed.touchpad_accel_speed, ACCEL_SPEED_MAX);
    assert_eq!(reparsed.repeat_delay_ms, REPEAT_DELAY_DEFAULT_MS);
    assert_eq!(reparsed.repeat_rate, REPEAT_RATE_DEFAULT);
}
