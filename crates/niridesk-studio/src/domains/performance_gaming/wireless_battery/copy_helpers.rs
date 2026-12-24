//! Pure battery severity classification, source/charging/kind labels, BlueZ/udev status copy,
//! summary badge calculation, and raw device metadata formatting for `"perf-wireless-battery"`.

use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    WirelessBatteryDevice, WirelessBatterySnapshot, WirelessBatterySource, WirelessChargingState,
    WirelessDeviceKind,
};

use crate::domains::BadgeKind;

/// Classify a battery percentage (`0..=100`) into semantic badge severity (`Ok` >25%, `Warn` 11–25%, `Err` <=10%).
pub const fn battery_percent_badge_kind(percent: u8) -> BadgeKind {
    if percent <= 10 {
        BadgeKind::Err
    } else if percent <= 25 {
        BadgeKind::Warn
    } else {
        BadgeKind::Ok
    }
}

/// Pure single-language source badge label (`sysfs` is localized in Chinese to pass the strict Latin allowlist).
pub fn battery_source_label(source: WirelessBatterySource, loc: UiLocale) -> &'static str {
    match source {
        WirelessBatterySource::UPower => "UPower",
        WirelessBatterySource::BluezBattery1 => "BlueZ",
        WirelessBatterySource::RazerHidraw => "Razer HID",
        WirelessBatterySource::SysfsPowerSupply => tr(loc, "内核电源接口", "Kernel sysfs"),
    }
}

/// Pure single-language charging status caption for a wireless peripheral.
pub fn charging_state_label(state: WirelessChargingState, loc: UiLocale) -> &'static str {
    match state {
        WirelessChargingState::Charging => tr(loc, "充电中", "Charging"),
        WirelessChargingState::Full => tr(loc, "已充满", "Full"),
        WirelessChargingState::Discharging => tr(loc, "放电中", "Discharging"),
        WirelessChargingState::NotCharging => tr(loc, "未充电", "Not Charging"),
        WirelessChargingState::Unknown => tr(loc, "实时电量", "Live Reading"),
    }
}

/// Pure single-language fallback title when a peripheral reports an empty model name.
pub fn device_kind_fallback_name(kind: WirelessDeviceKind, loc: UiLocale) -> &'static str {
    match kind {
        WirelessDeviceKind::Mouse => tr(loc, "无线鼠标", "Wireless Mouse"),
        WirelessDeviceKind::Keyboard => tr(loc, "无线键盘", "Wireless Keyboard"),
        WirelessDeviceKind::Headset => tr(loc, "无线耳机", "Wireless Headset"),
        WirelessDeviceKind::Gamepad => tr(loc, "无线手柄", "Wireless Controller"),
        WirelessDeviceKind::Phone => tr(loc, "移动设备", "Mobile Device"),
        WirelessDeviceKind::Tablet => tr(loc, "数位板外设", "Tablet Peripheral"),
        WirelessDeviceKind::Speaker => tr(loc, "蓝牙音箱", "Wireless Speaker"),
        WirelessDeviceKind::Wearable => tr(loc, "穿戴设备", "Wearable Device"),
        WirelessDeviceKind::LaptopBattery => tr(loc, "电源设备", "Battery Device"),
        WirelessDeviceKind::Other => tr(loc, "无线外设", "Wireless Peripheral"),
    }
}

/// Pure single-language status badge and helper description for BlueZ `Experimental` mode.
pub fn bluez_experimental_status_copy(
    enabled: Option<bool>,
    loc: UiLocale,
) -> (BadgeKind, &'static str, &'static str) {
    match enabled {
        Some(true) => (
            BadgeKind::Ok,
            tr(loc, "已启用", "Enabled"),
            tr(
                loc,
                "已在 /etc/bluetooth/main.conf 开启实验协议，支持读取更多蓝牙外设实时电量。",
                "Experimental battery reporting is active in /etc/bluetooth/main.conf for Bluetooth peripherals.",
            ),
        ),
        Some(false) => (
            BadgeKind::Warn,
            tr(loc, "未启用", "Disabled"),
            tr(
                loc,
                "开启后将在 /etc/bluetooth/main.conf 启用 BlueZ 实验协议并平滑重启 bluetooth.service。",
                "Enable BlueZ Experimental mode in /etc/bluetooth/main.conf and restart bluetooth.service to read Bluetooth battery levels.",
            ),
        ),
        None => (
            BadgeKind::Neutral,
            tr(loc, "未检测到配置", "Not Installed"),
            tr(
                loc,
                "未检测到 /etc/bluetooth/main.conf，当前系统可能未安装 BlueZ 蓝牙服务。",
                "/etc/bluetooth/main.conf was not found (BlueZ may not be installed).",
            ),
        ),
    }
}

/// Pure single-language status badge copy for `/etc/udev/rules.d/65-niridesk-rgb.rules`.
pub fn udev_rule_status_copy(installed: bool, loc: UiLocale) -> (BadgeKind, &'static str) {
    if installed {
        (BadgeKind::Ok, tr(loc, "规则已安装", "Installed"))
    } else {
        (BadgeKind::Warn, tr(loc, "未安装", "Not Installed"))
    }
}

/// Pure single-language summary badge for the card header.
pub fn summary_badge_copy(snap: &WirelessBatterySnapshot, loc: UiLocale) -> (BadgeKind, String) {
    let total = snap.devices.len();
    let need_perm = snap
        .devices
        .iter()
        .filter(|d| d.needs_udev_permission)
        .count();
    let readable = snap.devices.iter().filter(|d| d.percent.is_some()).count();

    if need_perm > 0 {
        let txt = match loc {
            UiLocale::ZhCn => format!("{total} 台外设 · {need_perm} 项待授权"),
            UiLocale::EnUs => format!("{total} Devices · {need_perm} Need Access"),
        };
        (BadgeKind::Warn, txt)
    } else if total > 0 {
        let txt = match loc {
            UiLocale::ZhCn => format!("{readable} / {total} 台已读取"),
            UiLocale::EnUs => format!("{readable} / {total} Readable"),
        };
        (
            if readable > 0 {
                BadgeKind::Ok
            } else {
                BadgeKind::Neutral
            },
            txt,
        )
    } else if !snap.unreported_peripherals.is_empty() {
        let u = snap.unreported_peripherals.len();
        let txt = match loc {
            UiLocale::ZhCn => format!("{u} 台 2.4GHz 外设"),
            UiLocale::EnUs => format!("{u} 2.4GHz Devices"),
        };
        (BadgeKind::Neutral, txt)
    } else {
        (
            BadgeKind::Neutral,
            tr(loc, "暂未发现外设", "No Devices").to_string(),
        )
    }
}

/// Honest pure single-language guidance explaining proprietary 2.4GHz receivers without HID battery support.
pub fn unreported_caption_copy(loc: UiLocale) -> &'static str {
    tr(
        loc,
        "以上 2.4GHz 私有接收器固件未向系统公开标准 HID 电量接口；若设备支持蓝牙模式，切换蓝牙连接并开启上方 BlueZ 电量报告即可实时查看电量。",
        "These proprietary 2.4GHz USB receivers do not expose standard HID battery telemetry; if supported, switch the device to Bluetooth mode with BlueZ battery reporting enabled to read live battery levels.",
    )
}

pub(super) fn format_device_raw_meta(dev: &WirelessBatteryDevice) -> Option<String> {
    let mut parts = Vec::with_capacity(3);
    if let Some(ref vp) = dev.vid_pid
        && !vp.trim().is_empty()
    {
        parts.push(vp.trim().to_string());
    }
    if let Some(ref mac) = dev.mac_address
        && !mac.trim().is_empty()
    {
        parts.push(mac.trim().to_string());
    }
    if let Some(ref path) = dev.dev_path
        && !path.trim().is_empty()
    {
        parts.push(path.trim().to_string());
    }
    if parts.is_empty() {
        None
    } else {
        Some(parts.join(" · "))
    }
}
