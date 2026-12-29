//! Unit tests for `wireless_battery::types` normalization, uevent parsing, and deduplication.
//!
//! Covers edge cases not exercised by integration fixtures in `wireless_battery/tests.rs`.
//! Pure in-memory assertions with zero filesystem, D-Bus, or `hidraw` side effects.

use std::collections::HashSet;

use super::{
    DBUS_PROBE_TIMEOUT, EXCLUDED_MOTHERBOARD_VID_PIDS, KNOWN_WIRELESS_PERIPHERAL_VENDORS,
    MAX_BATTERY_NAME_CHARS, MAX_BATTERY_PATH_CHARS, PERIPHERAL_POWER_SUPPLY_PREFIXES,
    UnreportedWirelessPeripheral, WIRELESS_PRODUCT_KEYWORDS, WirelessBatteryDevice,
    WirelessBatterySnapshot, WirelessBatterySource, WirelessChargingState, WirelessDeviceKind,
    compose_vendor_model_name, deduplicate_battery_devices, extract_embedded_mac,
    extract_vid_pid_from_uevent, infer_bluez_device_kind, infer_device_kind_from_text,
    is_bidi_format_char, is_generic_device_name, normalize_device_name, normalize_mac_key,
    sanitize_battery_text, sort_battery_devices,
};

type KindIconCase = (WirelessDeviceKind, &'static str, &'static str);
type SourcePriorityCase = (WirelessBatterySource, u8, &'static str);
type KindTextCase = (&'static str, WirelessDeviceKind);
type BluezKindCase = (&'static str, &'static str, WirelessDeviceKind);
type VendorModelCase = (
    &'static str,
    &'static str,
    &'static str,
    &'static str,
    &'static str,
);
type UeventCase = (&'static str, Option<&'static str>);

const ALL_17_BIDI: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}',
    '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
    '\u{FEFF}',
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
        level: None,
        needs_udev_permission: false,
        dev_path: None,
        vid_pid: None,
        mac_address: None,
    }
}

#[test]
fn embedded_mac_handles_utf8_prefix_and_rejects_mixed_separators() {
    assert_eq!(
        normalize_mac_key("aa-bb-cc-dd-ee-ff"),
        Some("AABBCCDDEEFF".to_string())
    );
    assert_eq!(normalize_mac_key("NOT_A_MAC_123"), None);
    // Multi-byte UTF-8 characters before an embedded MAC must not panic when scanning byte windows.
    let label = "无线鼠标 hid-1a:2b:3c:4d:5e:6f-battery";
    assert_eq!(
        extract_embedded_mac(label),
        Some("1A:2B:3C:4D:5E:6F".to_string())
    );
    // Mixed separators inside a single candidate must not match.
    assert_eq!(extract_embedded_mac("dev_1a:2b-3c:4d-5e:6f"), None);
}

#[test]
fn compose_vendor_model_and_uevent_vid_pid_normalize_cleanly() {
    assert_eq!(
        compose_vendor_model_name("8BitDo", "8BitDo Retro 108 Keyboard", "", ""),
        "8BitDo Retro 108 Keyboard"
    );
    assert_eq!(
        compose_vendor_model_name("Logitech", "MX Master 3S", "", ""),
        "Logitech MX Master 3S"
    );
    assert_eq!(
        compose_vendor_model_name("", "", "  ", "Fallback Name"),
        "Fallback Name"
    );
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
    assert_eq!(
        infer_bluez_device_kind("audio-card", "Unknown"),
        WirelessDeviceKind::Speaker
    );
    assert_eq!(
        infer_bluez_device_kind("", "Keychron K2"),
        WirelessDeviceKind::Keyboard
    );
}

#[test]
fn dedup_keeps_same_source_identical_models_and_backfills_winner_metadata() {
    let mut mouse_a = sample_device(
        "razer:1",
        "Viper V3 Pro",
        WirelessBatterySource::RazerHidraw,
        None,
    );
    mouse_a.vid_pid = Some("1532:00c0".to_string());
    mouse_a.kind = WirelessDeviceKind::Mouse;
    mouse_a.charging_state = WirelessChargingState::Charging;
    mouse_a.mac_address = Some("aa:bb:cc:dd:ee:01".to_string());

    let mut mouse_b = sample_device(
        "razer:2",
        "Viper V3 Pro",
        WirelessBatterySource::RazerHidraw,
        Some(72),
    );
    mouse_b.vid_pid = Some("1532:00c0".to_string());
    mouse_b.mac_address = Some("aa:bb:cc:dd:ee:02".to_string());

    // Two mice from the same source with distinct MACs must stay separate.
    let kept = deduplicate_battery_devices(vec![mouse_a.clone(), mouse_b]);
    assert_eq!(kept.len(), 2);

    // Cross-source entry with readable percent beats unreadable entry and inherits metadata.
    let mut upower_match = sample_device(
        "upower:mouse",
        "Viper V3 Pro",
        WirelessBatterySource::UPower,
        Some(64),
    );
    upower_match.dev_path = Some("/dev/hidraw3".to_string());
    upower_match.mac_address = mouse_a.mac_address.clone();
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
    let mut perm_blocked = sample_device(
        "razer:blocked",
        "Alpha Mouse",
        WirelessBatterySource::RazerHidraw,
        Some(5),
    );
    perm_blocked.needs_udev_permission = true;
    let high = sample_device(
        "upower:high",
        "Beta Mouse",
        WirelessBatterySource::UPower,
        Some(80),
    );
    let low = sample_device(
        "upower:low",
        "Gamma Mouse",
        WirelessBatterySource::UPower,
        Some(15),
    );
    let unknown = sample_device(
        "bluez:unk",
        "Delta Headset",
        WirelessBatterySource::BluezBattery1,
        None,
    );

    let mut list = vec![perm_blocked, high, unknown, low];
    sort_battery_devices(&mut list);
    let ids: Vec<&str> = list.iter().map(|d| d.id.as_str()).collect();
    assert_eq!(
        ids,
        vec!["upower:low", "upower:high", "bluez:unk", "razer:blocked"]
    );
}

#[test]
fn sanitizes_canonical_17_bidi_and_rejects_truncating_uevent_hex() {
    let bidi_all = "\u{061C}\u{200B}\u{200C}\u{200D}\u{200E}\u{200F}\u{202A}\u{202B}\u{202C}\u{202D}\u{202E}\u{2060}\u{2066}\u{2067}\u{2068}\u{2069}\u{FEFF}";
    assert_eq!(
        sanitize_battery_text(&format!("  Razer\t{bidi_all}Viper\n\x1bV3  "), 64),
        "Razer Viper V3"
    );
    assert_eq!(
        compose_vendor_model_name(
            &format!("8BitDo{bidi_all}"),
            "8BitDo\tRetro\x07 108",
            "",
            ""
        ),
        "8BitDo Retro 108"
    );

    // Reject signed hex and values that would silently truncate when cast to `u16`.
    assert_eq!(
        extract_vid_pid_from_uevent("HID_ID=0003:+1532:000000B7\n"),
        None
    );
    assert_eq!(
        extract_vid_pid_from_uevent("HID_ID=0003:00011532:000000B7\n"),
        None
    );
    assert_eq!(
        extract_vid_pid_from_uevent("PRODUCT=3/11532/c547/100\n"),
        None
    );
}

#[test]
fn constants_and_model_const_invariants() {
    const {
        assert!(MAX_BATTERY_NAME_CHARS == 128 && MAX_BATTERY_PATH_CHARS == 512);
        assert!(const_str_eq(
            WirelessDeviceKind::Mouse.icon_name(),
            "input-mouse-symbolic"
        ));
        assert!(const_str_eq(
            WirelessDeviceKind::Keyboard.icon_name(),
            "input-keyboard-symbolic"
        ));
        assert!(const_str_eq(
            WirelessDeviceKind::Headset.icon_name(),
            "audio-headset-symbolic"
        ));
        assert!(const_str_eq(
            WirelessDeviceKind::Gamepad.icon_name(),
            "input-gaming-symbolic"
        ));
        assert!(const_str_eq(
            WirelessDeviceKind::Phone.icon_name(),
            "phone-symbolic"
        ));
        assert!(const_str_eq(
            WirelessDeviceKind::Tablet.icon_name(),
            "input-tablet-symbolic"
        ));
        assert!(const_str_eq(
            WirelessDeviceKind::Speaker.icon_name(),
            "audio-speakers-symbolic"
        ));
        assert!(const_str_eq(
            WirelessDeviceKind::Wearable.icon_name(),
            "battery-good-symbolic"
        ));
        assert!(const_str_eq(
            WirelessDeviceKind::LaptopBattery.icon_name(),
            "battery-good-symbolic"
        ));
        assert!(const_str_eq(
            WirelessDeviceKind::Other.icon_name(),
            "bluetooth-active-symbolic"
        ));
        assert!(WirelessBatterySource::RazerHidraw.dedup_priority() == 0);
        assert!(WirelessBatterySource::UPower.dedup_priority() == 1);
        assert!(WirelessBatterySource::SysfsPowerSupply.dedup_priority() == 2);
        assert!(WirelessBatterySource::BluezBattery1.dedup_priority() == 3);
        assert!(
            is_bidi_format_char('\u{061C}')
                && is_bidi_format_char('\u{202E}')
                && is_bidi_format_char('\u{FEFF}')
        );
        assert!(!is_bidi_format_char('\u{2029}') && !is_bidi_format_char('\u{0085}'));
    }

    assert!(!DBUS_PROBE_TIMEOUT.is_zero());

    let mut seen_vendors = HashSet::new();
    for vid in KNOWN_WIRELESS_PERIPHERAL_VENDORS {
        assert_eq!(vid.len(), 4);
        assert!(
            vid.bytes()
                .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
        );
        assert!(seen_vendors.insert(*vid));
    }
    assert!(seen_vendors.contains("1532"));
    for &(vid, pid) in EXCLUDED_MOTHERBOARD_VID_PIDS {
        assert_eq!((vid.len(), pid.len()), (4, 4));
        assert!(
            vid.bytes()
                .chain(pid.bytes())
                .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
        );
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
        (
            WirelessDeviceKind::Mouse,
            "input-mouse-symbolic",
            "\"mouse\"",
        ),
        (
            WirelessDeviceKind::Keyboard,
            "input-keyboard-symbolic",
            "\"keyboard\"",
        ),
        (
            WirelessDeviceKind::Headset,
            "audio-headset-symbolic",
            "\"headset\"",
        ),
        (
            WirelessDeviceKind::Gamepad,
            "input-gaming-symbolic",
            "\"gamepad\"",
        ),
        (WirelessDeviceKind::Phone, "phone-symbolic", "\"phone\""),
        (
            WirelessDeviceKind::Tablet,
            "input-tablet-symbolic",
            "\"tablet\"",
        ),
        (
            WirelessDeviceKind::Speaker,
            "audio-speakers-symbolic",
            "\"speaker\"",
        ),
        (
            WirelessDeviceKind::Wearable,
            "battery-good-symbolic",
            "\"wearable\"",
        ),
        (
            WirelessDeviceKind::LaptopBattery,
            "battery-good-symbolic",
            "\"laptop_battery\"",
        ),
        (
            WirelessDeviceKind::Other,
            "bluetooth-active-symbolic",
            "\"other\"",
        ),
    ];
    for (kind, icon, json_lit) in kinds {
        assert_eq!(kind.icon_name(), icon);
        assert!(icon.ends_with("-symbolic"));
        let enc = serde_json::to_string(&kind).expect("ser kind");
        assert_eq!(enc, json_lit);
        assert_eq!(
            serde_json::from_str::<WirelessDeviceKind>(&enc).expect("de kind"),
            kind
        );
    }

    let sources: [SourcePriorityCase; 4] = [
        (WirelessBatterySource::RazerHidraw, 0, "\"razer_hidraw\""),
        (WirelessBatterySource::UPower, 1, "\"u_power\""),
        (
            WirelessBatterySource::SysfsPowerSupply,
            2,
            "\"sysfs_power_supply\"",
        ),
        (
            WirelessBatterySource::BluezBattery1,
            3,
            "\"bluez_battery1\"",
        ),
    ];
    for (source, prio, json_lit) in sources {
        assert_eq!(source.dedup_priority(), prio);
        let enc = serde_json::to_string(&source).expect("ser source");
        assert_eq!(enc, json_lit);
        assert_eq!(
            serde_json::from_str::<WirelessBatterySource>(&enc).expect("de source"),
            source
        );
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
        assert_eq!(
            serde_json::from_str::<WirelessChargingState>(&enc).expect("de state"),
            state
        );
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
                let mut d = sample_device(
                    &format!("id:{i}"),
                    &format!("鼠标\u{200B} {i}"),
                    WirelessBatterySource::UPower,
                    pct,
                );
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
        upower_available: false,
    };
    assert_eq!(
        serde_json::from_str::<WirelessBatterySnapshot>(
            &serde_json::to_string(&full_snap).expect("ser")
        )
        .expect("de"),
        full_snap
    );
}

mod normalization;
