//! Pure-Rust unit tests for `quick_deck::connectivity` sanitization and formatters.

use niridesk_ipc::UiLocale;
use niridesk_sys::{BluetoothDeviceInfo, NetworkStatus};

use super::drawers::{
    format_bluetooth_device_row, format_bluetooth_tile_subtitle, format_wifi_tile_subtitle,
    sanitize_device_display_name,
};

#[test]
fn sanitize_device_display_name_strips_bidi_and_controls() {
    assert_eq!(
        sanitize_device_display_name("  \u{202E}Corp\x07\t Wi-Fi \u{2066}5G\u{200F}\n "),
        "Corp Wi-Fi 5G"
    );
    assert_eq!(sanitize_device_display_name("\u{202A}\x00\t"), "");
    assert_eq!(sanitize_device_display_name("家里的路由器"), "家里的路由器");
}

#[test]
fn connectivity_formatters_sanitize_untrusted_names_and_keep_locale_copy() {
    let status = NetworkStatus {
        nm_state: 70,
        connected: true,
        connectivity: 4,
        primary_connection_type: "802-11-wireless".to_string(),
        wifi_enabled: true,
        wifi_hardware_enabled: true,
        active_ssid: Some("\u{202E}Office\x1bNet".to_string()),
        vpn_active: false,
        active_vpn_names: Vec::new(),
    };
    assert_eq!(
        format_wifi_tile_subtitle(Some(&status), UiLocale::ZhCn),
        "OfficeNet"
    );

    let blank_ssid = NetworkStatus {
        active_ssid: Some("\u{202E}\x00".to_string()),
        ..status
    };
    assert_eq!(
        format_wifi_tile_subtitle(Some(&blank_ssid), UiLocale::EnUs),
        "Wired Connected"
    );

    let dev = BluetoothDeviceInfo {
        object_path: "/org/bluez/hci0/dev_01".to_string(),
        address: "AA:BB:CC:DD:EE:FF".to_string(),
        name: "Mouse\u{202D}\x07Pro".to_string(),
        icon: "input-mouse".to_string(),
        paired: true,
        trusted: true,
        connected: true,
        battery_percent: Some(150),
    };
    assert_eq!(
        format_bluetooth_tile_subtitle(true, std::slice::from_ref(&dev), UiLocale::EnUs),
        "MousePro · 100%"
    );
    assert_eq!(
        format_bluetooth_device_row(&dev, UiLocale::ZhCn),
        "● MousePro · 电量 100%"
    );
}
