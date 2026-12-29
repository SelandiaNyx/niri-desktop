//! Bilingual labels for passive readings and optional per-device navigation.

use niridesk_design::tr;
use niridesk_ipc::UiLocale;

pub(super) fn card_title(loc: UiLocale) -> &'static str {
    tr(loc, "无线外设电量中心", "Wireless Device Batteries")
}

pub(super) fn card_subtitle(loc: UiLocale) -> &'static str {
    tr(
        loc,
        "仅汇总正在运行的蓝牙和电源服务提供的电量。刷新不会启动服务或唤醒设备。",
        "View reports from running Bluetooth and power services. Refreshing does not start services or query devices.",
    )
}

pub(super) fn probing_badge_copy(loc: UiLocale) -> &'static str {
    tr(loc, "探测中…", "Probing...")
}

pub(super) fn refresh_button_label(loc: UiLocale) -> &'static str {
    tr(loc, "刷新电量", "Refresh")
}

pub(super) fn devices_group_title(loc: UiLocale) -> &'static str {
    tr(
        loc,
        "已检测无线外设电量",
        "Detected Wireless Peripheral Batteries",
    )
}

pub(super) fn upower_probing_badge(loc: UiLocale) -> &'static str {
    tr(loc, "UPower：探测中", "UPower: Probing")
}

pub(super) fn devices_probing_caption(loc: UiLocale) -> &'static str {
    tr(loc, "正在后台获取电量报告…", "Collecting battery reports…")
}

pub(super) fn unreported_group_title(loc: UiLocale) -> &'static str {
    tr(
        loc,
        "没有匹配电量的 USB 设备",
        "USB devices without battery readings",
    )
}

pub(super) fn open_controls(loc: UiLocale) -> &'static str {
    tr(loc, "外设控制", "Device controls")
}

pub(super) fn controls_hint(loc: UiLocale) -> &'static str {
    tr(
        loc,
        "部分鼠标支持单独读取。选择设备并确认后才会发送命令，可能短暂唤醒鼠标。",
        "For supported mice, select a device and confirm a separate reading. This may briefly wake the mouse.",
    )
}
