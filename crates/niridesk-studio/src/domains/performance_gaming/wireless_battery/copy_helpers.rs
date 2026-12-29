//! Pure battery severity classification, source/charging/kind labels,
//! summary badge calculation, and raw device metadata formatting for `"perf-wireless-battery"`.

use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    WirelessBatteryDevice, WirelessBatterySnapshot, WirelessBatterySource, WirelessChargingState,
    WirelessDeviceKind,
};

use crate::domains::BadgeKind;
use crate::domains::sanitize::sanitize_single_line;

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
        WirelessChargingState::Unknown => tr(loc, "充电状态未知", "Charging status unknown"),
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

/// Pure single-language summary badge for the card header.
pub fn summary_badge_copy(snap: &WirelessBatterySnapshot, loc: UiLocale) -> (BadgeKind, String) {
    let total = snap.devices.len();
    let need_perm = snap
        .devices
        .iter()
        .filter(|d| d.needs_udev_permission)
        .count();
    let readable = snap.devices.iter().filter(|d| d.has_reading()).count();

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
            UiLocale::ZhCn => format!("{u} 个 USB 设备"),
            UiLocale::EnUs => format!("{u} USB devices"),
        };
        (BadgeKind::Neutral, txt)
    } else {
        (
            BadgeKind::Neutral,
            tr(loc, "暂无电量数据", "No readings").to_string(),
        )
    }
}

/// These USB hints can include wired accessories without batteries.
pub fn unreported_caption_copy(loc: UiLocale) -> &'static str {
    tr(
        loc,
        "这些 USB 设备可能是无线接收器。系统没有提供匹配的电量，设备也可能没有电池。",
        "These USB devices may be wireless receivers. No matching battery level was reported. Some devices have no battery.",
    )
}

pub(super) fn format_device_raw_meta(dev: &WirelessBatteryDevice) -> Option<String> {
    let mut parts = Vec::with_capacity(3);
    for val in [&dev.vid_pid, &dev.mac_address, &dev.dev_path]
        .into_iter()
        .flatten()
    {
        let clean = sanitize_single_line(val, usize::MAX);
        if !clean.is_empty() {
            parts.push(clean);
        }
    }
    if parts.is_empty() {
        None
    } else {
        Some(parts.join(" · "))
    }
}
