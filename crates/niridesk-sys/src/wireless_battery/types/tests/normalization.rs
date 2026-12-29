//! In-memory battery identity, parsing and deduplication cases.

use super::*;

#[test]
fn bidi_all_17_c0_c1_and_unicode_whitespace_sanitization() {
    for ch in ALL_17_BIDI {
        assert!(is_bidi_format_char(ch), "missing bidi {ch:?}");
        assert_eq!(sanitize_battery_text(&format!("x{ch}y"), 8), "xy");
        assert_eq!(sanitize_battery_text(&ch.to_string(), 8), "");
    }
    for non_bidi in [
        'a', ' ', '\n', '\r', '\t', '中', '🦀', '\x00', '\x7F', '\u{0085}', '\u{061B}', '\u{061D}',
        '\u{200A}', '\u{2010}', '\u{2029}', '\u{202F}', '\u{205F}', '\u{2061}', '\u{2065}',
        '\u{206A}', '\u{FEFE}', '\u{FFFD}',
    ] {
        assert!(
            !is_bidi_format_char(non_bidi),
            "false positive {non_bidi:?}"
        );
    }

    let mut ctrl_count = 0_usize;
    for ch in ('\u{0000}'..='\u{001F}')
        .chain(std::iter::once('\u{007F}'))
        .chain('\u{0080}'..='\u{009F}')
    {
        ctrl_count += 1;
        let expected = if matches!(
            ch,
            '\t' | '\n' | '\u{000B}' | '\u{000C}' | '\r' | '\u{0085}'
        ) {
            "a b"
        } else {
            "ab"
        };
        assert_eq!(
            sanitize_battery_text(&format!("a{ch}b"), 8),
            expected,
            "ctrl {ch:?}"
        );
    }
    assert_eq!(ctrl_count, 65);
    assert_eq!(
        sanitize_battery_text("\u{00A0}\u{2003}a\u{2028}b\u{2029}c\u{3000}\t\r\nd  ", 16),
        "a b c d"
    );
    assert_eq!(sanitize_battery_text("abc", 0), "");
    assert_eq!(sanitize_battery_text("", 8), "");
    assert_eq!(sanitize_battery_text("ab cd", 3), "ab");
    assert_eq!(sanitize_battery_text("你好世界", 2), "你好");
    assert_eq!(sanitize_battery_text("🦀é你", 2), "🦀é");
    assert_eq!(sanitize_battery_text("\x00\u{200B}🦀", 1), "🦀");
}

#[test]
fn mac_normalization_and_embedded_extraction_edge_cases() {
    assert_eq!(
        normalize_mac_key("aabbccddeeff"),
        Some("AABBCCDDEEFF".to_string())
    );
    assert_eq!(
        normalize_mac_key("  aa:bb:cc:dd:ee:ff  "),
        Some("AABBCCDDEEFF".to_string())
    );
    assert_eq!(
        normalize_mac_key("aa_bb_cc_dd_ee_ff"),
        Some("AABBCCDDEEFF".to_string())
    );
    for bad in [
        "aa:bb:cc:dd:ee",
        "aa:bb:cc:dd:ee:ff:00",
        "zz:bb:cc:dd:ee:ff",
        "",
    ] {
        assert_eq!(normalize_mac_key(bad), None, "bad={bad:?}");
    }
    // Mixed separators are uniformly rejected in both standalone and embedded MAC parsers.
    assert_eq!(normalize_mac_key("1a:2b-3c:4d-5e:6f"), None);
    assert_eq!(extract_embedded_mac("1a:2b-3c:4d-5e:6f"), None);
    assert_eq!(extract_embedded_mac(""), None);
    assert_eq!(extract_embedded_mac("1a:2b:3c:4d:5e:6"), None);
    assert_eq!(
        extract_embedded_mac("🦀无线-11_22_33_44_55_66-🔋"),
        Some("11:22:33:44:55:66".to_string())
    );
    assert_eq!(
        extract_embedded_mac("first=aa-bb-cc-dd-ee-ff second=11:22:33:44:55:66"),
        Some("AA:BB:CC:DD:EE:FF".to_string())
    );
    assert_eq!(extract_embedded_mac("dev_gg:11:22:33:44:55_end"), None);
}

#[test]
fn device_name_normalization_generic_filter_and_vendor_composition() {
    assert_eq!(
        normalize_device_name("  Logitech, MX-Master 3S! "),
        "logitech mx master 3s"
    );
    assert_eq!(normalize_device_name("Straße\u{200B}Pro"), "straße pro");
    assert_eq!(normalize_device_name("İzmir"), "i\u{307}zmir");
    assert_eq!(normalize_device_name("!!!---   "), "");
    assert_eq!(normalize_device_name(""), "");

    for generic in [
        "",
        "ab",
        "abc",
        "é",
        "鼠",
        "mouse",
        "keyboard",
        "headset",
        "headphones",
        "gamepad",
        "controller",
        "wireless device",
        "bluetooth device",
        "battery",
        "device",
    ] {
        assert!(
            is_generic_device_name(generic),
            "expected generic: {generic:?}"
        );
    }
    assert!(
        !is_generic_device_name("鼠标")
            && !is_generic_device_name("mouse pro")
            && !is_generic_device_name("mx master 3s")
    );

    let cases: [VendorModelCase; 6] = [
        ("Razer", "Pro Razer Viper", "", "", "Pro Razer Viper"),
        ("Razer", "", "Primary", "Secondary", "Razer"),
        ("", "Keychron Q1", "Primary", "Secondary", "Keychron Q1"),
        ("", "", "\u{200B}\x07\t", "Fallback\nName", "Fallback Name"),
        ("  \u{202E}", "\x00", "   ", "\u{FEFF}", "Wireless Device"),
        ("Sony", "WH-1000XM5", "", "", "Sony WH-1000XM5"),
    ];
    for (v, m, p, s, expected) in cases {
        assert_eq!(compose_vendor_model_name(v, m, p, s), expected);
    }
    let composed = compose_vendor_model_name("Vendor", &"X".repeat(200), "", "");
    assert_eq!(composed.chars().count(), MAX_BATTERY_NAME_CHARS);
    assert!(!composed.ends_with(' '));
}

#[test]
fn infer_device_kind_and_bluez_icon_precedence_matrix() {
    let text_cases: [KindTextCase; 11] = [
        ("Keychron K8 Pro", WirelessDeviceKind::Keyboard),
        ("Razer Viper V3", WirelessDeviceKind::Mouse),
        ("Sony WH-1000XM5", WirelessDeviceKind::Headset),
        ("DualSense Wireless", WirelessDeviceKind::Gamepad),
        ("Wacom Intuos Stylus", WirelessDeviceKind::Tablet),
        ("Bose SoundLink", WirelessDeviceKind::Speaker),
        ("Garmin Watch", WirelessDeviceKind::Wearable),
        ("Pixel Phone", WirelessDeviceKind::Phone),
        ("Unknown Gadget", WirelessDeviceKind::Other),
        ("Mousepad Keyboard", WirelessDeviceKind::Keyboard),
        ("Xbox Headset", WirelessDeviceKind::Headset),
    ];
    for (text, expected) in text_cases {
        assert_eq!(infer_device_kind_from_text(text), expected, "text={text:?}");
    }

    let bluez_cases: [BluezKindCase; 9] = [
        (
            "  INPUT-MOUSE  ",
            "Keyboard Name",
            WirelessDeviceKind::Mouse,
        ),
        (
            "input-keyboard",
            "Viper Mouse",
            WirelessDeviceKind::Keyboard,
        ),
        ("audio-headphones", "Unknown", WirelessDeviceKind::Headset),
        ("input-gaming", "Unknown", WirelessDeviceKind::Gamepad),
        ("input-tablet", "Unknown", WirelessDeviceKind::Tablet),
        ("audio-speakers", "Unknown", WirelessDeviceKind::Speaker),
        ("phone-symbolic", "Unknown", WirelessDeviceKind::Phone),
        ("battery", "Garmin Watch", WirelessDeviceKind::Wearable),
        ("", "Unclassified", WirelessDeviceKind::Other),
    ];
    for (icon, name, expected) in bluez_cases {
        assert_eq!(
            infer_bluez_device_kind(icon, name),
            expected,
            "icon={icon:?} name={name:?}"
        );
    }
}

#[test]
fn extract_vid_pid_uevent_strict_bounds_and_malformed_lines() {
    let cases: [UeventCase; 12] = [
        ("  HID_ID=0003:00000000:00000000  \n", Some("0000:0000")),
        ("HID_ID=0005:0000FFFF:0000ABCD\n", Some("ffff:abcd")),
        ("PRODUCT=5/0/0/1\n", Some("0000:0000")),
        ("PRODUCT=5/ffff/ffff/1\n", Some("ffff:ffff")),
        ("HID_ID=0003:000001532:000000B7\n", None), // 9 hex digits rejected even if <= u16::MAX
        ("HID_ID=0003:FFFFFFFF:000000B7\n", None),
        ("HID_ID=0003:-001:0002\n", None),
        ("HID_ID=0003:0001\n", None),
        ("PRODUCT=3//c547/100\n", None),
        ("PRODUCT=3/zz/c547/100\n", None),
        // Malformed earlier HID_ID/PRODUCT lines are skipped so later valid lines still parse.
        (
            "HID_ID=bad:line\nPRODUCT=3/046d/c547/100\n",
            Some("046d:c547"),
        ),
        (
            "DRIVER=hid\nPRODUCT=3/046d/c547/100\nHID_ID=0003:00001532:000000B7\n",
            Some("046d:c547"),
        ),
    ];
    for (uevent, expected) in cases {
        assert_eq!(
            extract_vid_pid_from_uevent(uevent).as_deref(),
            expected,
            "uevent={uevent:?}"
        );
    }
}

#[test]
fn dedup_matching_matrix_backfill_and_priority_order() {
    assert!(deduplicate_battery_devices(vec![]).is_empty());

    // Matching normalized MAC collapses even when VID:PID differs; higher priority source wins.
    let mut bluez = sample_device(
        "bz:1",
        "Headset",
        WirelessBatterySource::BluezBattery1,
        Some(55),
    );
    bluez.mac_address = Some("aa-bb-cc-dd-ee-ff".to_string());
    bluez.kind = WirelessDeviceKind::Headset;
    bluez.charging_state = WirelessChargingState::Discharging;
    bluez.vid_pid = Some("1111:2222".to_string());

    let mut sysfs = sample_device(
        "sys:1",
        "Headset",
        WirelessBatterySource::SysfsPowerSupply,
        Some(60),
    );
    sysfs.mac_address = Some("AA:BB:CC:DD:EE:FF".to_string());
    sysfs.vid_pid = Some("3333:4444".to_string());
    sysfs.dev_path = Some("/sys/class/power_supply/hid-1".to_string());

    let res = deduplicate_battery_devices(vec![bluez, sysfs]);
    assert_eq!(res.len(), 1);
    assert_eq!(
        (res[0].source, res[0].percent),
        (WirelessBatterySource::SysfsPowerSupply, Some(60))
    );
    assert_eq!(
        (res[0].kind, res[0].charging_state),
        (
            WirelessDeviceKind::Headset,
            WirelessChargingState::Discharging
        )
    );
    assert_eq!(res[0].vid_pid.as_deref(), Some("3333:4444"));

    // Reverse branch: existing higher-priority winner backfills missing metadata from loser.
    let mut winner = sample_device(
        "razer:w",
        "Viper V3",
        WirelessBatterySource::RazerHidraw,
        Some(88),
    );
    winner.vid_pid = Some(" 1532:00C0 ".to_string());
    let mut loser = sample_device(
        "upower:l",
        "Viper V3",
        WirelessBatterySource::UPower,
        Some(40),
    );
    loser.vid_pid = Some("1532:00c0".to_string());
    loser.kind = WirelessDeviceKind::Mouse;
    loser.charging_state = WirelessChargingState::Full;
    loser.mac_address = Some("12:34:56:78:9a:bc".to_string());
    loser.dev_path = Some("/dev/hidraw9".to_string());
    // Model and VID/PID alone cannot establish physical identity.
    assert_eq!(
        deduplicate_battery_devices(vec![winner.clone(), loser.clone()]).len(),
        2
    );
    winner.mac_address = loser.mac_address.clone();
    let backfilled = deduplicate_battery_devices(vec![winner, loser]);
    assert_eq!(backfilled.len(), 1);
    assert_eq!(
        (
            backfilled[0].percent,
            backfilled[0].kind,
            backfilled[0].charging_state
        ),
        (
            Some(88),
            WirelessDeviceKind::Mouse,
            WirelessChargingState::Full
        )
    );
    assert_eq!(
        backfilled[0].mac_address.as_deref(),
        Some("12:34:56:78:9a:bc")
    );
    assert_eq!(backfilled[0].dev_path.as_deref(), Some("/dev/hidraw9"));

    // Embedded MAC in dev_path matches across sources in either direction.
    let mut mac_holder =
        sample_device("bz:m", "Device", WirelessBatterySource::BluezBattery1, None);
    mac_holder.mac_address = Some("10:20:30:40:50:60".to_string());
    let mut path_holder = sample_device("up:p", "Mouse", WirelessBatterySource::UPower, Some(33));
    path_holder.dev_path = Some("/sys/power/hid-10:20:30:40:50:60-battery".to_string());
    assert_eq!(
        deduplicate_battery_devices(vec![mac_holder.clone(), path_holder.clone()]).len(),
        1
    );
    assert_eq!(
        deduplicate_battery_devices(vec![path_holder, mac_holder]).len(),
        1
    );

    // Only an exact UPower NativePath or class path identifies a supply.
    let mut tail_a = sample_device("upower:t", "Mouse", WirelessBatterySource::UPower, Some(50));
    tail_a.dev_path = Some("hidpp_battery_0".to_string());
    let mut tail_b = sample_device(
        "sysfs:t",
        "Keyboard",
        WirelessBatterySource::SysfsPowerSupply,
        None,
    );
    tail_b.dev_path = Some("/sys/class/power_supply/hidpp_battery_0".to_string());
    assert_eq!(
        deduplicate_battery_devices(vec![tail_a, tail_b.clone()]).len(),
        1
    );
    let mut non_upower = sample_device(
        "bz:t",
        "Mouse",
        WirelessBatterySource::BluezBattery1,
        Some(50),
    );
    non_upower.dev_path = Some("/a/b/hidpp_battery_0".to_string());
    assert_eq!(
        deduplicate_battery_devices(vec![non_upower, tail_b]).len(),
        2
    );
    let gen_a = sample_device("upower:g", "Mouse", WirelessBatterySource::UPower, Some(20));
    let gen_b = sample_device(
        "bluez:g",
        "Mouse",
        WirelessBatterySource::BluezBattery1,
        Some(90),
    );
    assert_eq!(deduplicate_battery_devices(vec![gen_a, gen_b]).len(), 2);
}

#[test]
fn sort_battery_devices_bounds_case_and_tie_breakers() {
    let mut empty: Vec<WirelessBatteryDevice> = vec![];
    sort_battery_devices(&mut empty);
    assert!(empty.is_empty());

    let mut list = vec![
        sample_device("id:none", "AAA", WirelessBatterySource::UPower, None),
        sample_device(
            "id:255",
            "ZZZ",
            WirelessBatterySource::UPower,
            Some(u8::MAX),
        ),
        sample_device("id:lower", "beta", WirelessBatterySource::UPower, Some(50)),
        sample_device("id:upper", "Beta", WirelessBatterySource::UPower, Some(50)),
        sample_device("id:b", "Gamma", WirelessBatterySource::UPower, Some(0)),
        sample_device("id:a", "Gamma", WirelessBatterySource::UPower, Some(0)),
    ];
    sort_battery_devices(&mut list);
    let ids: Vec<&str> = list.iter().map(|d| d.id.as_str()).collect();
    assert_eq!(
        ids,
        vec!["id:a", "id:b", "id:upper", "id:lower", "id:255", "id:none"]
    );
}

#[test]
fn coarse_readings_keep_identity_and_do_not_mask_precise_battery_reports() {
    let mut coarse = sample_device(
        "upower:one",
        "Wireless Mouse",
        WirelessBatterySource::UPower,
        None,
    );
    coarse.level = Some(super::super::WirelessBatteryLevel::Low);
    let mut exact = sample_device(
        "bluez:two",
        "Wireless Mouse",
        WirelessBatterySource::BluezBattery1,
        Some(0),
    );
    for placeholder in [None, Some("00:00:00:00:00:00"), Some("ff:ff:ff:ff:ff:ff")] {
        coarse.mac_address = placeholder.map(String::from);
        exact.mac_address = coarse.mac_address.clone();
        assert_eq!(
            deduplicate_battery_devices(vec![exact.clone(), coarse.clone()]).len(),
            2
        );
    }
    coarse.mac_address = Some("aa:bb:cc:dd:ee:ff".into());
    exact.mac_address = coarse.mac_address.clone();
    for input in [
        vec![coarse.clone(), exact.clone()],
        vec![exact.clone(), coarse.clone()],
    ] {
        let readings = deduplicate_battery_devices(input);
        assert_eq!(readings.len(), 1);
        assert_eq!(readings[0].percent, Some(0));
        assert_eq!(readings[0].level, None);
    }
    coarse.dev_path = Some("/org/bluez/hci0/dev_11_22_33_44_55_66".into());
    assert_eq!(deduplicate_battery_devices(vec![exact, coarse]).len(), 2);
}
