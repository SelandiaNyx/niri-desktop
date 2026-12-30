//! Synthetic UPower mapping, sysfs supply, and BlueZ deduplication fixtures.
//! These tests never probe the live service bus or a USB endpoint.

use crate::fs_safe::transaction::PrivateStage;
use super::super::bluetooth_batt::*;
use super::super::kernel_supply::fixture_targets;
use super::super::*;
use crate::dbus_services::{BluetoothDeviceInfo, BluetoothSnapshot};
use std::fs;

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

    assert_eq!(
        WirelessDeviceKind::Mouse.icon_name(),
        "input-mouse-symbolic"
    );
    assert_eq!(
        WirelessDeviceKind::Keyboard.icon_name(),
        "input-keyboard-symbolic"
    );
    assert_eq!(
        WirelessDeviceKind::Headset.icon_name(),
        "audio-headset-symbolic"
    );
    assert_eq!(
        WirelessDeviceKind::Gamepad.icon_name(),
        "input-gaming-symbolic"
    );
    assert_eq!(WirelessDeviceKind::Phone.icon_name(), "phone-symbolic");
    assert_eq!(
        WirelessDeviceKind::Tablet.icon_name(),
        "input-tablet-symbolic"
    );
    assert_eq!(
        WirelessDeviceKind::Speaker.icon_name(),
        "audio-speakers-symbolic"
    );
    assert_eq!(
        WirelessDeviceKind::LaptopBattery.icon_name(),
        "battery-good-symbolic"
    );
    assert_eq!(
        WirelessDeviceKind::Other.icon_name(),
        "bluetooth-active-symbolic"
    );

    assert_eq!(
        map_upower_charging_state(1),
        WirelessChargingState::Charging
    );
    assert_eq!(
        map_upower_charging_state(2),
        WirelessChargingState::Discharging
    );
    assert_eq!(
        map_upower_charging_state(3),
        WirelessChargingState::Discharging
    );
    assert_eq!(map_upower_charging_state(4), WirelessChargingState::Full);
    assert_eq!(
        map_upower_charging_state(5),
        WirelessChargingState::NotCharging
    );
    assert_eq!(
        map_upower_charging_state(6),
        WirelessChargingState::Discharging
    );
    assert_eq!(
        map_upower_charging_state(99),
        WirelessChargingState::Unknown
    );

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
    let tmp_guard = PrivateStage::in_runtime("sysfs-ps").unwrap();
    let tmp = tmp_guard.path().to_owned();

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

    // A coarse reading stays coarse, never a fabricated percentage.
    let ps5 = tmp.join("ps-controller-battery-11:22:33:44:55:66");
    fs::create_dir_all(&ps5).unwrap();
    fs::write(ps5.join("type"), "Battery\n").unwrap();
    fs::write(ps5.join("capacity_level"), "High\n").unwrap();
    fs::write(ps5.join("status"), "Charging\n").unwrap();
    fs::write(ps5.join("model_name"), "DualSense Wireless Controller\n").unwrap();

    let devs: Vec<_> = fixture_targets(&tmp)
        .iter()
        .filter_map(KernelBatteryTarget::read_confirmed)
        .collect();
    assert_eq!(devs.len(), 2);

    let logi = devs
        .iter()
        .find(|d| d.id == "sysfs:hidpp_battery_0")
        .unwrap();
    assert_eq!(logi.name, "Logitech G Pro X Superlight");
    assert_eq!(logi.kind, WirelessDeviceKind::Mouse);
    assert_eq!(logi.percent, Some(42));
    assert_eq!(logi.charging_state, WirelessChargingState::Discharging);

    let ctrl = devs
        .iter()
        .find(|r| r.id == "sysfs:ps-controller-battery-11:22:33:44:55:66")
        .unwrap();
    assert_eq!(ctrl.level, Some(WirelessBatteryLevel::High));
    assert_eq!(ctrl.kind, WirelessDeviceKind::Gamepad);
    assert_eq!(ctrl.percent, None);
    assert_eq!(ctrl.charging_state, WirelessChargingState::Charging);
    assert_eq!(ctrl.mac_address.as_deref(), Some("11:22:33:44:55:66"));

    assert_eq!(
        parse_sysfs_capacity_level("Full"),
        Some(WirelessBatteryLevel::Full)
    );
    assert_eq!(
        parse_sysfs_capacity_level("High"),
        Some(WirelessBatteryLevel::High)
    );
    assert_eq!(
        parse_sysfs_capacity_level("Normal"),
        Some(WirelessBatteryLevel::Normal)
    );
    assert_eq!(
        parse_sysfs_capacity_level("Low"),
        Some(WirelessBatteryLevel::Low)
    );
    assert_eq!(
        parse_sysfs_capacity_level("Critical"),
        Some(WirelessBatteryLevel::Critical)
    );
    assert_eq!(parse_sysfs_capacity_level("Unknown"), None);
}

#[test]
fn deduplicates_across_bluez_upower_and_sysfs_while_keeping_distinct_macs() {
    let bt_snap = BluetoothSnapshot {
        adapters: vec![],
        incomplete: false,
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
        level: None,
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
        level: None,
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
        level: None,
        needs_udev_permission: false,
        dev_path: None,
        vid_pid: None,
        mac_address: None,
    };

    let mut combined = vec![upower_dup, sysfs_name_dup, bluez_name_dup];
    combined.extend(bluez_devs);
    let mut deduped = deduplicate_battery_devices(combined);
    sort_battery_devices(&mut deduped);

    // Same product names without a matching address are separate devices.
    assert_eq!(deduped.len(), 4);
    assert_eq!(deduped[0].percent, Some(25));
    assert_eq!(deduped[0].mac_address.as_deref(), Some("11:22:33:44:55:66"));
    assert_eq!(deduped[1].percent, Some(68));
    assert_eq!(deduped[1].source, WirelessBatterySource::UPower);
    assert_eq!(deduped[2].percent, Some(85));
    assert_eq!(deduped[3].percent, Some(85));
    assert_ne!(deduped[2].source, deduped[3].source);
}

#[test]
fn kernel_targets_reject_ambiguous_and_replaced_supplies_without_reading_bystanders() {
    use std::os::unix::fs::symlink;
    let root_guard = PrivateStage::in_runtime("kernel-target").unwrap();
    let root = root_guard.path().to_owned();
    let selected = root.join("hidpp_battery_0");
    let other = root.join("hidpp_battery_1");
    for dir in [&selected, &other] {
        fs::create_dir_all(dir).unwrap();
        fs::write(dir.join("type"), "Battery").unwrap();
    }
    // Nothing reads a capacity while listing devices. Non-HID system
    // batteries, aliases and unsafe device names do not enter the selector.
    fs::create_dir(root.join("BAT0")).unwrap();
    fs::create_dir(root.join("hid-bad\nname")).unwrap();
    symlink(&selected, root.join("hid-test")).unwrap();
    let targets = fixture_targets(&root);
    assert_eq!(targets.len(), 2);
    assert_eq!(targets[0].label(), "hidpp_battery_0");
    assert!(targets[0].read_confirmed().is_none());
    fs::write(selected.join("capacity"), "250").unwrap();
    assert!(targets[0].read_confirmed().is_none());
    fs::write(selected.join("capacity"), "46").unwrap();
    fs::write(selected.join("scope"), "System").unwrap();
    assert!(targets[0].read_confirmed().is_none());
    fs::write(selected.join("scope"), "Device").unwrap();
    assert_eq!(targets[0].read_confirmed().unwrap().percent, Some(46));
    symlink(selected.join("capacity"), other.join("capacity")).unwrap();
    assert!(targets[1].read_confirmed().is_none());
    fs::rename(&selected, root.join("old")).unwrap();
    fs::create_dir(&selected).unwrap();
    fs::write(selected.join("type"), "Battery").unwrap();
    fs::write(selected.join("capacity"), "20").unwrap();
    assert!(targets[0].read_confirmed().is_none());
    assert_eq!(
        fixture_targets(&root)[0].read_confirmed().unwrap().percent,
        Some(20)
    );
}

#[test]
fn upower_discrete_levels_do_not_become_compatibility_percentages() {
    use WirelessBatteryLevel::*;
    let reading = |level, value, state| {
        upower_properties_to_device(
            "/org/freedesktop/UPower/devices/mouse_0",
            5,
            true,
            false,
            "Mouse",
            "Vendor",
            value,
            state,
            "",
            "",
            level,
        )
        .unwrap()
    };
    for (raw, expected_percent, expected_level) in [
        (0, Some(74), None),
        (1, Some(74), None),
        (2, None, None),
        (3, None, Some(Low)),
        (4, None, Some(Critical)),
        (5, None, None),
        (6, None, Some(Normal)),
        (7, None, Some(High)),
        (8, None, Some(Full)),
        (9, None, None),
        (u32::MAX, None, None),
    ] {
        let reported = reading(raw, Some(74.2), 2);
        assert_eq!(
            (reported.percent, reported.level),
            (expected_percent, expected_level),
            "level={raw}"
        );
        let missing = reading(raw, None, 2);
        assert_eq!(
            (missing.percent, missing.level),
            (None, expected_level),
            "missing percentage, level={raw}"
        );
    }
    for (value, state, level, expected) in [
        (Some(0.0), 0, 0, None),
        (Some(0.0), 3, 0, Some(0)),
        (Some(0.0), 0, 1, Some(0)),
        (Some(0.0), 3, 1, Some(0)),
        (Some(100.0), 4, 1, Some(100)),
        (Some(105.0), 2, 1, None),
        (Some(-1.0), 2, 1, None),
        (Some(f64::NAN), 2, 1, None),
        (Some(f64::INFINITY), 2, 1, None),
    ] {
        assert_eq!(reading(level, value, state).percent, expected);
    }
}
