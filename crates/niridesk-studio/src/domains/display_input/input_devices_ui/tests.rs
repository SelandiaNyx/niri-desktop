//! Unit tests verifying `InputSettingsKdl` round-trip field preservation, XKB dropdown layout
//! preservation, slider clamping/snapping boundaries, exhaustive Unicode/Bidi/control sanitization,
//! and strict single-language copy purity.

use niridesk_design::validate_single_language_copy;
use niridesk_ipc::UiLocale;
use niridesk_sys::{InputBusType, InputDeviceCategory, InputDeviceInfo, InputSettingsKdl};

use crate::domains::BadgeKind;

use super::helpers::{
    ACCEL_SPEED_DEFAULT, ACCEL_SPEED_MAX, ACCEL_SPEED_MIN, INPUT_DEV_NODE_MAX_CHARS,
    INPUT_DEVICE_NAME_MAX_CHARS, REPEAT_DELAY_DEFAULT_MS, REPEAT_DELAY_MAX_MS, REPEAT_DELAY_MIN_MS,
    REPEAT_RATE_DEFAULT, REPEAT_RATE_MAX, REPEAT_RATE_MIN, XKB_CODES, build_xkb_options,
    clamp_accel_speed, clamp_repeat_delay, clamp_repeat_rate, format_input_count_badge,
    input_bus_label, input_category_copy, is_bidi_or_invisible_format, parse_xkb_option,
    sanitize_input_device_text, snap_accel_speed,
};

const ALL_17_BIDI_CHARS: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}',
    '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
    '\u{FEFF}',
];

/// All 18 non-control Unicode whitespace code points excluding ASCII space (`U+0020`).
const ALL_18_NON_CONTROL_UNICODE_WS: [char; 18] = [
    '\u{00A0}', '\u{1680}', '\u{2000}', '\u{2001}', '\u{2002}', '\u{2003}', '\u{2004}', '\u{2005}',
    '\u{2006}', '\u{2007}', '\u{2008}', '\u{2009}', '\u{200A}', '\u{2028}', '\u{2029}', '\u{202F}',
    '\u{205F}', '\u{3000}',
];

fn all_65_c0_c1_controls() -> Vec<char> {
    let mut out = Vec::with_capacity(65);
    for b in 0x00u8..=0x1Fu8 {
        out.push(char::from(b));
    }
    out.push(char::from(0x7Fu8));
    for b in 0x80u8..=0x9Fu8 {
        out.push(char::from(b));
    }
    assert_eq!(out.len(), 65);
    out
}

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
fn input_settings_parse_empty_and_malformed_kdl_gracefully() {
    let empty = InputSettingsKdl::parse_kdl("");
    let def = InputSettingsKdl::default();
    assert_eq!(empty.repeat_delay_ms, def.repeat_delay_ms);
    assert_eq!(empty.repeat_rate, def.repeat_rate);
    assert_eq!(empty.mouse_accel_speed, def.mouse_accel_speed);
    assert_eq!(empty.touchpad_accel_speed, def.touchpad_accel_speed);

    let malformed = "input { keyboard { repeat-delay \"not-a-num\" {{{ \n broken";
    let parsed = InputSettingsKdl::parse_kdl(malformed);
    assert_eq!(parsed.repeat_delay_ms, def.repeat_delay_ms);
    assert_eq!(parsed.repeat_rate, def.repeat_rate);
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
            let (lbl, icon) = input_category_copy(cat, loc);
            assert_eq!(validate_single_language_copy(loc, lbl), Ok(()));
            assert!(icon.ends_with("-symbolic"), "expected symbolic icon: {icon}");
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
        for count in [0, 1, 2, 3, usize::MAX] {
            let (kind, txt) = format_input_count_badge(count, loc);
            assert_eq!(validate_single_language_copy(loc, &txt), Ok(()));
            if count == 0 {
                assert_eq!(kind, BadgeKind::Neutral);
            } else {
                assert_eq!(kind, BadgeKind::Ok);
            }
        }
    }
}

#[test]
fn format_input_count_badge_handles_singular_plural_and_max_usize() {
    let (k0, en0) = format_input_count_badge(0, UiLocale::EnUs);
    assert_eq!((k0, en0.as_str()), (BadgeKind::Neutral, "No Devices"));
    let (k1, en1) = format_input_count_badge(1, UiLocale::EnUs);
    assert_eq!((k1, en1.as_str()), (BadgeKind::Ok, "1 Device"));
    let (k2, en2) = format_input_count_badge(2, UiLocale::EnUs);
    assert_eq!((k2, en2.as_str()), (BadgeKind::Ok, "2 Devices"));
    let (km, enm) = format_input_count_badge(usize::MAX, UiLocale::EnUs);
    assert_eq!(km, BadgeKind::Ok);
    assert_eq!(enm, format!("{} Devices", usize::MAX));

    let (zk0, zh0) = format_input_count_badge(0, UiLocale::ZhCn);
    assert_eq!((zk0, zh0.as_str()), (BadgeKind::Neutral, "未检测到输入设备"));
    let (zk1, zh1) = format_input_count_badge(1, UiLocale::ZhCn);
    assert_eq!((zk1, zh1.as_str()), (BadgeKind::Ok, "已识别 1 台设备"));
    let (zkm, zhm) = format_input_count_badge(usize::MAX, UiLocale::ZhCn);
    assert_eq!(zkm, BadgeKind::Ok);
    assert_eq!(zhm, format!("已识别 {} 台设备", usize::MAX));
}

#[test]
fn input_bus_label_other_covers_boundary_bus_ids() {
    for id in [0x0000, 0x0001, 0x001c, u16::MAX] {
        for loc in UiLocale::ALL {
            let lbl = input_bus_label(InputBusType::Other(id), loc);
            assert!(!lbl.is_empty());
            assert_eq!(validate_single_language_copy(loc, lbl), Ok(()));
        }
    }
    assert_eq!(input_bus_label(InputBusType::Usb, UiLocale::EnUs), "USB");
    assert_eq!(input_bus_label(InputBusType::Ps2, UiLocale::ZhCn), "PS/2");
    assert_eq!(input_bus_label(InputBusType::I2c, UiLocale::EnUs), "I2C");
}

#[test]
fn xkb_options_preserve_arbitrary_non_listed_layouts_and_variants() {
    let (codes, labels, sel) = build_xkb_options("fr", "", UiLocale::ZhCn);
    assert_eq!(sel, 0);
    assert_eq!(codes.len(), XKB_CODES.len() + 1);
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
fn xkb_options_handle_empty_whitespace_and_all_builtin_codes() {
    for loc in UiLocale::ALL {
        let (codes, labels, sel) = build_xkb_options("", "", loc);
        assert_eq!(codes.len(), XKB_CODES.len());
        assert_eq!(labels.len(), XKB_CODES.len());
        assert_eq!(sel, 0);
        assert_eq!(codes[sel], "us");
        for label in &labels {
            assert_eq!(validate_single_language_copy(loc, label), Ok(()));
        }

        // Empty layout with non-empty variant falls back to plain "us" (ignores orphan variant).
        let (codes_ov, _, sel_ov) = build_xkb_options("   ", "dvorak", loc);
        assert_eq!(codes_ov.len(), XKB_CODES.len());
        assert_eq!(sel_ov, 0);
        assert_eq!(codes_ov[sel_ov], "us");

        // Surrounding whitespace is trimmed before matching built-in codes.
        let (codes_ws, _, sel_ws) = build_xkb_options("  us  ", "  intl  ", loc);
        assert_eq!(codes_ws.len(), XKB_CODES.len());
        assert_eq!(codes_ws[sel_ws], "us(intl)");

        for (expected_idx, code) in XKB_CODES.iter().enumerate() {
            let (lay, var) = parse_xkb_option(code);
            let (c, _, s) = build_xkb_options(&lay, &var, loc);
            assert_eq!(c.len(), XKB_CODES.len());
            assert_eq!(s, expected_idx);
            assert_eq!(c[s], *code);
        }
    }
}

#[test]
fn parse_xkb_option_handles_malformed_and_edge_shapes() {
    assert_eq!(parse_xkb_option(""), (String::new(), String::new()));
    assert_eq!(parse_xkb_option("   "), (String::new(), String::new()));
    // NOTE: `parse_xkb_option` calls `strip_suffix(')')` before trimming `code`, so trailing
    // whitespace after `)` prevents variant extraction (returns whole trimmed string as layout).
    assert_eq!(
        parse_xkb_option(" us ( intl ) "),
        ("us ( intl )".into(), String::new())
    );
    assert_eq!(
        parse_xkb_option("us ( intl )"),
        ("us".into(), "intl".into())
    );
    assert_eq!(
        parse_xkb_option("us(intl"),
        ("us(intl".into(), String::new())
    );
    assert_eq!(
        parse_xkb_option("usintl)"),
        ("usintl)".into(), String::new())
    );
    assert_eq!(
        parse_xkb_option("us(intl)extra"),
        ("us(intl)extra".into(), String::new())
    );
    assert_eq!(parse_xkb_option("()"), (String::new(), String::new()));
    assert_eq!(parse_xkb_option("(dvorak)"), (String::new(), "dvorak".into()));
    assert_eq!(parse_xkb_option("us()"), ("us".into(), String::new()));
    assert_eq!(
        parse_xkb_option("us(a(b))"),
        ("us".into(), "a(b)".into())
    );
}

#[test]
fn clamp_accel_speed_guards_non_finite_and_bounds() {
    let pos_zero_bits = ACCEL_SPEED_DEFAULT.to_bits();
    assert_eq!(clamp_accel_speed(f64::NAN).to_bits(), pos_zero_bits);
    assert_eq!(clamp_accel_speed(f64::INFINITY).to_bits(), pos_zero_bits);
    assert_eq!(clamp_accel_speed(f64::NEG_INFINITY).to_bits(), pos_zero_bits);
    assert_eq!(clamp_accel_speed(-0.0).to_bits(), pos_zero_bits);
    assert_eq!(clamp_accel_speed(0.0).to_bits(), pos_zero_bits);

    assert_eq!(clamp_accel_speed(f64::MIN), ACCEL_SPEED_MIN);
    assert_eq!(clamp_accel_speed(f64::MAX), ACCEL_SPEED_MAX);
    assert_eq!(clamp_accel_speed(-2.5), ACCEL_SPEED_MIN);
    assert_eq!(clamp_accel_speed(3.7), ACCEL_SPEED_MAX);
    assert_eq!(clamp_accel_speed(ACCEL_SPEED_MIN), ACCEL_SPEED_MIN);
    assert_eq!(clamp_accel_speed(ACCEL_SPEED_MAX), ACCEL_SPEED_MAX);
    assert_eq!(clamp_accel_speed(-0.75), -0.75);
    assert_eq!(clamp_accel_speed(0.23), 0.23);
    assert_eq!(clamp_accel_speed(f64::MIN_POSITIVE), f64::MIN_POSITIVE);
    assert_eq!(clamp_accel_speed(-f64::MIN_POSITIVE), -f64::MIN_POSITIVE);
}

#[test]
fn snap_accel_speed_snaps_to_005_and_guards_non_finite() {
    let pos_zero_bits = ACCEL_SPEED_DEFAULT.to_bits();
    assert_eq!(snap_accel_speed(f64::NAN).to_bits(), pos_zero_bits);
    assert_eq!(snap_accel_speed(f64::INFINITY).to_bits(), pos_zero_bits);
    assert_eq!(snap_accel_speed(f64::NEG_INFINITY).to_bits(), pos_zero_bits);
    assert_eq!(snap_accel_speed(-0.0).to_bits(), pos_zero_bits);
    assert_eq!(snap_accel_speed(-0.01).to_bits(), pos_zero_bits);
    assert_eq!(snap_accel_speed(-0.024).to_bits(), pos_zero_bits);
    assert_eq!(snap_accel_speed(0.024).to_bits(), pos_zero_bits);
    assert_eq!(snap_accel_speed(-1e-308).to_bits(), pos_zero_bits);

    assert_eq!(snap_accel_speed(0.025), 0.05);
    assert_eq!(snap_accel_speed(-0.025), -0.05);
    assert_eq!(snap_accel_speed(0.23), 0.25);
    assert_eq!(snap_accel_speed(-0.27), -0.25);
    assert_eq!(snap_accel_speed(1.9), ACCEL_SPEED_MAX);
    assert_eq!(snap_accel_speed(-1.9), ACCEL_SPEED_MIN);
    assert_eq!(snap_accel_speed(f64::MAX), ACCEL_SPEED_MAX);
    assert_eq!(snap_accel_speed(f64::MIN), ACCEL_SPEED_MIN);
}

#[test]
fn clamp_repeat_delay_guards_non_finite_and_bounds() {
    assert_eq!(clamp_repeat_delay(f64::NAN), REPEAT_DELAY_DEFAULT_MS);
    assert_eq!(clamp_repeat_delay(f64::INFINITY), REPEAT_DELAY_DEFAULT_MS);
    assert_eq!(
        clamp_repeat_delay(f64::NEG_INFINITY),
        REPEAT_DELAY_DEFAULT_MS
    );

    assert_eq!(clamp_repeat_delay(f64::MIN), REPEAT_DELAY_MIN_MS);
    assert_eq!(clamp_repeat_delay(f64::MAX), REPEAT_DELAY_MAX_MS);
    assert_eq!(clamp_repeat_delay(-500.0), REPEAT_DELAY_MIN_MS);
    assert_eq!(clamp_repeat_delay(-0.0), REPEAT_DELAY_MIN_MS);
    assert_eq!(clamp_repeat_delay(0.0), REPEAT_DELAY_MIN_MS);
    assert_eq!(clamp_repeat_delay(149.4), REPEAT_DELAY_MIN_MS);
    assert_eq!(clamp_repeat_delay(149.5), REPEAT_DELAY_MIN_MS);
    assert_eq!(clamp_repeat_delay(f64::from(REPEAT_DELAY_MIN_MS)), REPEAT_DELAY_MIN_MS);
    assert_eq!(clamp_repeat_delay(f64::from(REPEAT_DELAY_MAX_MS)), REPEAT_DELAY_MAX_MS);
    assert_eq!(clamp_repeat_delay(800.6), REPEAT_DELAY_MAX_MS);
    assert_eq!(clamp_repeat_delay(10_000.0), REPEAT_DELAY_MAX_MS);
    assert_eq!(clamp_repeat_delay(274.4), 274);
    assert_eq!(clamp_repeat_delay(274.5), 275);
    assert_eq!(clamp_repeat_delay(274.6), 275);
}

#[test]
fn clamp_repeat_rate_guards_non_finite_and_bounds() {
    assert_eq!(clamp_repeat_rate(f64::NAN), REPEAT_RATE_DEFAULT);
    assert_eq!(clamp_repeat_rate(f64::INFINITY), REPEAT_RATE_DEFAULT);
    assert_eq!(clamp_repeat_rate(f64::NEG_INFINITY), REPEAT_RATE_DEFAULT);

    assert_eq!(clamp_repeat_rate(f64::MIN), REPEAT_RATE_MIN);
    assert_eq!(clamp_repeat_rate(f64::MAX), REPEAT_RATE_MAX);
    assert_eq!(clamp_repeat_rate(-50.0), REPEAT_RATE_MIN);
    assert_eq!(clamp_repeat_rate(-0.0), REPEAT_RATE_MIN);
    assert_eq!(clamp_repeat_rate(0.0), REPEAT_RATE_MIN);
    assert_eq!(clamp_repeat_rate(14.4), REPEAT_RATE_MIN);
    assert_eq!(clamp_repeat_rate(14.5), REPEAT_RATE_MIN);
    assert_eq!(clamp_repeat_rate(f64::from(REPEAT_RATE_MIN)), REPEAT_RATE_MIN);
    assert_eq!(clamp_repeat_rate(f64::from(REPEAT_RATE_MAX)), REPEAT_RATE_MAX);
    assert_eq!(clamp_repeat_rate(80.6), REPEAT_RATE_MAX);
    assert_eq!(clamp_repeat_rate(500.0), REPEAT_RATE_MAX);
    assert_eq!(clamp_repeat_rate(39.4), 39);
    assert_eq!(clamp_repeat_rate(39.5), 40);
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

#[test]
fn bidi_predicate_matches_exact_17_chars_and_rejects_neighbors() {
    for ch in ALL_17_BIDI_CHARS {
        assert!(is_bidi_or_invisible_format(ch), "missing {ch:?}");
    }
    for neighbor in [
        '\u{061B}', '\u{061D}', '\u{200A}', '\u{2010}', '\u{2029}', '\u{202F}', '\u{205F}',
        '\u{2061}', '\u{2065}', '\u{206A}', '\u{FEFE}', '\u{FFFD}', ' ', '\n', '\r', '\t', 'a',
        '中', '…',
    ] {
        assert!(
            !is_bidi_or_invisible_format(neighbor),
            "false positive {neighbor:?}"
        );
    }
}

#[test]
fn sanitize_input_device_text_strips_all_17_bidi_chars() {
    let mut hostile = String::from("Logitech");
    for ch in ALL_17_BIDI_CHARS {
        hostile.push(ch);
    }
    hostile.push_str(" Mouse");
    let clean = sanitize_input_device_text(&hostile, INPUT_DEVICE_NAME_MAX_CHARS);
    assert_eq!(clean, "Logitech Mouse");
    assert!(clean.chars().all(|c| !is_bidi_or_invisible_format(c)));

    let mut only_bidi = String::new();
    for ch in ALL_17_BIDI_CHARS {
        only_bidi.push(ch);
    }
    assert_eq!(
        sanitize_input_device_text(&only_bidi, INPUT_DEVICE_NAME_MAX_CHARS),
        ""
    );
}

#[test]
fn sanitize_input_device_text_handles_all_65_c0_c1_controls() {
    let controls = all_65_c0_c1_controls();
    let ws_controls = ['\t', '\n', '\x0B', '\x0C', '\r', '\u{0085}'];

    for ch in &controls {
        let sample = format!("A{ch}B");
        let clean = sanitize_input_device_text(&sample, 32);
        if ws_controls.contains(ch) {
            assert_eq!(clean, "A B", "ws control {ch:?} must separate tokens");
        } else {
            assert_eq!(clean, "AB", "non-ws control {ch:?} must be stripped");
        }
        assert!(clean.chars().all(|c| !c.is_control()));
    }

    let only_controls: String = controls.into_iter().collect();
    assert_eq!(sanitize_input_device_text(&only_controls, 64), "");
}

#[test]
fn sanitize_input_device_text_collapses_all_18_non_control_unicode_ws() {
    let mut only_ws = String::new();
    for ch in ALL_18_NON_CONTROL_UNICODE_WS {
        assert!(ch.is_whitespace(), "expected whitespace: {ch:?}");
        assert!(!ch.is_control(), "expected non-control: {ch:?}");
        only_ws.push(ch);

        let wrapped = format!("{ch}Key{ch}{ch}Board{ch}");
        assert_eq!(
            sanitize_input_device_text(&wrapped, 32),
            "Key Board",
            "unicode ws {ch:?} must collapse to single ASCII space"
        );
    }
    assert_eq!(sanitize_input_device_text(&only_ws, 32), "");
}

#[test]
fn sanitize_input_device_text_collapses_whitespace_before_controls_on_name_and_path() {
    let dev = InputDeviceInfo {
        name: "  USB\r\nKeyboard\t\u{00A0}\u{3000}\u{202E}Pro\x07\x1b[31m  ".to_string(),
        bus: InputBusType::Usb,
        vendor_id: 0x046d,
        product_id: 0xc31c,
        version: 0x0110,
        event_handler: "event8\r\n\0\u{202E}fake\x07".to_string(),
        handlers: vec!["event8".to_string()],
        phys: String::new(),
        sysfs_path: String::new(),
        category: InputDeviceCategory::Keyboard,
        is_virtual: false,
    };
    assert_eq!(
        sanitize_input_device_text(&dev.name, INPUT_DEVICE_NAME_MAX_CHARS),
        "USB Keyboard Pro[31m"
    );
    assert_eq!(
        sanitize_input_device_text(&dev.dev_node(), INPUT_DEV_NODE_MAX_CHARS),
        "/dev/input/event8 fake"
    );
    assert_eq!(
        sanitize_input_device_text("event0\n\0spoof", INPUT_DEV_NODE_MAX_CHARS),
        "event0 spoof"
    );
    assert_eq!(
        sanitize_input_device_text("event0\0spoof", INPUT_DEV_NODE_MAX_CHARS),
        "event0spoof"
    );
}

#[test]
fn sanitize_input_device_text_returns_empty_for_controls_only_or_zero_cap() {
    let blank = " \r\n\t\u{0085}\u{00A0}\u{200B}\u{202E}\u{2066}\u{2069}\u{200E}\u{200F}\u{061C}\u{2060}\u{FEFF}\0\x07\x7f ";
    assert_eq!(sanitize_input_device_text("", 32), "");
    assert_eq!(sanitize_input_device_text(blank, 32), "");
    assert_eq!(sanitize_input_device_text("event8", 0), "");
}

#[test]
fn sanitize_input_device_text_truncates_scalar_safely_and_saturates_max_cap() {
    assert_eq!(sanitize_input_device_text("abc", 1), "…");
    assert_eq!(sanitize_input_device_text("a", 1), "a");
    assert_eq!(sanitize_input_device_text("alpha", 5), "alpha");
    assert_eq!(sanitize_input_device_text("alpha   \u{202E}\x07", 5), "alpha");
    assert_eq!(sanitize_input_device_text("alpha beta", 6), "alpha…");
    assert_eq!(sanitize_input_device_text("alpha beta", 7), "alpha…");
    assert_eq!(sanitize_input_device_text("机械键盘测试", 4), "机械键…");
    assert_eq!(sanitize_input_device_text("⌨️🎮🖱️", 2), "⌨…");

    // `usize::MAX` cap must saturate capacity math without panicking or OOMing.
    assert_eq!(sanitize_input_device_text("ok\u{202E}\nkb", usize::MAX), "ok kb");

    // Exact domain constants for name and dev-node truncation.
    let over_name = "k".repeat(INPUT_DEVICE_NAME_MAX_CHARS + 10);
    let clean_name = sanitize_input_device_text(&over_name, INPUT_DEVICE_NAME_MAX_CHARS);
    assert_eq!(clean_name.chars().count(), INPUT_DEVICE_NAME_MAX_CHARS);
    assert!(clean_name.ends_with('…'));

    let over_node = format!("/dev/input/{}", "e".repeat(INPUT_DEV_NODE_MAX_CHARS));
    let clean_node = sanitize_input_device_text(&over_node, INPUT_DEV_NODE_MAX_CHARS);
    assert_eq!(clean_node.chars().count(), INPUT_DEV_NODE_MAX_CHARS);
    assert!(clean_node.ends_with('…'));
}
