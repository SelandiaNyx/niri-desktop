//! Unit tests for `wireless_battery` severity classification and single-language copy purity.

    use super::copy_helpers::*;
    use niridesk_design::{tr, validate_single_language_copy};
    use niridesk_ipc::UiLocale;
    use niridesk_sys::{
        UnreportedWirelessPeripheral, WirelessBatteryDevice, WirelessBatterySnapshot,
        WirelessBatterySource, WirelessChargingState, WirelessDeviceKind,
    };
    use crate::domains::BadgeKind;

    #[test]
    fn wireless_battery_thresholds_and_copy_pass_strict_single_language_rules() {
        assert_eq!(battery_percent_badge_kind(0), BadgeKind::Err);
        assert_eq!(battery_percent_badge_kind(10), BadgeKind::Err);
        assert_eq!(battery_percent_badge_kind(11), BadgeKind::Warn);
        assert_eq!(battery_percent_badge_kind(25), BadgeKind::Warn);
        assert_eq!(battery_percent_badge_kind(26), BadgeKind::Ok);
        assert_eq!(battery_percent_badge_kind(100), BadgeKind::Ok);

        for loc in UiLocale::ALL {
            for src in [
                WirelessBatterySource::UPower,
                WirelessBatterySource::BluezBattery1,
                WirelessBatterySource::RazerHidraw,
                WirelessBatterySource::SysfsPowerSupply,
            ] {
                assert_eq!(
                    validate_single_language_copy(loc, battery_source_label(src, loc)),
                    Ok(()),
                    "source label failed ({loc:?}): {src:?}"
                );
            }
            for st in [
                WirelessChargingState::Unknown,
                WirelessChargingState::Charging,
                WirelessChargingState::Discharging,
                WirelessChargingState::Full,
                WirelessChargingState::NotCharging,
            ] {
                assert_eq!(
                    validate_single_language_copy(loc, charging_state_label(st, loc)),
                    Ok(())
                );
            }
            for kind in [
                WirelessDeviceKind::Mouse,
                WirelessDeviceKind::Keyboard,
                WirelessDeviceKind::Headset,
                WirelessDeviceKind::Gamepad,
                WirelessDeviceKind::Phone,
                WirelessDeviceKind::Tablet,
                WirelessDeviceKind::Speaker,
                WirelessDeviceKind::Wearable,
                WirelessDeviceKind::LaptopBattery,
                WirelessDeviceKind::Other,
            ] {
                assert_eq!(
                    validate_single_language_copy(loc, device_kind_fallback_name(kind, loc)),
                    Ok(())
                );
            }
            for opt in [Some(true), Some(false), None] {
                let (_, b_lbl, desc) = bluez_experimental_status_copy(opt, loc);
                assert_eq!(validate_single_language_copy(loc, b_lbl), Ok(()));
                assert_eq!(validate_single_language_copy(loc, desc), Ok(()));
            }
            for inst in [true, false] {
                let (_, lbl) = udev_rule_status_copy(inst, loc);
                assert_eq!(validate_single_language_copy(loc, lbl), Ok(()));
            }

            let samples = [
                tr(loc, "无线外设电量中心", "Wireless Device Batteries"),
                tr(
                    loc,
                    "实时汇总 UPower、内核 HID、BlueZ 蓝牙与 Razer 无线外设电量，并提供一键权限与协议修复。",
                    "Monitor live wireless mouse, keyboard, headset, and gamepad batteries across UPower, kernel HID, BlueZ, and Razer with one-click fixes.",
                ),
                tr(loc, "刷新电量", "Refresh"),
                tr(loc, "已检测无线外设电量", "Detected Wireless Peripheral Batteries"),
                tr(loc, "UPower 在线", "UPower Online"),
                tr(loc, "UPower 未运行", "UPower Offline"),
                tr(
                    loc,
                    "暂未检测到带有电量报告的无线外设。本中心会自动支持 UPower、内核 HID、蓝牙 BlueZ 与 Razer 无线外设。",
                    "No wireless peripheral batteries detected yet. Automatically supports UPower, kernel HID, Bluetooth BlueZ, and Razer wireless peripherals.",
                ),
                tr(loc, "需要外设权限", "Permission Needed"),
                tr(loc, "一键授权读取", "Grant Access"),
                tr(loc, "等待上报", "Pending"),
                tr(loc, "系统无线电量协议与权限控制", "System Readiness Controls"),
                tr(loc, "蓝牙电量报告 (BlueZ)", "Bluetooth Battery Reporting (BlueZ)"),
                tr(loc, "无线外设 udev uaccess 权限规则", "Wireless Peripheral udev uaccess Rules"),
                tr(
                    loc,
                    "安装 /etc/udev/rules.d/65-niridesk-rgb.rules，允许当前会话免密读取 Razer 等无线外设 hidraw 电量。",
                    "Install /etc/udev/rules.d/65-niridesk-rgb.rules so active sessions can read hidraw battery levels for Razer and compatible peripherals.",
                ),
                tr(loc, "安装 / 更新权限规则", "Install / Update udev Rule"),
                tr(
                    loc,
                    "当前会话缺少外设读取权限，授权后即可显示实时电量",
                    "Session lacks read permission; grant access to read live battery",
                ),
                tr(
                    loc,
                    "已发现外设，正在等待设备上报电量百分比",
                    "Device detected; waiting for battery percentage report",
                ),
                tr(
                    loc,
                    "通过 Polkit 切换 /etc/bluetooth/main.conf 中的 BlueZ 实验协议",
                    "Toggle BlueZ Experimental battery reporting in /etc/bluetooth/main.conf via Polkit",
                ),
                tr(
                    loc,
                    "未检测到 /etc/bluetooth/main.conf",
                    "/etc/bluetooth/main.conf not found",
                ),
                tr(
                    loc,
                    "未公开标准电量接口的 2.4GHz USB 外设",
                    "Unreported 2.4GHz USB Wireless Peripherals",
                ),
                unreported_caption_copy(loc),
            ];
            for s in samples {
                assert_eq!(
                    validate_single_language_copy(loc, s),
                    Ok(()),
                    "copy failed ({loc:?}): {s:?}"
                );
            }
        }
    }

    #[test]
    fn summary_badge_copy_reflects_devices_permissions_and_unreported_peripherals() {
        let empty = WirelessBatterySnapshot::default();
        assert_eq!(
            summary_badge_copy(&empty, UiLocale::ZhCn),
            (BadgeKind::Neutral, "暂未发现外设".to_string())
        );

        let perm_snap = WirelessBatterySnapshot {
            devices: vec![WirelessBatteryDevice {
                id: "razer-1".into(),
                name: "Razer DeathAdder V3 HyperSpeed".into(),
                kind: WirelessDeviceKind::Mouse,
                source: WirelessBatterySource::RazerHidraw,
                percent: None,
                charging_state: WirelessChargingState::Unknown,
                needs_udev_permission: true,
                dev_path: Some("/dev/hidraw7".into()),
                vid_pid: Some("1532:00c5".into()),
                mac_address: None,
            }],
            ..Default::default()
        };
        let (kind, txt) = summary_badge_copy(&perm_snap, UiLocale::ZhCn);
        assert_eq!(kind, BadgeKind::Warn);
        assert_eq!(validate_single_language_copy(UiLocale::ZhCn, &txt), Ok(()));

        let unrep_snap = WirelessBatterySnapshot {
            unreported_peripherals: vec![UnreportedWirelessPeripheral {
                name: "8BitDo Retro 108".into(),
                vid_pid: "2dc8:6012".into(),
                kind: WirelessDeviceKind::Keyboard,
                transport_hint: "2.4GHz USB".into(),
            }],
            ..Default::default()
        };
        for loc in UiLocale::ALL {
            let (_, t) = summary_badge_copy(&unrep_snap, loc);
            assert_eq!(validate_single_language_copy(loc, &t), Ok(()));
        }
    }

