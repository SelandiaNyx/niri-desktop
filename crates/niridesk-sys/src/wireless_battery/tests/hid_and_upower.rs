//! Unit tests for UPower mapping, sysfs power supply probing, BlueZ/UPower/sysfs
//! deduplication, and Razer HID++ packet CRC-8/retry handling.

use super::super::bluetooth_batt::*;
use super::super::hidpp_razer::*;
use super::super::sysfs_power::*;
use super::super::types::{
    RAZER_CLASS_POWER, RAZER_CMD_GET_BATTERY_LEVEL, RAZER_CMD_GET_CHARGING_STATUS,
    RAZER_STATUS_BUSY, RAZER_STATUS_OK,
};
use super::super::*;
use super::unique_tmp_dir;
use crate::dbus_services::{BluetoothDeviceInfo, BluetoothSnapshot};
use std::collections::VecDeque;
use std::fs;
use std::io;
use std::time::Duration;

#[derive(Default)]
struct MockRazerTransport {
    sent: Vec<[u8; RAZER_HIDRAW_BUF_LEN]>,
    replies: VecDeque<[u8; RAZER_HIDRAW_BUF_LEN]>,
}

impl MockRazerTransport {
    fn push_reply(&mut self, status: u8, tx_id: u8, cmd_class: u8, cmd_id: u8, arg1: u8) {
        let mut report = [0u8; RAZER_REPORT_LEN];
        report[0] = status;
        report[1] = tx_id;
        report[5] = 0x02;
        report[6] = cmd_class;
        report[7] = cmd_id;
        report[9] = arg1; // arguments[1]
        report[88] = razer_report_crc8(&report);
        let mut buf = [0u8; RAZER_HIDRAW_BUF_LEN];
        buf[1..].copy_from_slice(&report);
        self.replies.push_back(buf);
    }
}

impl RazerFeatureTransport for MockRazerTransport {
    fn send_feature(&mut self, buf: &[u8; RAZER_HIDRAW_BUF_LEN]) -> io::Result<()> {
        assert_eq!(buf[1 + 6], RAZER_CLASS_POWER);
        assert!(buf[1 + 7] == RAZER_CMD_GET_BATTERY_LEVEL || buf[1 + 7] == RAZER_CMD_GET_CHARGING_STATUS);
        self.sent.push(*buf);
        Ok(())
    }

    fn get_feature(&mut self, buf: &mut [u8; RAZER_HIDRAW_BUF_LEN]) -> io::Result<()> {
        let next = self
            .replies
            .pop_front()
            .ok_or_else(|| io::Error::new(io::ErrorKind::UnexpectedEof, "no scripted reply"))?;
        *buf = next;
        Ok(())
    }
}

#[test]
fn maps_upower_device_kinds_states_and_filters_laptop_batteries() {
    assert_eq!(map_upower_device_kind(2), WirelessDeviceKind::LaptopBattery);
    assert_eq!(map_upower_device_kind(5), WirelessDeviceKind::Mouse);
    assert_eq!(map_upower_device_kind(6), WirelessDeviceKind::Keyboard);
    assert_eq!(map_upower_device_kind(8), WirelessDeviceKind::Phone);
    assert_eq!(map_upower_device_kind(10), WirelessDeviceKind::Tablet);
    assert_eq!(map_upower_device_kind(12), WirelessDeviceKind::Gamepad);
    assert_eq!(map_upower_device_kind(13), WirelessDeviceKind::Tablet);
    assert_eq!(map_upower_device_kind(14), WirelessDeviceKind::Mouse);
    assert_eq!(map_upower_device_kind(17), WirelessDeviceKind::Headset);
    assert_eq!(map_upower_device_kind(18), WirelessDeviceKind::Speaker);
    assert_eq!(map_upower_device_kind(19), WirelessDeviceKind::Headset);
    assert_eq!(map_upower_device_kind(26), WirelessDeviceKind::Wearable);
    assert_eq!(map_upower_device_kind(28), WirelessDeviceKind::Other);

    assert_eq!(WirelessDeviceKind::Mouse.icon_name(), "input-mouse-symbolic");
    assert_eq!(WirelessDeviceKind::Keyboard.icon_name(), "input-keyboard-symbolic");
    assert_eq!(WirelessDeviceKind::Headset.icon_name(), "audio-headset-symbolic");
    assert_eq!(WirelessDeviceKind::Gamepad.icon_name(), "input-gaming-symbolic");
    assert_eq!(WirelessDeviceKind::Phone.icon_name(), "phone-symbolic");
    assert_eq!(WirelessDeviceKind::Tablet.icon_name(), "input-tablet-symbolic");
    assert_eq!(WirelessDeviceKind::Speaker.icon_name(), "audio-speakers-symbolic");
    assert_eq!(WirelessDeviceKind::LaptopBattery.icon_name(), "battery-good-symbolic");
    assert_eq!(WirelessDeviceKind::Other.icon_name(), "bluetooth-active-symbolic");

    assert_eq!(map_upower_charging_state(1), WirelessChargingState::Charging);
    assert_eq!(map_upower_charging_state(2), WirelessChargingState::Discharging);
    assert_eq!(map_upower_charging_state(3), WirelessChargingState::Discharging);
    assert_eq!(map_upower_charging_state(4), WirelessChargingState::Full);
    assert_eq!(map_upower_charging_state(5), WirelessChargingState::NotCharging);
    assert_eq!(map_upower_charging_state(6), WirelessChargingState::Discharging);
    assert_eq!(map_upower_charging_state(99), WirelessChargingState::Unknown);

    // DisplayDevice, LinePower (Type=1), !IsPresent, and primary laptop battery (PowerSupply && Type=2) skipped.
    assert!(
        upower_properties_to_device(
            "/org/freedesktop/UPower/devices/DisplayDevice",
            2,
            true,
            true,
            "BAT0",
            "",
            Some(80.0),
            2,
            "",
            "",
            0,
        )
        .is_none()
    );
    assert!(
        upower_properties_to_device(
            "/org/freedesktop/UPower/devices/line_power_AC",
            1,
            true,
            true,
            "AC",
            "",
            Some(100.0),
            0,
            "",
            "",
            0,
        )
        .is_none()
    );
    assert!(
        upower_properties_to_device(
            "/org/freedesktop/UPower/devices/battery_BAT0",
            2,
            true,
            true,
            "BAT0",
            "OEM",
            Some(92.0),
            2,
            "BAT0",
            "1234",
            0,
        )
        .is_none()
    );
    assert!(
        upower_properties_to_device(
            "/org/freedesktop/UPower/devices/mouse_0",
            5,
            false,
            false,
            "MX Master 3S",
            "Logitech",
            Some(50.0),
            2,
            "",
            "",
            0,
        )
        .is_none()
    );

    let dev = upower_properties_to_device(
        "/org/freedesktop/UPower/devices/headset_dev_AA_BB_CC_DD_EE_FF",
        28,
        true,
        false,
        "WH-1000XM5",
        "Sony",
        Some(74.6),
        2,
        "/org/bluez/hci0/dev_AA_BB_CC_DD_EE_FF",
        "AA:BB:CC:DD:EE:FF",
        0,
    )
    .expect("connected wireless headset should be included");
    assert_eq!(dev.name, "Sony WH-1000XM5");
    assert_eq!(dev.kind, WirelessDeviceKind::Headset);
    assert_eq!(dev.percent, Some(75));
    assert_eq!(dev.charging_state, WirelessChargingState::Discharging);
    assert_eq!(dev.mac_address.as_deref(), Some("AA:BB:CC:DD:EE:FF"));
}

#[test]
fn probes_sysfs_power_supply_with_capacity_and_capacity_level() {
    let tmp = unique_tmp_dir("sysfs-ps");

    // Primary laptop battery should be excluded (`scope = System`).
    let bat0 = tmp.join("BAT0");
    fs::create_dir_all(&bat0).unwrap();
    fs::write(bat0.join("type"), "Battery\n").unwrap();
    fs::write(bat0.join("scope"), "System\n").unwrap();
    fs::write(bat0.join("capacity"), "91\n").unwrap();
    fs::write(bat0.join("status"), "Discharging\n").unwrap();

    // Logitech HID++ mouse with numeric capacity.
    let hidpp = tmp.join("hidpp_battery_0");
    fs::create_dir_all(&hidpp).unwrap();
    fs::write(hidpp.join("type"), "Battery\n").unwrap();
    fs::write(hidpp.join("scope"), "Device\n").unwrap();
    fs::write(hidpp.join("capacity"), "42\n").unwrap();
    fs::write(hidpp.join("status"), "Discharging\n").unwrap();
    fs::write(hidpp.join("manufacturer"), "Logitech\n").unwrap();
    fs::write(hidpp.join("model_name"), "Logitech G Pro X Superlight\n").unwrap();

    // DualSense controller falling back to `capacity_level = High` (75%).
    let ps5 = tmp.join("ps-controller-battery-11:22:33:44:55:66");
    fs::create_dir_all(&ps5).unwrap();
    fs::write(ps5.join("type"), "Battery\n").unwrap();
    fs::write(ps5.join("capacity_level"), "High\n").unwrap();
    fs::write(ps5.join("status"), "Charging\n").unwrap();
    fs::write(ps5.join("model_name"), "DualSense Wireless Controller\n").unwrap();

    let devs = probe_sysfs_peripheral_batteries_in(&tmp);
    assert_eq!(devs.len(), 2);

    let logi = devs.iter().find(|d| d.id == "sysfs:hidpp_battery_0").unwrap();
    assert_eq!(logi.name, "Logitech G Pro X Superlight");
    assert_eq!(logi.kind, WirelessDeviceKind::Mouse);
    assert_eq!(logi.percent, Some(42));
    assert_eq!(logi.charging_state, WirelessChargingState::Discharging);

    let ctrl = devs
        .iter()
        .find(|d| d.id == "sysfs:ps-controller-battery-11:22:33:44:55:66")
        .unwrap();
    assert_eq!(ctrl.kind, WirelessDeviceKind::Gamepad);
    assert_eq!(ctrl.percent, Some(75));
    assert_eq!(ctrl.charging_state, WirelessChargingState::Charging);
    assert_eq!(ctrl.mac_address.as_deref(), Some("11:22:33:44:55:66"));

    assert_eq!(parse_sysfs_capacity_level("Full"), Some(100));
    assert_eq!(parse_sysfs_capacity_level("High"), Some(75));
    assert_eq!(parse_sysfs_capacity_level("Normal"), Some(50));
    assert_eq!(parse_sysfs_capacity_level("Low"), Some(20));
    assert_eq!(parse_sysfs_capacity_level("Critical"), Some(5));
    assert_eq!(parse_sysfs_capacity_level("Unknown"), None);

    let _ = fs::remove_dir_all(&tmp);
}

#[test]
fn deduplicates_across_bluez_upower_and_sysfs_while_keeping_distinct_macs() {
    let bt_snap = BluetoothSnapshot {
        adapter: None,
        devices: vec![
            BluetoothDeviceInfo {
                object_path: "/org/bluez/hci0/dev_AA_BB_CC_DD_EE_FF".into(),
                address: "AA:BB:CC:DD:EE:FF".into(),
                name: "WH-1000XM5".into(),
                icon: "audio-headphones".into(),
                paired: true,
                trusted: true,
                connected: true,
                battery_percent: Some(68),
            },
            // Same model name, DIFFERENT MAC -> must NOT deduplicate!
            BluetoothDeviceInfo {
                object_path: "/org/bluez/hci0/dev_11_22_33_44_55_66".into(),
                address: "11:22:33:44:55:66".into(),
                name: "WH-1000XM5".into(),
                icon: "audio-headphones".into(),
                paired: true,
                trusted: true,
                connected: true,
                battery_percent: Some(25),
            },
        ],
    };

    let bluez_devs = collect_bluez_battery_devices(&bt_snap);
    assert_eq!(bluez_devs.len(), 2);

    let upower_dup = WirelessBatteryDevice {
        id: "upower:/org/freedesktop/UPower/devices/headset_dev_AA_BB_CC_DD_EE_FF".into(),
        name: "WH-1000XM5".into(),
        kind: WirelessDeviceKind::Headset,
        source: WirelessBatterySource::UPower,
        percent: Some(68),
        charging_state: WirelessChargingState::Discharging,
        needs_udev_permission: false,
        dev_path: Some("/org/bluez/hci0/dev_AA_BB_CC_DD_EE_FF".into()),
        vid_pid: None,
        mac_address: Some("aa:bb:cc:dd:ee:ff".into()),
    };
    let sysfs_name_dup = WirelessBatteryDevice {
        id: "sysfs:hid-99:88:77:66:55:44-battery".into(),
        name: "Keychron K2 Pro".into(),
        kind: WirelessDeviceKind::Keyboard,
        source: WirelessBatterySource::SysfsPowerSupply,
        percent: Some(85),
        charging_state: WirelessChargingState::NotCharging,
        needs_udev_permission: false,
        dev_path: None,
        vid_pid: None,
        mac_address: None,
    };
    let bluez_name_dup = WirelessBatteryDevice {
        id: "bluez:77:66:55:44:33:22".into(),
        name: "keychron  k2-pro".into(),
        kind: WirelessDeviceKind::Keyboard,
        source: WirelessBatterySource::BluezBattery1,
        percent: Some(85),
        charging_state: WirelessChargingState::Unknown,
        needs_udev_permission: false,
        dev_path: None,
        vid_pid: None,
        mac_address: None,
    };

    let mut combined = vec![upower_dup, sysfs_name_dup, bluez_name_dup];
    combined.extend(bluez_devs);
    let mut deduped = deduplicate_battery_devices(combined);
    sort_battery_devices(&mut deduped);

    assert_eq!(deduped.len(), 3);
    assert_eq!(deduped[0].percent, Some(25));
    assert_eq!(deduped[0].mac_address.as_deref(), Some("11:22:33:44:55:66"));
    assert_eq!(deduped[1].percent, Some(68));
    assert_eq!(deduped[1].source, WirelessBatterySource::UPower);
    assert_eq!(deduped[2].percent, Some(85));
    assert_eq!(deduped[2].source, WirelessBatterySource::SysfsPowerSupply);
}

#[test]
fn razer_packet_crc8_level_conversion_tx_fallback_and_busy_retries() {
    let report = build_razer_readonly_report(0x1F, RAZER_CMD_GET_BATTERY_LEVEL);
    assert_eq!(report[5], 0x02);
    assert_eq!(report[6], 0x07);
    assert_eq!(report[7], 0x80);
    // XOR over bytes 2..88: data_size(0x02) ^ class(0x07) ^ cmd(0x80) = 0x85
    assert_eq!(report[88], 0x85);
    assert_eq!(razer_report_crc8(&report), 0x85);

    assert_eq!(razer_raw_battery_to_percent(0), 0);
    assert_eq!(razer_raw_battery_to_percent(128), 50);
    assert_eq!(razer_raw_battery_to_percent(204), 80);
    assert_eq!(razer_raw_battery_to_percent(255), 100);

    // Simulate tx_id 0x1F unsupported (0x05), tx_id 0x3F returning Busy (0x01) twice then OK (0x02),
    // followed by GET_CHARGING_STATUS OK (charging = 1).
    let mut mock = MockRazerTransport::default();
    mock.push_reply(0x05, 0x1F, 0x07, 0x80, 0x00);
    mock.push_reply(RAZER_STATUS_BUSY, 0x3F, 0x07, 0x80, 0x00);
    mock.push_reply(RAZER_STATUS_BUSY, 0x3F, 0x07, 0x80, 0x00);
    mock.push_reply(RAZER_STATUS_OK, 0x3F, 0x07, 0x80, 255);
    mock.push_reply(RAZER_STATUS_OK, 0x3F, 0x07, 0x84, 1);

    let res = query_razer_battery_over_transport(&mut mock, Duration::ZERO, Duration::ZERO, 4)
        .unwrap()
        .unwrap();
    assert_eq!(res, (100, WirelessChargingState::Full));
    assert_eq!(mock.sent.len(), 3); // 0x1F battery, 0x3F battery, 0x3F charging
    assert_eq!(mock.sent[0][1 + 1], 0x1F);
    assert_eq!(mock.sent[1][1 + 1], 0x3F);
    assert_eq!(mock.sent[2][1 + 1], 0x3F);

    // Verify fallback all the way to 0xFF and charging_state = Discharging / Unknown + CRC reject.
    let mut mock_ff = MockRazerTransport::default();
    mock_ff.push_reply(0x04, 0x1F, 0x07, 0x80, 0x00); // Timeout on 0x1F
    mock_ff.push_reply(0x03, 0x3F, 0x07, 0x80, 0x00); // Failure on 0x3F
    mock_ff.push_reply(RAZER_STATUS_OK, 0xFF, 0x07, 0x80, 128); // 50% on 0xFF
    mock_ff.push_reply(RAZER_STATUS_OK, 0xFF, 0x07, 0x84, 0); // Not charging -> Discharging
    let res_ff = query_razer_battery_over_transport(&mut mock_ff, Duration::ZERO, Duration::ZERO, 4)
        .unwrap()
        .unwrap();
    assert_eq!(res_ff, (50, WirelessChargingState::Discharging));

    // Exhausted Busy retries (5 Busy replies = initial + 4 retries) across all 3 tx_ids returns None.
    let mut mock_busy = MockRazerTransport::default();
    for &tx in &RAZER_TX_ID_CANDIDATES {
        for _ in 0..=4 {
            mock_busy.push_reply(RAZER_STATUS_BUSY, tx, 0x07, 0x80, 0);
        }
    }
    assert_eq!(
        query_razer_battery_over_transport(&mut mock_busy, Duration::ZERO, Duration::ZERO, 4)
            .unwrap(),
        None
    );

    // Corrupted CRC-8 must be rejected.
    let mut mock_crc = MockRazerTransport::default();
    for &tx in &RAZER_TX_ID_CANDIDATES {
        mock_crc.push_reply(RAZER_STATUS_OK, tx, 0x07, 0x80, 200);
        if let Some(last) = mock_crc.replies.back_mut() {
            last[1 + 88] ^= 0xFF;
        }
    }
    assert_eq!(
        query_razer_battery_over_transport(&mut mock_crc, Duration::ZERO, Duration::ZERO, 4)
            .unwrap(),
        None
    );

    // Stale `0x80` battery reply echoed while polling `0x84` charging status must be retried
    // (never misinterpreting battery byte `237` as `is_charging = true`), and bogus `0x84`
    // payload values > 1 must degrade to `Unknown`.
    let mut mock_stale = MockRazerTransport::default();
    mock_stale.push_reply(RAZER_STATUS_OK, 0x1F, 0x07, 0x80, 237); // 93%
    mock_stale.push_reply(RAZER_STATUS_OK, 0x1F, 0x07, 0x80, 237); // Stale 0x80 echoed!
    mock_stale.push_reply(RAZER_STATUS_OK, 0x1F, 0x07, 0x84, 0); // Real 0x84 Discharging
    let res_stale =
        query_razer_battery_over_transport(&mut mock_stale, Duration::ZERO, Duration::ZERO, 4)
            .unwrap()
            .unwrap();
    assert_eq!(res_stale, (93, WirelessChargingState::Discharging));

    let mut mock_bad_chg = MockRazerTransport::default();
    mock_bad_chg.push_reply(RAZER_STATUS_OK, 0x1F, 0x07, 0x80, 200);
    mock_bad_chg.push_reply(RAZER_STATUS_OK, 0x1F, 0x07, 0x84, 0xFE);
    let res_bad = query_razer_battery_over_transport(
        &mut mock_bad_chg,
        Duration::ZERO,
        Duration::ZERO,
        4,
    )
    .unwrap()
    .unwrap();
    assert_eq!(res_bad, (78, WirelessChargingState::Unknown));
}
