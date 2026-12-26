//! Unit tests for `wireless_battery::types` normalization, uevent parsing, and deduplication.
//!
//! Covers edge cases not exercised by integration fixtures in `wireless_battery/tests.rs`.
//! Pure in-memory assertions with zero filesystem, D-Bus, or `hidraw` side effects.

use super::{
    WirelessBatteryDevice, WirelessBatterySource, WirelessChargingState, WirelessDeviceKind,
    compose_vendor_model_name, deduplicate_battery_devices, extract_embedded_mac,
    extract_vid_pid_from_uevent, infer_bluez_device_kind, is_generic_device_name,
    normalize_device_name, normalize_mac_key, sort_battery_devices,
};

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
    use super::sanitize_battery_text;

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
    assert_eq!(extract_vid_pid_from_uevent("HID_ID=0003:+1532:000000B7\n"), None);
    assert_eq!(extract_vid_pid_from_uevent("HID_ID=0003:00011532:000000B7\n"), None);
    assert_eq!(extract_vid_pid_from_uevent("PRODUCT=3/11532/c547/100\n"), None);
}
