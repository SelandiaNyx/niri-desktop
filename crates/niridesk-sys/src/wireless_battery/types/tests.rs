//! Unit tests for `wireless_battery::types` normalization, uevent parsing, and deduplication.
//!
//! Covers edge cases not exercised by integration fixtures in `wireless_battery/tests.rs`.
//! Pure in-memory assertions with zero filesystem, D-Bus, or `hidraw` side effects.

use std::collections::HashSet;

use super::{
    BLUEZ_MAIN_CONF_PATH, DBUS_PROBE_TIMEOUT, EXCLUDED_MOTHERBOARD_VID_PIDS,
    KNOWN_WIRELESS_PERIPHERAL_VENDORS, MAX_BATTERY_NAME_CHARS, MAX_BATTERY_PATH_CHARS,
    PERIPHERAL_POWER_SUPPLY_PREFIXES, PERIPHERAL_UDEV_RULES_PATH, RAZER_BUSY_RETRY_WAIT,
    RAZER_CMD_WAIT, RAZER_HIDRAW_BUF_LEN, RAZER_MAX_BUSY_RETRIES, RAZER_REPORT_LEN,
    RAZER_TX_ID_CANDIDATES, RAZER_VID, RazerHidrawCandidate, UnreportedWirelessPeripheral,
    WIRELESS_PRODUCT_KEYWORDS, WirelessBatteryDevice, WirelessBatterySnapshot,
    WirelessBatterySource, WirelessChargingState, WirelessDeviceKind, compose_vendor_model_name,
    deduplicate_battery_devices, extract_embedded_mac, extract_vid_pid_from_uevent,
    infer_bluez_device_kind, infer_device_kind_from_text, is_bidi_format_char,
    is_generic_device_name, normalize_device_name, normalize_mac_key, sanitize_battery_text,
    sort_battery_devices,
};

type KindIconCase = (WirelessDeviceKind, &'static str, &'static str);
type SourcePriorityCase = (WirelessBatterySource, u8, &'static str);
type KindTextCase = (&'static str, WirelessDeviceKind);
type BluezKindCase = (&'static str, &'static str, WirelessDeviceKind);
type VendorModelCase = (&'static str, &'static str, &'static str, &'static str, &'static str);
type UeventCase = (&'static str, Option<&'static str>);

const ALL_17_BIDI: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}',
    '\u{202B}', '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}',
    '\u{2068}', '\u{2069}', '\u{FEFF}',
];

const fn const_str_eq(a: &str, b: &str) -> bool {
    let (ab, bb) = (a.as_bytes(), b.as_bytes());
    if ab.len() != bb.len() {
        return false;
    }
    let mut i = 0;
    while i < ab.len() {
        if ab[i] != bb[i] {
            return false;
        }
        i += 1;
    }
    true
}

fn sample_device(
    id: &str,
    name: &str,
    source: WirelessBatterySource,
    percent: Option<u8>,
) -> WirelessBatteryDevice {
    WirelessBatteryDevice {
        id: id.to_string(),
        name: name.to_string(),
        kind: WirelessDeviceKind::Other,
        source,
        percent,
        charging_state: WirelessChargingState::Unknown,
        needs_udev_permission: false,
        dev_path: None,
        vid_pid: None,
        mac_address: None,
    }
}

#[test]
fn embedded_mac_handles_utf8_prefix_and_rejects_mixed_separators() {
    assert_eq!(normalize_mac_key("aa-bb-cc-dd-ee-ff"), Some("AABBCCDDEEFF".to_string()));
    assert_eq!(normalize_mac_key("NOT_A_MAC_123"), None);
    // Multi-byte UTF-8 characters before an embedded MAC must not panic when scanning byte windows.
    let label = "无线鼠标 hid-1a:2b:3c:4d:5e:6f-battery";
    assert_eq!(extract_embedded_mac(label), Some("1A:2B:3C:4D:5E:6F".to_string()));
    // Mixed separators inside a single candidate must not match.
    assert_eq!(extract_embedded_mac("dev_1a:2b-3c:4d-5e:6f"), None);
}

#[test]
fn compose_vendor_model_and_uevent_vid_pid_normalize_cleanly() {
    assert_eq!(
        compose_vendor_model_name("8BitDo", "8BitDo Retro 108 Keyboard", "", ""),
        "8BitDo Retro 108 Keyboard"
    );
    assert_eq!(compose_vendor_model_name("Logitech", "MX Master 3S", "", ""), "Logitech MX Master 3S");
    assert_eq!(compose_vendor_model_name("", "", "  ", "Fallback Name"), "Fallback Name");
    assert_eq!(compose_vendor_model_name("", "", "", ""), "Wireless Device");

    assert_eq!(
        extract_vid_pid_from_uevent("HID_ID=0003:00001532:000000B7\n"),
        Some("1532:00b7".to_string())
    );
    assert_eq!(
        extract_vid_pid_from_uevent("DRIVER=usbhid\nPRODUCT=3/46d/c547/100\n"),
        Some("046d:c547".to_string())
    );
    assert_eq!(extract_vid_pid_from_uevent("DRIVER=usbhid\n"), None);
    assert!(is_generic_device_name(&normalize_device_name("Mouse!")));
    assert_eq!(infer_bluez_device_kind("audio-card", "Unknown"), WirelessDeviceKind::Speaker);
    assert_eq!(infer_bluez_device_kind("", "Keychron K2"), WirelessDeviceKind::Keyboard);
}

#[test]
fn dedup_keeps_same_source_identical_models_and_backfills_winner_metadata() {
    let mut mouse_a = sample_device("razer:1", "Viper V3 Pro", WirelessBatterySource::RazerHidraw, None);
    mouse_a.vid_pid = Some("1532:00c0".to_string());
    mouse_a.kind = WirelessDeviceKind::Mouse;
    mouse_a.charging_state = WirelessChargingState::Charging;
    mouse_a.mac_address = Some("aa:bb:cc:dd:ee:01".to_string());

    let mut mouse_b = sample_device("razer:2", "Viper V3 Pro", WirelessBatterySource::RazerHidraw, Some(72));
    mouse_b.vid_pid = Some("1532:00c0".to_string());
    mouse_b.mac_address = Some("aa:bb:cc:dd:ee:02".to_string());

    // Two mice from the same source with distinct MACs must stay separate.
    let kept = deduplicate_battery_devices(vec![mouse_a.clone(), mouse_b]);
    assert_eq!(kept.len(), 2);

    // Cross-source entry with readable percent beats unreadable entry and inherits metadata.
    let mut upower_match = sample_device("upower:mouse", "Viper V3 Pro", WirelessBatterySource::UPower, Some(64));
    upower_match.dev_path = Some("/dev/hidraw3".to_string());
    let merged = deduplicate_battery_devices(vec![mouse_a, upower_match]);
    assert_eq!(merged.len(), 1);
    assert_eq!(merged[0].source, WirelessBatterySource::UPower);
    assert_eq!(merged[0].percent, Some(64));
    assert_eq!(merged[0].kind, WirelessDeviceKind::Mouse);
    assert_eq!(merged[0].charging_state, WirelessChargingState::Charging);
    assert_eq!(merged[0].vid_pid.as_deref(), Some("1532:00c0"));
    assert_eq!(merged[0].mac_address.as_deref(), Some("aa:bb:cc:dd:ee:01"));
    assert_eq!(merged[0].dev_path.as_deref(), Some("/dev/hidraw3"));
}

#[test]
fn sort_orders_readable_lowest_first_then_udev_needed_entries() {
    let mut perm_blocked = sample_device("razer:blocked", "Alpha Mouse", WirelessBatterySource::RazerHidraw, Some(5));
    perm_blocked.needs_udev_permission = true;
    let high = sample_device("upower:high", "Beta Mouse", WirelessBatterySource::UPower, Some(80));
    let low = sample_device("upower:low", "Gamma Mouse", WirelessBatterySource::UPower, Some(15));
    let unknown = sample_device("bluez:unk", "Delta Headset", WirelessBatterySource::BluezBattery1, None);

    let mut list = vec![perm_blocked, high, unknown, low];
    sort_battery_devices(&mut list);
    let ids: Vec<&str> = list.iter().map(|d| d.id.as_str()).collect();
    assert_eq!(ids, vec!["upower:low", "upower:high", "bluez:unk", "razer:blocked"]);
}

#[test]
fn sanitizes_canonical_17_bidi_and_rejects_truncating_uevent_hex() {
    let bidi_all = "\u{061C}\u{200B}\u{200C}\u{200D}\u{200E}\u{200F}\u{202A}\u{202B}\u{202C}\u{202D}\u{202E}\u{2060}\u{2066}\u{2067}\u{2068}\u{2069}\u{FEFF}";
    assert_eq!(
        sanitize_battery_text(&format!("  Razer\t{bidi_all}Viper\n\x1bV3  "), 64),
        "Razer Viper V3"
    );
    assert_eq!(
        compose_vendor_model_name(&format!("8BitDo{bidi_all}"), "8BitDo\tRetro\x07 108", "", ""),
        "8BitDo Retro 108"
    );

    // Reject signed hex and values that would silently truncate when cast to `u16`.
    assert_eq!(extract_vid_pid_from_uevent("HID_ID=0003:+1532:000000B7\n"), None);
    assert_eq!(extract_vid_pid_from_uevent("HID_ID=0003:00011532:000000B7\n"), None);
    assert_eq!(extract_vid_pid_from_uevent("PRODUCT=3/11532/c547/100\n"), None);
}

#[test]
fn constants_and_model_const_invariants() {
    const {
        assert!(RAZER_VID == 0x1532);
        assert!(RAZER_REPORT_LEN == 90 && RAZER_HIDRAW_BUF_LEN == RAZER_REPORT_LEN + 1);
        assert!(RAZER_TX_ID_CANDIDATES.len() == 3);
        assert!(RAZER_TX_ID_CANDIDATES[0] == 0x1F && RAZER_TX_ID_CANDIDATES[1] == 0x3F && RAZER_TX_ID_CANDIDATES[2] == 0xFF);
        assert!(RAZER_MAX_BUSY_RETRIES > 0);
        assert!(MAX_BATTERY_NAME_CHARS == 128 && MAX_BATTERY_PATH_CHARS == 512);
        assert!(const_str_eq(WirelessDeviceKind::Mouse.icon_name(), "input-mouse-symbolic"));
        assert!(const_str_eq(WirelessDeviceKind::Keyboard.icon_name(), "input-keyboard-symbolic"));
        assert!(const_str_eq(WirelessDeviceKind::Headset.icon_name(), "audio-headset-symbolic"));
        assert!(const_str_eq(WirelessDeviceKind::Gamepad.icon_name(), "input-gaming-symbolic"));
        assert!(const_str_eq(WirelessDeviceKind::Phone.icon_name(), "phone-symbolic"));
        assert!(const_str_eq(WirelessDeviceKind::Tablet.icon_name(), "input-tablet-symbolic"));
        assert!(const_str_eq(WirelessDeviceKind::Speaker.icon_name(), "audio-speakers-symbolic"));
        assert!(const_str_eq(WirelessDeviceKind::Wearable.icon_name(), "battery-good-symbolic"));
        assert!(const_str_eq(WirelessDeviceKind::LaptopBattery.icon_name(), "battery-good-symbolic"));
        assert!(const_str_eq(WirelessDeviceKind::Other.icon_name(), "bluetooth-active-symbolic"));
        assert!(WirelessBatterySource::RazerHidraw.dedup_priority() == 0);
        assert!(WirelessBatterySource::UPower.dedup_priority() == 1);
        assert!(WirelessBatterySource::SysfsPowerSupply.dedup_priority() == 2);
        assert!(WirelessBatterySource::BluezBattery1.dedup_priority() == 3);
        assert!(is_bidi_format_char('\u{061C}') && is_bidi_format_char('\u{202E}') && is_bidi_format_char('\u{FEFF}'));
        assert!(!is_bidi_format_char('\u{2029}') && !is_bidi_format_char('\u{0085}'));
    }

    assert!(BLUEZ_MAIN_CONF_PATH.starts_with('/') && PERIPHERAL_UDEV_RULES_PATH.starts_with('/'));
    assert!(!DBUS_PROBE_TIMEOUT.is_zero() && !RAZER_CMD_WAIT.is_zero() && !RAZER_BUSY_RETRY_WAIT.is_zero());

    let mut seen_vendors = HashSet::new();
    for vid in KNOWN_WIRELESS_PERIPHERAL_VENDORS {
        assert_eq!(vid.len(), 4);
        assert!(vid.bytes().all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase()));
        assert!(seen_vendors.insert(*vid));
    }
    assert!(seen_vendors.contains("1532"));
    for &(vid, pid) in EXCLUDED_MOTHERBOARD_VID_PIDS {
        assert_eq!((vid.len(), pid.len()), (4, 4));
        assert!(vid.bytes().chain(pid.bytes()).all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase()));
    }
    for prefix in PERIPHERAL_POWER_SUPPLY_PREFIXES {
        assert!(!prefix.is_empty() && prefix.trim() == *prefix);
    }
    for kw in WIRELESS_PRODUCT_KEYWORDS {
        assert!(!kw.is_empty() && *kw == kw.to_ascii_lowercase());
    }
}

#[test]
fn serde_roundtrip_enums_devices_snapshot_and_razer_candidate() {
    let kinds: [KindIconCase; 10] = [
        (WirelessDeviceKind::Mouse, "input-mouse-symbolic", "\"mouse\""),
        (WirelessDeviceKind::Keyboard, "input-keyboard-symbolic", "\"keyboard\""),
        (WirelessDeviceKind::Headset, "audio-headset-symbolic", "\"headset\""),
        (WirelessDeviceKind::Gamepad, "input-gaming-symbolic", "\"gamepad\""),
        (WirelessDeviceKind::Phone, "phone-symbolic", "\"phone\""),
        (WirelessDeviceKind::Tablet, "input-tablet-symbolic", "\"tablet\""),
        (WirelessDeviceKind::Speaker, "audio-speakers-symbolic", "\"speaker\""),
        (WirelessDeviceKind::Wearable, "battery-good-symbolic", "\"wearable\""),
        (WirelessDeviceKind::LaptopBattery, "battery-good-symbolic", "\"laptop_battery\""),
        (WirelessDeviceKind::Other, "bluetooth-active-symbolic", "\"other\""),
    ];
    for (kind, icon, json_lit) in kinds {
        assert_eq!(kind.icon_name(), icon);
        assert!(icon.ends_with("-symbolic"));
        let enc = serde_json::to_string(&kind).expect("ser kind");
        assert_eq!(enc, json_lit);
        assert_eq!(serde_json::from_str::<WirelessDeviceKind>(&enc).expect("de kind"), kind);
    }

    let sources: [SourcePriorityCase; 4] = [
        (WirelessBatterySource::RazerHidraw, 0, "\"razer_hidraw\""),
        (WirelessBatterySource::UPower, 1, "\"u_power\""),
        (WirelessBatterySource::SysfsPowerSupply, 2, "\"sysfs_power_supply\""),
        (WirelessBatterySource::BluezBattery1, 3, "\"bluez_battery1\""),
    ];
    for (source, prio, json_lit) in sources {
        assert_eq!(source.dedup_priority(), prio);
        let enc = serde_json::to_string(&source).expect("ser source");
        assert_eq!(enc, json_lit);
        assert_eq!(serde_json::from_str::<WirelessBatterySource>(&enc).expect("de source"), source);
    }

    for (state, json_lit) in [
        (WirelessChargingState::Unknown, "\"unknown\""),
        (WirelessChargingState::Charging, "\"charging\""),
        (WirelessChargingState::Discharging, "\"discharging\""),
        (WirelessChargingState::Full, "\"full\""),
        (WirelessChargingState::NotCharging, "\"not_charging\""),
    ] {
        let enc = serde_json::to_string(&state).expect("ser state");
        assert_eq!(enc, json_lit);
        assert_eq!(serde_json::from_str::<WirelessChargingState>(&enc).expect("de state"), state);
    }
    assert!(serde_json::from_str::<WirelessDeviceKind>("\"unknown_kind\"").is_err());
    assert!(serde_json::from_str::<WirelessBatterySource>("\"invalid_src\"").is_err());
    assert!(serde_json::from_str::<WirelessChargingState>("\"trickle\"").is_err());

    let default_snap = WirelessBatterySnapshot::default();
    assert_eq!(
        serde_json::from_str::<WirelessBatterySnapshot>(
            &serde_json::to_string(&default_snap).expect("ser default")
        )
        .expect("de default"),
        default_snap
    );

    let full_snap = WirelessBatterySnapshot {
        devices: [None, Some(0), Some(100), Some(u8::MAX)]
            .into_iter()
            .enumerate()
            .map(|(i, pct)| {
                let mut d = sample_device(&format!("id:{i}"), &format!("鼠标\u{200B} {i}"), WirelessBatterySource::UPower, pct);
                d.charging_state = WirelessChargingState::Discharging;
                d.kind = WirelessDeviceKind::Mouse;
                d.vid_pid = Some("046d:c547".to_string());
                d.mac_address = Some("AA:BB:CC:DD:EE:FF".to_string());
                d
            })
            .collect(),
        unreported_peripherals: vec![UnreportedWirelessPeripheral {
            name: "8BitDo 2.4G".to_string(),
            vid_pid: "2dc8:301b".to_string(),
            kind: WirelessDeviceKind::Keyboard,
            transport_hint: "2.4GHz USB".to_string(),
        }],
        bluez_experimental_enabled: Some(true),
        peripheral_udev_rule_installed: true,
        upower_available: false,
    };
    assert_eq!(
        serde_json::from_str::<WirelessBatterySnapshot>(&serde_json::to_string(&full_snap).expect("ser")).expect("de"),
        full_snap
    );

    let cand = RazerHidrawCandidate {
        hidraw_name: "hidraw0".to_string(),
        dev_path: std::path::PathBuf::from("relative/mock/hidraw0"),
        name: "Razer Viper".to_string(),
        vendor_id: u16::MAX,
        product_id: 0,
        vid_pid: "ffff:0000".to_string(),
        phys_group: "usb-0000/input2".to_string(),
        needs_udev_permission: true,
    };
    assert_eq!(
        serde_json::from_str::<RazerHidrawCandidate>(&serde_json::to_string(&cand).expect("ser")).expect("de"),
        cand
    );
}

#[test]
fn bidi_all_17_c0_c1_and_unicode_whitespace_sanitization() {
    for ch in ALL_17_BIDI {
        assert!(is_bidi_format_char(ch), "missing bidi {ch:?}");
        assert_eq!(sanitize_battery_text(&format!("x{ch}y"), 8), "xy");
        assert_eq!(sanitize_battery_text(&ch.to_string(), 8), "");
    }
    for non_bidi in [
        'a', ' ', '\n', '\r', '\t', '中', '🦀', '\x00', '\x7F', '\u{0085}', '\u{061B}',
        '\u{061D}', '\u{200A}', '\u{2010}', '\u{2029}', '\u{202F}', '\u{205F}', '\u{2061}',
        '\u{2065}', '\u{206A}', '\u{FEFE}', '\u{FFFD}',
    ] {
        assert!(!is_bidi_format_char(non_bidi), "false positive {non_bidi:?}");
    }

    let mut ctrl_count = 0_usize;
    for ch in ('\u{0000}'..='\u{001F}').chain(std::iter::once('\u{007F}')).chain('\u{0080}'..='\u{009F}') {
        ctrl_count += 1;
        let expected = if matches!(ch, '\t' | '\n' | '\u{000B}' | '\u{000C}' | '\r' | '\u{0085}') { "a b" } else { "ab" };
        assert_eq!(sanitize_battery_text(&format!("a{ch}b"), 8), expected, "ctrl {ch:?}");
    }
    assert_eq!(ctrl_count, 65);
    assert_eq!(sanitize_battery_text("\u{00A0}\u{2003}a\u{2028}b\u{2029}c\u{3000}\t\r\nd  ", 16), "a b c d");
    assert_eq!(sanitize_battery_text("abc", 0), "");
    assert_eq!(sanitize_battery_text("", 8), "");
    assert_eq!(sanitize_battery_text("ab cd", 3), "ab");
    assert_eq!(sanitize_battery_text("你好世界", 2), "你好");
    assert_eq!(sanitize_battery_text("🦀é你", 2), "🦀é");
    assert_eq!(sanitize_battery_text("\x00\u{200B}🦀", 1), "🦀");
}

#[test]
fn mac_normalization_and_embedded_extraction_edge_cases() {
    assert_eq!(normalize_mac_key("aabbccddeeff"), Some("AABBCCDDEEFF".to_string()));
    assert_eq!(normalize_mac_key("  aa:bb:cc:dd:ee:ff  "), Some("AABBCCDDEEFF".to_string()));
    assert_eq!(normalize_mac_key("aa_bb_cc_dd_ee_ff"), Some("AABBCCDDEEFF".to_string()));
    for bad in ["aa:bb:cc:dd:ee", "aa:bb:cc:dd:ee:ff:00", "zz:bb:cc:dd:ee:ff", ""] {
        assert_eq!(normalize_mac_key(bad), None, "bad={bad:?}");
    }
    // Mixed separators are uniformly rejected in both standalone and embedded MAC parsers.
    assert_eq!(normalize_mac_key("1a:2b-3c:4d-5e:6f"), None);
    assert_eq!(extract_embedded_mac("1a:2b-3c:4d-5e:6f"), None);
    assert_eq!(extract_embedded_mac(""), None);
    assert_eq!(extract_embedded_mac("1a:2b:3c:4d:5e:6"), None);
    assert_eq!(extract_embedded_mac("🦀无线-11_22_33_44_55_66-🔋"), Some("11:22:33:44:55:66".to_string()));
    assert_eq!(extract_embedded_mac("first=aa-bb-cc-dd-ee-ff second=11:22:33:44:55:66"), Some("AA:BB:CC:DD:EE:FF".to_string()));
    assert_eq!(extract_embedded_mac("dev_gg:11:22:33:44:55_end"), None);
}

#[test]
fn device_name_normalization_generic_filter_and_vendor_composition() {
    assert_eq!(normalize_device_name("  Logitech, MX-Master 3S! "), "logitech mx master 3s");
    assert_eq!(normalize_device_name("Straße\u{200B}Pro"), "straße pro");
    assert_eq!(normalize_device_name("İzmir"), "i\u{307}zmir");
    assert_eq!(normalize_device_name("!!!---   "), "");
    assert_eq!(normalize_device_name(""), "");

    for generic in [
        "", "ab", "abc", "é", "鼠", "mouse", "keyboard", "headset", "headphones", "gamepad",
        "controller", "wireless device", "bluetooth device", "battery", "device",
    ] {
        assert!(is_generic_device_name(generic), "expected generic: {generic:?}");
    }
    assert!(!is_generic_device_name("鼠标") && !is_generic_device_name("mouse pro") && !is_generic_device_name("mx master 3s"));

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
        ("  INPUT-MOUSE  ", "Keyboard Name", WirelessDeviceKind::Mouse),
        ("input-keyboard", "Viper Mouse", WirelessDeviceKind::Keyboard),
        ("audio-headphones", "Unknown", WirelessDeviceKind::Headset),
        ("input-gaming", "Unknown", WirelessDeviceKind::Gamepad),
        ("input-tablet", "Unknown", WirelessDeviceKind::Tablet),
        ("audio-speakers", "Unknown", WirelessDeviceKind::Speaker),
        ("phone-symbolic", "Unknown", WirelessDeviceKind::Phone),
        ("battery", "Garmin Watch", WirelessDeviceKind::Wearable),
        ("", "Unclassified", WirelessDeviceKind::Other),
    ];
    for (icon, name, expected) in bluez_cases {
        assert_eq!(infer_bluez_device_kind(icon, name), expected, "icon={icon:?} name={name:?}");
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
        ("HID_ID=bad:line\nPRODUCT=3/046d/c547/100\n", Some("046d:c547")),
        ("DRIVER=hid\nPRODUCT=3/046d/c547/100\nHID_ID=0003:00001532:000000B7\n", Some("046d:c547")),
    ];
    for (uevent, expected) in cases {
        assert_eq!(extract_vid_pid_from_uevent(uevent).as_deref(), expected, "uevent={uevent:?}");
    }
}

#[test]
fn dedup_matching_matrix_backfill_and_priority_order() {
    assert!(deduplicate_battery_devices(vec![]).is_empty());

    // Matching normalized MAC collapses even when VID:PID differs; higher priority source wins.
    let mut bluez = sample_device("bz:1", "Headset", WirelessBatterySource::BluezBattery1, Some(55));
    bluez.mac_address = Some("aa-bb-cc-dd-ee-ff".to_string());
    bluez.kind = WirelessDeviceKind::Headset;
    bluez.charging_state = WirelessChargingState::Discharging;
    bluez.vid_pid = Some("1111:2222".to_string());

    let mut sysfs = sample_device("sys:1", "Headset", WirelessBatterySource::SysfsPowerSupply, Some(60));
    sysfs.mac_address = Some("AA:BB:CC:DD:EE:FF".to_string());
    sysfs.vid_pid = Some("3333:4444".to_string());
    sysfs.dev_path = Some("/sys/class/power_supply/hid-1".to_string());

    let res = deduplicate_battery_devices(vec![bluez, sysfs]);
    assert_eq!(res.len(), 1);
    assert_eq!((res[0].source, res[0].percent), (WirelessBatterySource::SysfsPowerSupply, Some(60)));
    assert_eq!((res[0].kind, res[0].charging_state), (WirelessDeviceKind::Headset, WirelessChargingState::Discharging));
    assert_eq!(res[0].vid_pid.as_deref(), Some("3333:4444"));

    // Reverse branch: existing higher-priority winner backfills missing metadata from loser.
    let mut winner = sample_device("razer:w", "Viper V3", WirelessBatterySource::RazerHidraw, Some(88));
    winner.vid_pid = Some(" 1532:00C0 ".to_string());
    let mut loser = sample_device("upower:l", "Viper V3", WirelessBatterySource::UPower, Some(40));
    loser.vid_pid = Some("1532:00c0".to_string());
    loser.kind = WirelessDeviceKind::Mouse;
    loser.charging_state = WirelessChargingState::Full;
    loser.mac_address = Some("12:34:56:78:9a:bc".to_string());
    loser.dev_path = Some("/dev/hidraw9".to_string());
    let backfilled = deduplicate_battery_devices(vec![winner, loser]);
    assert_eq!(backfilled.len(), 1);
    assert_eq!((backfilled[0].percent, backfilled[0].kind, backfilled[0].charging_state), (Some(88), WirelessDeviceKind::Mouse, WirelessChargingState::Full));
    assert_eq!(backfilled[0].mac_address.as_deref(), Some("12:34:56:78:9a:bc"));
    assert_eq!(backfilled[0].dev_path.as_deref(), Some("/dev/hidraw9"));

    // Embedded MAC in dev_path matches across sources in either direction.
    let mut mac_holder = sample_device("bz:m", "Device", WirelessBatterySource::BluezBattery1, None);
    mac_holder.mac_address = Some("10:20:30:40:50:60".to_string());
    let mut path_holder = sample_device("up:p", "Mouse", WirelessBatterySource::UPower, Some(33));
    path_holder.dev_path = Some("/sys/power/hid-10:20:30:40:50:60-battery".to_string());
    assert_eq!(deduplicate_battery_devices(vec![mac_holder.clone(), path_holder.clone()]).len(), 1);
    assert_eq!(deduplicate_battery_devices(vec![path_holder, mac_holder]).len(), 1);

    // Sysfs tail match requires `upower:` id prefix and non-empty basename; generic names stay separate.
    let mut tail_a = sample_device("upower:t", "Mouse", WirelessBatterySource::UPower, Some(50));
    tail_a.dev_path = Some("/org/freedesktop/UPower/hidpp_battery_0".to_string());
    let mut tail_b = sample_device("sysfs:t", "Keyboard", WirelessBatterySource::SysfsPowerSupply, None);
    tail_b.dev_path = Some("/sys/class/power_supply/hidpp_battery_0".to_string());
    assert_eq!(deduplicate_battery_devices(vec![tail_a, tail_b.clone()]).len(), 1);
    let mut non_upower = sample_device("bz:t", "Mouse", WirelessBatterySource::BluezBattery1, Some(50));
    non_upower.dev_path = Some("/a/b/hidpp_battery_0".to_string());
    assert_eq!(deduplicate_battery_devices(vec![non_upower, tail_b]).len(), 2);
    let gen_a = sample_device("upower:g", "Mouse", WirelessBatterySource::UPower, Some(20));
    let gen_b = sample_device("bluez:g", "Mouse", WirelessBatterySource::BluezBattery1, Some(90));
    assert_eq!(deduplicate_battery_devices(vec![gen_a, gen_b]).len(), 2);
}

#[test]
fn sort_battery_devices_bounds_case_and_tie_breakers() {
    let mut empty: Vec<WirelessBatteryDevice> = vec![];
    sort_battery_devices(&mut empty);
    assert!(empty.is_empty());

    let mut list = vec![
        sample_device("id:none", "AAA", WirelessBatterySource::UPower, None),
        sample_device("id:255", "ZZZ", WirelessBatterySource::UPower, Some(u8::MAX)),
        sample_device("id:lower", "beta", WirelessBatterySource::UPower, Some(50)),
        sample_device("id:upper", "Beta", WirelessBatterySource::UPower, Some(50)),
        sample_device("id:b", "Gamma", WirelessBatterySource::UPower, Some(0)),
        sample_device("id:a", "Gamma", WirelessBatterySource::UPower, Some(0)),
    ];
    sort_battery_devices(&mut list);
    let ids: Vec<&str> = list.iter().map(|d| d.id.as_str()).collect();
    assert_eq!(ids, vec!["id:a", "id:b", "id:upper", "id:lower", "id:255", "id:none"]);
}
