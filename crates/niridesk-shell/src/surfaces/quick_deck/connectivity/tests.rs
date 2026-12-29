//! Pure-Rust unit tests for `quick_deck::connectivity` sanitization, formatting, and signatures.

use niridesk_design::validate_single_language_copy;
use niridesk_ipc::UiLocale;
use niridesk_sys::text_sanitize::is_bidi_or_invisible_format;
use niridesk_sys::{
    BluetoothDeviceInfo, NetworkStatus, WirelessBatteryDevice, WirelessBatterySource,
    WirelessChargingState, WirelessDeviceKind,
};

use super::drawers::{
    format_bluetooth_device_row, format_bluetooth_tile_subtitle, format_wifi_tile_subtitle,
    sanitize_device_display_name,
};
use super::wireless_batteries::compute_wireless_batteries_signature;

const ALL_17_BIDI: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}',
    '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
    '\u{FEFF}',
];

fn sample_net_status(
    wifi_enabled: bool,
    connected: bool,
    active_ssid: Option<&str>,
) -> NetworkStatus {
    NetworkStatus {
        nm_state: if connected { 70 } else { 20 },
        connected,
        connectivity: if connected { 4 } else { 1 },
        primary_connection_type: if active_ssid.is_some() {
            "802-11-wireless"
        } else if connected {
            "802-3-ethernet"
        } else {
            ""
        }
        .to_string(),
        wifi_enabled,
        wifi_hardware_enabled: true,
        active_ssid: active_ssid.map(str::to_string),
        vpn_active: false,
        active_vpn_names: Vec::new(),
    }
}

fn sample_bt_device(name: &str, connected: bool, battery_percent: Option<u8>) -> BluetoothDeviceInfo {
    BluetoothDeviceInfo {
        object_path: "/org/bluez/hci0/dev_01".to_string(),
        address: "AA:BB:CC:DD:EE:FF".to_string(),
        name: name.to_string(),
        icon: "input-mouse".to_string(),
        paired: true,
        trusted: true,
        connected,
        battery_percent,
    }
}

fn sample_wireless_device(id: &str) -> WirelessBatteryDevice {
    WirelessBatteryDevice {
        id: id.to_string(),
        name: "Wireless Mouse".to_string(),
        kind: WirelessDeviceKind::Mouse,
        source: WirelessBatterySource::RazerHidraw,
        percent: Some(75),
        charging_state: WirelessChargingState::Discharging,
        level: None,
        needs_udev_permission: false,
        dev_path: Some("/dev/hidraw0".to_string()),
        vid_pid: Some("1532:00b2".to_string()),
        mac_address: Some("11:22:33:44:55:66".to_string()),
    }
}

#[test]
fn sanitize_device_display_name_strips_all_17_bidi_controls_and_collapses_whitespace() {
    for ch in ALL_17_BIDI {
        assert!(is_bidi_or_invisible_format(ch));
        assert_eq!(sanitize_device_display_name(&ch.to_string()), "");
        assert_eq!(sanitize_device_display_name(&format!("A{ch}B")), "AB");
    }

    assert_eq!(
        sanitize_device_display_name("  \u{202E}Corp\x07\t Wi-Fi \u{2066}5G\u{200F}\n "),
        "Corp Wi-Fi 5G"
    );
    // Unlike `apply_live::sanitize_theme_err_token`, `sanitize_single_line` checks
    // `is_whitespace()` before `is_control()`, so VT/FF/NEL separate tokens cleanly.
    assert_eq!(sanitize_device_display_name("Lab\x0BWiFi"), "Lab WiFi");
    assert_eq!(sanitize_device_display_name("Lab\x0CWiFi"), "Lab WiFi");
    assert_eq!(sanitize_device_display_name("Lab\u{0085}WiFi"), "Lab WiFi");
    assert_eq!(sanitize_device_display_name("A\u{00A0}\u{3000}\r\n\tB"), "A B");
    assert_eq!(sanitize_device_display_name("\u{202A}\x00\x1B\x7F\u{009F}\t"), "");
    assert_eq!(sanitize_device_display_name("家里的路由器"), "家里的路由器");
    assert_eq!(sanitize_device_display_name("Café 5G · 📶"), "Café 5G · 📶");
    assert_eq!(sanitize_device_display_name("\x1B[31mAP\x1B[0m"), "[31mAP[0m");

    // Device names use `usize::MAX`, so long SSIDs/names are not truncated.
    let long_name = "X".repeat(200);
    assert_eq!(sanitize_device_display_name(&long_name), long_name);
    assert_eq!(sanitize_device_display_name(&sanitize_device_display_name("  \u{202E}A\t\tB\x07 ")), "A B");
}

#[test]
fn wifi_tile_subtitle_covers_states_sanitization_and_copy_purity() {
    assert_eq!(format_wifi_tile_subtitle(None, UiLocale::ZhCn), "正在检测…");
    assert_eq!(format_wifi_tile_subtitle(None, UiLocale::EnUs), "Detecting…");

    // `wifi_enabled == false` always takes precedence over `connected` and `active_ssid`.
    let off_with_stale_ssid = sample_net_status(false, true, Some("ShouldStayHidden"));
    assert_eq!(
        format_wifi_tile_subtitle(Some(&off_with_stale_ssid), UiLocale::ZhCn),
        "无线已关闭"
    );
    assert_eq!(
        format_wifi_tile_subtitle(Some(&off_with_stale_ssid), UiLocale::EnUs),
        "Wi-Fi Off"
    );

    let off_hw = NetworkStatus {
        wifi_hardware_enabled: false,
        ..sample_net_status(false, false, None)
    };
    assert_eq!(format_wifi_tile_subtitle(Some(&off_hw), UiLocale::ZhCn), "无线已关闭");
    assert_eq!(format_wifi_tile_subtitle(Some(&off_hw), UiLocale::EnUs), "Wi-Fi Off");

    // Valid SSID is sanitized and shown verbatim in both locales.
    let active = sample_net_status(true, true, Some("  \u{202E}Office\x1b\r\nNet  "));
    assert_eq!(format_wifi_tile_subtitle(Some(&active), UiLocale::ZhCn), "Office Net");
    assert_eq!(format_wifi_tile_subtitle(Some(&active), UiLocale::EnUs), "Office Net");

    let cjk = sample_net_status(true, true, Some("家里的路由器"));
    assert_eq!(format_wifi_tile_subtitle(Some(&cjk), UiLocale::ZhCn), "家里的路由器");

    // Stale SSID must stay hidden when `connected` is false.
    let stale_disconnected = sample_net_status(true, false, Some("AssocSSID"));
    assert_eq!(
        format_wifi_tile_subtitle(Some(&stale_disconnected), UiLocale::ZhCn),
        "未连接"
    );
    assert_eq!(
        format_wifi_tile_subtitle(Some(&stale_disconnected), UiLocale::EnUs),
        "Disconnected"
    );

    // Blank/control-only/empty SSID falls back to wired (ethernet), generic connected, or disconnected.
    for fallback_ssid in [None, Some(""), Some("\u{202E}\x00\t  ")] {
        let wired = NetworkStatus {
            primary_connection_type: "802-3-ethernet".to_string(),
            ..sample_net_status(true, true, fallback_ssid)
        };
        assert_eq!(
            format_wifi_tile_subtitle(Some(&wired), UiLocale::ZhCn),
            "有线网络在线"
        );
        assert_eq!(
            format_wifi_tile_subtitle(Some(&wired), UiLocale::EnUs),
            "Wired Connected"
        );

        let non_eth = NetworkStatus {
            primary_connection_type: "802-11-wireless".to_string(),
            ..sample_net_status(true, true, fallback_ssid)
        };
        assert_eq!(
            format_wifi_tile_subtitle(Some(&non_eth), UiLocale::ZhCn),
            "已连接"
        );
        assert_eq!(
            format_wifi_tile_subtitle(Some(&non_eth), UiLocale::EnUs),
            "Connected"
        );

        let unknown_type = NetworkStatus {
            primary_connection_type: String::new(),
            ..sample_net_status(true, true, fallback_ssid)
        };
        assert_eq!(
            format_wifi_tile_subtitle(Some(&unknown_type), UiLocale::ZhCn),
            "已连接"
        );
        assert_eq!(
            format_wifi_tile_subtitle(Some(&unknown_type), UiLocale::EnUs),
            "Connected"
        );

        let disc = sample_net_status(true, false, fallback_ssid);
        assert_eq!(format_wifi_tile_subtitle(Some(&disc), UiLocale::ZhCn), "未连接");
        assert_eq!(format_wifi_tile_subtitle(Some(&disc), UiLocale::EnUs), "Disconnected");
    }

    // All localized chrome fallback strings obey single-language copy purity.
    for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
        for status in [
            None,
            Some(sample_net_status(false, false, None)),
            Some(sample_net_status(true, true, None)),
            Some(NetworkStatus {
                primary_connection_type: "tun".to_string(),
                ..sample_net_status(true, true, None)
            }),
            Some(sample_net_status(true, false, None)),
        ] {
            let text = format_wifi_tile_subtitle(status.as_ref(), loc);
            assert_eq!(validate_single_language_copy(loc, &text), Ok(()), "bad copy: {text:?}");
        }
    }
}

#[test]
fn bluetooth_tile_subtitle_covers_power_selection_clamping_and_copy_purity() {
    assert_eq!(format_bluetooth_tile_subtitle(false, &[], UiLocale::ZhCn), "已关闭");
    assert_eq!(format_bluetooth_tile_subtitle(false, &[], UiLocale::EnUs), "Off");
    assert_eq!(
        format_bluetooth_tile_subtitle(true, &[], UiLocale::ZhCn),
        "已开启 · 未连接"
    );
    assert_eq!(
        format_bluetooth_tile_subtitle(true, &[], UiLocale::EnUs),
        "On · Idle"
    );

    let idle_only = [sample_bt_device("Keyboard", false, Some(90))];
    assert_eq!(
        format_bluetooth_tile_subtitle(true, &idle_only, UiLocale::EnUs),
        "On · Idle"
    );
    assert_eq!(
        format_bluetooth_tile_subtitle(false, &idle_only, UiLocale::ZhCn),
        "已关闭"
    );

    // Selects the first connected device in slice order, skipping disconnected ones.
    let mixed = [
        sample_bt_device("IgnoredOff", false, Some(10)),
        sample_bt_device("Mouse\u{202D}\x07Pro", true, Some(150)),
        sample_bt_device("SecondOn", true, Some(50)),
    ];
    assert_eq!(
        format_bluetooth_tile_subtitle(true, &mixed, UiLocale::EnUs),
        "MousePro · 100%"
    );
    assert_eq!(
        format_bluetooth_tile_subtitle(true, &mixed, UiLocale::ZhCn),
        "MousePro · 100%"
    );

    // `powered == false` always takes precedence over stale `connected == true` entries.
    let stale_connected = [sample_bt_device("Headset", true, Some(42))];
    assert_eq!(
        format_bluetooth_tile_subtitle(false, &stale_connected, UiLocale::ZhCn),
        "已关闭"
    );
    assert_eq!(
        format_bluetooth_tile_subtitle(false, &stale_connected, UiLocale::EnUs),
        "Off"
    );

    // Battery boundaries: None omits suffix, 0 and 100 stay exact, u8::MAX clamps to 100.
    assert_eq!(
        format_bluetooth_tile_subtitle(true, &[sample_bt_device("Buds", true, None)], UiLocale::EnUs),
        "Buds"
    );
    assert_eq!(
        format_bluetooth_tile_subtitle(true, &[sample_bt_device("Buds", true, Some(0))], UiLocale::ZhCn),
        "Buds · 0%"
    );
    assert_eq!(
        format_bluetooth_tile_subtitle(true, &[sample_bt_device("Buds", true, Some(u8::MAX))], UiLocale::EnUs),
        "Buds · 100%"
    );

    // Empty/control-only sanitized names fall back to a localized label instead of " · 75%".
    assert_eq!(
        format_bluetooth_tile_subtitle(true, &[sample_bt_device("\u{202E}\x00", true, Some(75))], UiLocale::ZhCn),
        "已连接 · 75%"
    );
    assert_eq!(
        format_bluetooth_tile_subtitle(true, &[sample_bt_device("\u{202E}\x00", true, Some(75))], UiLocale::EnUs),
        "Connected · 75%"
    );
    assert_eq!(
        format_bluetooth_tile_subtitle(true, &[sample_bt_device("\u{202E}\x00", true, None)], UiLocale::ZhCn),
        "已连接"
    );
    assert_eq!(
        format_bluetooth_tile_subtitle(true, &[sample_bt_device("\u{202E}\x00", true, None)], UiLocale::EnUs),
        "Connected"
    );

    for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
        for (powered, devs) in [
            (false, Vec::new()),
            (true, Vec::new()),
            (true, vec![sample_bt_device("\u{202E}\x00", true, Some(75))]),
            (true, vec![sample_bt_device("\u{202E}\x00", true, None)]),
        ] {
            let text = format_bluetooth_tile_subtitle(powered, &devs, loc);
            assert_eq!(validate_single_language_copy(loc, &text), Ok(()), "bad copy: {text:?}");
        }
    }
}

#[test]
fn bluetooth_device_row_formats_status_battery_clamping_and_locales() {
    let conn_over = sample_bt_device("Mouse\u{202D}\x07Pro", true, Some(150));
    assert_eq!(
        format_bluetooth_device_row(&conn_over, UiLocale::ZhCn),
        "● MousePro · 电量 100%"
    );
    assert_eq!(
        format_bluetooth_device_row(&conn_over, UiLocale::EnUs),
        "● MousePro · 100%"
    );
    assert_eq!(
        validate_single_language_copy(
            UiLocale::EnUs,
            &format_bluetooth_device_row(&conn_over, UiLocale::EnUs)
        ),
        Ok(())
    );

    let disc_zero = sample_bt_device("  Pad\r\n1 ", false, Some(0));
    assert_eq!(
        format_bluetooth_device_row(&disc_zero, UiLocale::ZhCn),
        "○ Pad 1 · 电量 0%"
    );
    assert_eq!(
        format_bluetooth_device_row(&disc_zero, UiLocale::EnUs),
        "○ Pad 1 · 0%"
    );

    let conn_no_bat = sample_bt_device("Speaker", true, None);
    assert_eq!(format_bluetooth_device_row(&conn_no_bat, UiLocale::ZhCn), "● Speaker");
    assert_eq!(format_bluetooth_device_row(&conn_no_bat, UiLocale::EnUs), "● Speaker");

    let disc_no_bat = sample_bt_device("Keyboard", false, None);
    assert_eq!(format_bluetooth_device_row(&disc_no_bat, UiLocale::ZhCn), "○ Keyboard");
    assert_eq!(format_bluetooth_device_row(&disc_no_bat, UiLocale::EnUs), "○ Keyboard");

    let disc_max = sample_bt_device("GamePad", false, Some(u8::MAX));
    assert_eq!(
        format_bluetooth_device_row(&disc_max, UiLocale::ZhCn),
        "○ GamePad · 电量 100%"
    );

    let stripped_only = sample_bt_device("\u{202E}\x00", true, None);
    assert_eq!(format_bluetooth_device_row(&stripped_only, UiLocale::EnUs), "● ");
}

#[test]
fn wireless_batteries_signature_tracks_all_rendered_fields_and_ignores_extra_metadata() {
    let empty_zh = compute_wireless_batteries_signature(&[], UiLocale::ZhCn);
    let empty_en = compute_wireless_batteries_signature(&[], UiLocale::EnUs);
    assert_eq!(empty_zh, compute_wireless_batteries_signature(&[], UiLocale::ZhCn));
    assert_ne!(empty_zh, empty_en);

    let base = sample_wireless_device("d1");
    let base_sig = compute_wireless_batteries_signature(std::slice::from_ref(&base), UiLocale::ZhCn);
    assert_eq!(
        base_sig,
        compute_wireless_batteries_signature(std::slice::from_ref(&base), UiLocale::ZhCn)
    );
    assert_ne!(base_sig, empty_zh);
    assert_ne!(
        base_sig,
        compute_wireless_batteries_signature(std::slice::from_ref(&base), UiLocale::EnUs)
    );

    // Every rendered field must perturb the signature.
    let diff_id = WirelessBatteryDevice { id: "d2".to_string(), ..base.clone() };
    let diff_name = WirelessBatteryDevice { name: "Other".to_string(), ..base.clone() };
    let diff_kind = WirelessBatteryDevice { kind: WirelessDeviceKind::Keyboard, ..base.clone() };
    let diff_source = WirelessBatteryDevice { source: WirelessBatterySource::UPower, ..base.clone() };
    let diff_level = WirelessBatteryDevice {
        level: Some(niridesk_sys::WirelessBatteryLevel::Low),
        ..base.clone()
    };
    let diff_pct_none = WirelessBatteryDevice { percent: None, ..base.clone() };
    let diff_pct_val = WirelessBatteryDevice { percent: Some(74), ..base.clone() };
    let diff_udev = WirelessBatteryDevice { needs_udev_permission: true, ..base.clone() };
    for (label, dev) in [
        ("id", diff_id),
        ("name", diff_name),
        ("kind", diff_kind),
        ("source", diff_source),
        ("level", diff_level),
        ("percent=None", diff_pct_none),
        ("percent=74", diff_pct_val),
        ("needs_udev_permission", diff_udev),
    ] {
        assert_ne!(
            base_sig,
            compute_wireless_batteries_signature(std::slice::from_ref(&dev), UiLocale::ZhCn),
            "signature ignored {label}"
        );
    }

    // Percent is clamped to 0..=100 before hashing so 100, 101, and u8::MAX share one signature.
    let pct_99 = WirelessBatteryDevice { percent: Some(99), ..base.clone() };
    let pct_100 = WirelessBatteryDevice { percent: Some(100), ..base.clone() };
    let pct_101 = WirelessBatteryDevice { percent: Some(101), ..base.clone() };
    let pct_max = WirelessBatteryDevice { percent: Some(u8::MAX), ..base.clone() };
    let sig_100 = compute_wireless_batteries_signature(&[pct_100], UiLocale::EnUs);
    assert_eq!(sig_100, compute_wireless_batteries_signature(&[pct_101], UiLocale::EnUs));
    assert_eq!(sig_100, compute_wireless_batteries_signature(&[pct_max], UiLocale::EnUs));
    assert_ne!(sig_100, compute_wireless_batteries_signature(&[pct_99], UiLocale::EnUs));

    // All 5 charging states produce distinct signatures.
    let state_sigs: Vec<u64> = [
        WirelessChargingState::Unknown,
        WirelessChargingState::Charging,
        WirelessChargingState::Discharging,
        WirelessChargingState::Full,
        WirelessChargingState::NotCharging,
    ]
    .into_iter()
    .map(|charging_state| {
        let dev = WirelessBatteryDevice { charging_state, ..base.clone() };
        compute_wireless_batteries_signature(&[dev], UiLocale::ZhCn)
    })
    .collect();
    for i in 0..state_sigs.len() {
        for j in (i + 1)..state_sigs.len() {
            assert_ne!(state_sigs[i], state_sigs[j], "collision between states {i} and {j}");
        }
    }

    // Device order matters.
    let second = sample_wireless_device("d2");
    assert_ne!(
        compute_wireless_batteries_signature(&[base.clone(), second.clone()], UiLocale::ZhCn),
        compute_wireless_batteries_signature(&[second, base.clone()], UiLocale::ZhCn)
    );

    // Unrendered transport metadata (`dev_path`, `vid_pid`, `mac_address`) intentionally
    // does not trigger unnecessary widget rebuilds.
    let same_rendered = WirelessBatteryDevice {
        dev_path: Some("/dev/hidraw9".to_string()),
        vid_pid: Some("046d:c547".to_string()),
        mac_address: Some("FF:EE:DD:CC:BB:AA".to_string()),
        ..base
    };
    assert_eq!(
        base_sig,
        compute_wireless_batteries_signature(&[same_rendered], UiLocale::ZhCn)
    );
}

#[test]
fn wifi_tile_subtitle_treats_every_bidi_only_ssid_as_blank() {
    for ch in ALL_17_BIDI {
        let bidi_only = ch.to_string();
        let wired = NetworkStatus {
            primary_connection_type: "802-3-ethernet".to_string(),
            ..sample_net_status(true, true, Some(&bidi_only))
        };
        assert_eq!(
            format_wifi_tile_subtitle(Some(&wired), UiLocale::ZhCn),
            "有线网络在线",
            "bidi char U+{:04X} was not treated as blank",
            ch as u32
        );
        assert_eq!(
            format_wifi_tile_subtitle(Some(&wired), UiLocale::EnUs),
            "Wired Connected"
        );

        let wireless = sample_net_status(true, true, Some(&bidi_only));
        assert_eq!(
            format_wifi_tile_subtitle(Some(&wireless), UiLocale::EnUs),
            "Connected"
        );
    }

    let c1_and_ansi = sample_net_status(true, true, Some("\u{0080}\u{009B}Café\u{00AD}\u{009F}"));
    let rendered = format_wifi_tile_subtitle(Some(&c1_and_ansi), UiLocale::EnUs);
    assert!(!rendered.chars().any(|c| c.is_control()));
    assert!(rendered.contains("Café"));
}

#[test]
fn bluetooth_device_row_strips_all_bidi_and_preserves_unicode_and_boundaries() {
    for ch in ALL_17_BIDI {
        let dev = sample_bt_device(&format!("A{ch}B"), true, Some(50));
        assert_eq!(
            format_bluetooth_device_row(&dev, UiLocale::EnUs),
            "● AB · 50%",
            "bidi char U+{:04X} leaked into row",
            ch as u32
        );
        let blank_dev = sample_bt_device(&ch.to_string(), false, Some(1));
        assert_eq!(
            format_bluetooth_device_row(&blank_dev, UiLocale::ZhCn),
            "○  · 电量 1%"
        );
    }

    let unicode = sample_bt_device("机械键盘 · ⌨️", true, Some(99));
    assert_eq!(
        format_bluetooth_device_row(&unicode, UiLocale::ZhCn),
        "● 机械键盘 · ⌨️ · 电量 99%"
    );
    let boundary_100 = sample_bt_device("Pad", false, Some(100));
    let boundary_101 = sample_bt_device("Pad", false, Some(101));
    assert_eq!(
        format_bluetooth_device_row(&boundary_100, UiLocale::EnUs),
        "○ Pad · 100%"
    );
    assert_eq!(
        format_bluetooth_device_row(&boundary_101, UiLocale::EnUs),
        "○ Pad · 100%"
    );
}

#[test]
fn wireless_batteries_signature_handles_unicode_bidi_and_percent_boundaries() {
    let mut d_bidi = sample_wireless_device("d-bidi");
    d_bidi.name = "\u{202E}无线鼠标\u{200B}".to_string();
    d_bidi.percent = Some(0);
    let sig_zero = compute_wireless_batteries_signature(&[d_bidi.clone()], UiLocale::ZhCn);
    d_bidi.percent = Some(1);
    let sig_one = compute_wireless_batteries_signature(&[d_bidi.clone()], UiLocale::ZhCn);
    assert_ne!(sig_zero, sig_one);

    // Distinct charging states with None percent remain distinct.
    d_bidi.percent = None;
    d_bidi.charging_state = WirelessChargingState::Charging;
    let sig_chg = compute_wireless_batteries_signature(&[d_bidi.clone()], UiLocale::EnUs);
    d_bidi.charging_state = WirelessChargingState::NotCharging;
    let sig_not_chg = compute_wireless_batteries_signature(&[d_bidi], UiLocale::EnUs);
    assert_ne!(sig_chg, sig_not_chg);
}
