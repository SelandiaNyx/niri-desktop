//! Unit tests verifying `InputSettingsKdl` round-trip field preservation, XKB dropdown layout
//! preservation, and strict single-language copy purity.

use niridesk_design::validate_single_language_copy;
use niridesk_ipc::UiLocale;
use niridesk_sys::{InputBusType, InputDeviceCategory, InputSettingsKdl};

use super::helpers::{
    XKB_CODES, build_xkb_options, format_input_count_badge, input_bus_label, input_category_copy,
    parse_xkb_option,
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
