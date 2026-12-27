//! Pure single-language `tr()` copy helpers for `"perf-wireless-battery"` card chrome,
//! confirmation dialogs, and Polkit feedback toasts.
//!
//! - **Owns**: Every static bilingual string built inside `card_build`.
//! - **Does NOT own**: Shared status/badge copy in `super::super::copy_helpers`.
//! - **Purity invariant**: Every helper returns strictly single-language text passing
//!   `niridesk_design::validate_single_language_copy` for both `ZhCn` and `EnUs`.

use niridesk_design::tr;
use niridesk_ipc::UiLocale;

pub(super) fn card_title(loc: UiLocale) -> &'static str {
    tr(loc, "无线外设电量中心", "Wireless Device Batteries")
}

pub(super) fn card_subtitle(loc: UiLocale) -> &'static str {
    tr(
        loc,
        "实时汇总 UPower、内核 HID、BlueZ 蓝牙与 Razer 无线外设电量，并提供一键权限与协议修复。",
        "Monitor live wireless mouse, keyboard, headset, and gamepad batteries across UPower, kernel HID, BlueZ, and Razer with one-click fixes.",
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
    tr(
        loc,
        "正在后台探测 UPower、蓝牙 BlueZ、内核电源接口与 Razer 无线外设…",
        "Probing UPower, BlueZ, kernel HID power supplies, and Razer peripherals in the background...",
    )
}

pub(super) fn readiness_group_title(loc: UiLocale) -> &'static str {
    tr(loc, "系统无线电量协议与权限控制", "System Readiness Controls")
}

pub(super) fn bluez_row_title(loc: UiLocale) -> &'static str {
    tr(
        loc,
        "蓝牙电量报告 (BlueZ)",
        "Bluetooth Battery Reporting (BlueZ)",
    )
}

pub(super) fn bluez_checking_desc(loc: UiLocale) -> &'static str {
    tr(
        loc,
        "正在检查 /etc/bluetooth/main.conf 协议配置…",
        "Checking /etc/bluetooth/main.conf configuration...",
    )
}

pub(super) fn udev_row_title(loc: UiLocale) -> &'static str {
    tr(
        loc,
        "无线外设 udev uaccess 权限规则",
        "Wireless Peripheral udev uaccess Rules",
    )
}

pub(super) fn udev_row_desc(loc: UiLocale) -> &'static str {
    tr(
        loc,
        "安装 /etc/udev/rules.d/65-niridesk-rgb.rules，允许当前会话免密读取 Razer 等无线外设 hidraw 电量。",
        "Install /etc/udev/rules.d/65-niridesk-rgb.rules so active sessions can read hidraw battery levels for Razer and compatible peripherals.",
    )
}

pub(super) fn udev_install_button_label(loc: UiLocale) -> &'static str {
    tr(loc, "安装 / 更新权限规则", "Install / Update udev Rule")
}

pub(super) fn read_only_tooltip(loc: UiLocale) -> &'static str {
    tr(loc, "只读预览模式", "Read-only preview")
}

pub(super) fn unreported_group_title(loc: UiLocale) -> &'static str {
    tr(
        loc,
        "未公开标准电量接口的 2.4GHz USB 外设",
        "Unreported 2.4GHz USB Wireless Peripherals",
    )
}

pub(super) fn udev_install_dialog_copy(loc: UiLocale) -> (&'static str, &'static str, &'static str) {
    (
        tr(
            loc,
            "安装无线外设 udev 权限规则？",
            "Install Peripheral udev Rules?",
        ),
        tr(
            loc,
            "将通过 Polkit 管理员授权安装 65-niridesk-rgb.rules 并刷新 udev，以允许当前会话安全读取受支持的无线外设电量。是否继续？",
            "Requests Polkit authorization to install 65-niridesk-rgb.rules and reload udev for non-root peripheral battery access. Continue?",
        ),
        tr(loc, "授权安装", "Authorize & Install"),
    )
}

pub(super) fn udev_install_success_toast(loc: UiLocale) -> &'static str {
    tr(
        loc,
        "已安装无线外设 udev 权限规则并刷新设备，正在重新读取电量。",
        "Installed peripheral udev rules and reloaded devices; refreshing battery telemetry.",
    )
}

pub(super) const UDEV_CANCEL_ZH: &str = "已取消 Polkit 授权，外设权限规则未变更。";
pub(super) const UDEV_CANCEL_EN: &str =
    "Polkit authentication cancelled; peripheral udev rules unchanged.";
pub(super) const UDEV_FAIL_ZH: &str = "安装外设权限规则失败";
pub(super) const UDEV_FAIL_EN: &str = "Failed installing peripheral udev rules";

pub(super) fn bluez_toggle_dialog_copy(
    desired: bool,
    loc: UiLocale,
) -> (&'static str, &'static str, &'static str) {
    if desired {
        (
            tr(
                loc,
                "开启 BlueZ 实验电量报告？",
                "Enable BlueZ Battery Reporting?",
            ),
            tr(
                loc,
                "将通过 Polkit 更新 BlueZ 配置并重启 bluetooth.service，已连接的蓝牙设备会短暂断开后重连。是否继续？",
                "Updates BlueZ config via Polkit and restarts bluetooth.service. Connected Bluetooth devices will briefly disconnect. Continue?",
            ),
            tr(loc, "授权并重启", "Authorize & Restart"),
        )
    } else {
        (
            tr(
                loc,
                "关闭 BlueZ 实验电量报告？",
                "Disable BlueZ Battery Reporting?",
            ),
            tr(
                loc,
                "将通过 Polkit 关闭 BlueZ 实验协议并重启 bluetooth.service，已连接的蓝牙设备会短暂断开。是否继续？",
                "Disables BlueZ experimental mode via Polkit and restarts bluetooth.service. Connected Bluetooth devices will briefly disconnect. Continue?",
            ),
            tr(loc, "关闭并重启", "Disable & Restart"),
        )
    }
}

pub(super) fn bluez_toggle_success_toast(desired: bool, loc: UiLocale) -> &'static str {
    if desired {
        tr(
            loc,
            "已开启 BlueZ 蓝牙电量报告并平滑重启蓝牙服务。",
            "Enabled BlueZ battery reporting and restarted bluetooth.service.",
        )
    } else {
        tr(
            loc,
            "已关闭 BlueZ 实验电量报告并重载蓝牙服务。",
            "Disabled BlueZ Experimental battery reporting and reloaded bluetooth.service.",
        )
    }
}

pub(super) const BLUEZ_CANCEL_ZH: &str = "已取消 Polkit 授权，蓝牙电量配置未变更。";
pub(super) const BLUEZ_CANCEL_EN: &str = "Polkit authentication cancelled; BlueZ setting unchanged.";
pub(super) const BLUEZ_FAIL_ZH: &str = "更新蓝牙电量协议失败";
pub(super) const BLUEZ_FAIL_EN: &str = "Failed updating BlueZ experimental setting";
