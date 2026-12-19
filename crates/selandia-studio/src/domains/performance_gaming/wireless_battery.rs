//! Domain 6 Submodule — Unified Wireless Peripheral Battery Hub & One-Click Polkit Controls.
//!
//! - **What this file owns**:
//!   Card `"perf-wireless-battery"` at the top of Sub-Tab 5 (`"power-usb"`, `外设与电源`):
//!   1. **Section A — Detected Wireless Devices with Battery / Permission Status**:
//!      Aggregates wireless mice, keyboards, headsets, gamepads, and compatible devices from
//!      `probe_wireless_battery_snapshot(None)` (`UPower`, Linux kernel `power_supply`, BlueZ
//!      `Battery1`, and read-only Razer `hidraw`), displaying category symbolic icons, live tabular
//!      `%` badges (`Ok` >25%, `Warn` 11–25%, `Err` <=10%), `gtk4::ProgressBar` meters, charging
//!      status captions, and inline **"一键授权读取" / "Grant Access"** Polkit remediation for
//!      `needs_udev_permission` devices followed by immediate re-probing.
//!   2. **Section B — System Readiness Controls**:
//!      - **Bluetooth Battery Reporting (`BlueZ`)**: Live status badge + Switch toggling
//!        `[General] Experimental = true|false` in `/etc/bluetooth/main.conf` via
//!        `set_bluez_experimental_via_polkit`, automatically disabled in `read_only_mode` or when
//!        `/etc/bluetooth/main.conf` is absent.
//!      - **Universal `udev uaccess` Rule**: Status badge for `/etc/udev/rules.d/65-selandia-rgb.rules`
//!        plus 1-click **"安装 / 更新权限规则" / "Install / Update udev Rule"** button calling
//!        `install_peripheral_udev_rules_via_polkit`.
//!   3. **Section C — Unreported 2.4GHz USB Peripherals**:
//!      Shown strictly when `!snap.unreported_peripherals.is_empty()`, listing each proprietary
//!      2.4GHz receiver/peripheral (`nyx-user-content` name + `VID:PID` + `2.4GHz` badge) alongside
//!      honest guidance on switching to Bluetooth mode with BlueZ battery reporting enabled.
//! - **Explicitly does NOT touch**: Never invokes `pkexec` or writes `/etc` inside unit tests or
//!   `read_only_mode`; never performs blocking probes on the GTK main thread; never sends any HID
//!   write/configuration report (only read-only battery probing via `selandia_sys`).
//! - **Fault-isolation & safety boundaries**: Every probe and `spawn_blocking` Polkit write runs
//!   inside `coord.spawn_scoped` so results from superseded UI generations are dropped; all raw
//!   device names, `VID:PID` pairs, MAC addresses, and `/dev/hidraw*` paths carry
//!   `"nyx-user-content"`; switches use `syncing` + `glib::Propagation::Stop` guards so Polkit
//!   cancellation reverts switch state cleanly.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk4::prelude::*;
use selandia_design::tr;
use selandia_ipc::UiLocale;
use selandia_sys::{
    SystemOpsError, WirelessBatteryDevice, WirelessBatterySnapshot, WirelessBatterySource,
    WirelessChargingState, WirelessDeviceKind, install_peripheral_udev_rules_via_polkit,
    probe_wireless_battery_snapshot, set_bluez_experimental_via_polkit,
};

use super::hwmon_usb_power::format_polkit_err;
use crate::domains::{
    BadgeKind, DomainCoordinator, build_section_card, clear_box_children, configure_ellipsize,
    make_pill_button, safe_icon, set_badge_state, set_pointer,
};
use crate::runtime::StudioRuntime;

type RefreshSlot = Rc<RefCell<Option<Rc<dyn Fn()>>>>;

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

/// Pure single-language status badge copy for `/etc/udev/rules.d/65-selandia-rgb.rules`.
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

fn format_device_raw_meta(dev: &WirelessBatteryDevice) -> Option<String> {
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

/// Build Card `"perf-wireless-battery"` at the TOP of Domain 6 Sub-Tab `"power-usb"`.
pub fn build_wireless_battery_card(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
) -> gtk4::Box {
    let loc = runtime.theme_state.borrow().locale;
    let (card, actions, body) = build_section_card(
        tr(loc, "无线外设电量中心", "Wireless Device Batteries"),
        Some(tr(
            loc,
            "实时汇总 UPower、内核 HID、BlueZ 蓝牙与 Razer 无线外设电量，并提供一键权限与协议修复。",
            "Monitor live wireless mouse, keyboard, headset, and gamepad batteries across UPower, kernel HID, BlueZ, and Razer with one-click fixes.",
        )),
    );

    let summary_badge = gtk4::Label::new(Some(tr(loc, "探测中…", "Probing...")));
    summary_badge.add_css_class("nyx-badge");
    summary_badge.add_css_class("nyx-tabular");
    let refresh_btn = make_pill_button(tr(loc, "刷新电量", "Refresh"), false);
    actions.append(&summary_badge);
    actions.append(&refresh_btn);

    // ------------------------------------------------------------------------
    // Section A: Detected Wireless Devices with Battery / Permission Status
    // ------------------------------------------------------------------------
    let devices_section = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
    devices_section.add_css_class("nyx-subcard");

    let devices_hdr = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let devices_title = gtk4::Label::new(Some(tr(
        loc,
        "已检测无线外设电量",
        "Detected Wireless Peripheral Batteries",
    )));
    devices_title.add_css_class("nyx-nav-title");
    devices_title.set_halign(gtk4::Align::Start);
    devices_title.set_hexpand(true);

    let upower_badge = gtk4::Label::new(Some(tr(loc, "UPower：探测中", "UPower: Probing")));
    upower_badge.add_css_class("nyx-badge");
    devices_hdr.append(&devices_title);
    devices_hdr.append(&upower_badge);
    devices_section.append(&devices_hdr);

    let devices_list = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    let init_lbl = gtk4::Label::new(Some(tr(
        loc,
        "正在后台探测 UPower、蓝牙 BlueZ、内核电源接口与 Razer 无线外设…",
        "Probing UPower, BlueZ, kernel HID power supplies, and Razer peripherals in the background...",
    )));
    init_lbl.add_css_class("nyx-caption");
    init_lbl.set_halign(gtk4::Align::Start);
    init_lbl.set_xalign(0.0);
    init_lbl.set_wrap(true);
    devices_list.append(&init_lbl);
    devices_section.append(&devices_list);
    body.append(&devices_section);

    // ------------------------------------------------------------------------
    // Section B: One-Click System Readiness Controls
    // ------------------------------------------------------------------------
    let readiness_box = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
    readiness_box.add_css_class("nyx-subcard");

    let readiness_title = gtk4::Label::new(Some(tr(
        loc,
        "系统无线电量协议与权限控制",
        "System Readiness Controls",
    )));
    readiness_title.add_css_class("nyx-nav-title");
    readiness_title.set_halign(gtk4::Align::Start);
    readiness_box.append(&readiness_title);

    // Row 1: BlueZ Experimental Battery Reporting
    let bluez_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
    bluez_row.add_css_class("nyx-stream-row");
    let bluez_icon = safe_icon(
        Some("bluetooth-active-symbolic"),
        "network-bluetooth-symbolic",
    );
    let bluez_col = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
    bluez_col.set_hexpand(true);
    let bluez_lbl = gtk4::Label::new(Some(tr(
        loc,
        "蓝牙电量报告 (BlueZ)",
        "Bluetooth Battery Reporting (BlueZ)",
    )));
    bluez_lbl.add_css_class("nyx-nav-title");
    bluez_lbl.set_halign(gtk4::Align::Start);
    let bluez_desc = gtk4::Label::new(Some(tr(
        loc,
        "正在检查 /etc/bluetooth/main.conf 协议配置…",
        "Checking /etc/bluetooth/main.conf configuration...",
    )));
    bluez_desc.add_css_class("nyx-caption");
    bluez_desc.set_halign(gtk4::Align::Start);
    bluez_desc.set_xalign(0.0);
    bluez_desc.set_wrap(true);
    bluez_col.append(&bluez_lbl);
    bluez_col.append(&bluez_desc);

    let bluez_badge = gtk4::Label::new(Some(tr(loc, "探测中…", "Probing...")));
    bluez_badge.add_css_class("nyx-badge");
    bluez_badge.set_valign(gtk4::Align::Center);

    let bluez_switch = gtk4::Switch::builder()
        .active(false)
        .sensitive(false)
        .valign(gtk4::Align::Center)
        .build();
    bluez_switch.update_relation(&[gtk4::accessible::Relation::LabelledBy(&[
        bluez_lbl.upcast_ref(),
    ])]);
    set_pointer(&bluez_switch);

    bluez_row.append(&bluez_icon);
    bluez_row.append(&bluez_col);
    bluez_row.append(&bluez_badge);
    bluez_row.append(&bluez_switch);
    readiness_box.append(&bluez_row);

    // Row 2: Universal Peripheral udev uaccess Rules
    let udev_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
    udev_row.add_css_class("nyx-stream-row");
    let udev_icon = safe_icon(Some("security-high-symbolic"), "emblem-system-symbolic");
    let udev_col = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
    udev_col.set_hexpand(true);
    let udev_lbl = gtk4::Label::new(Some(tr(
        loc,
        "无线外设 udev uaccess 权限规则",
        "Wireless Peripheral udev uaccess Rules",
    )));
    udev_lbl.add_css_class("nyx-nav-title");
    udev_lbl.set_halign(gtk4::Align::Start);
    let udev_desc = gtk4::Label::new(Some(tr(
        loc,
        "安装 /etc/udev/rules.d/65-selandia-rgb.rules，允许当前会话免密读取 Razer 等无线外设 hidraw 电量。",
        "Install /etc/udev/rules.d/65-selandia-rgb.rules so active sessions can read hidraw battery levels for Razer and compatible peripherals.",
    )));
    udev_desc.add_css_class("nyx-caption");
    udev_desc.set_halign(gtk4::Align::Start);
    udev_desc.set_xalign(0.0);
    udev_desc.set_wrap(true);
    udev_col.append(&udev_lbl);
    udev_col.append(&udev_desc);

    let udev_badge = gtk4::Label::new(Some(tr(loc, "探测中…", "Probing...")));
    udev_badge.add_css_class("nyx-badge");
    udev_badge.set_valign(gtk4::Align::Center);

    let udev_btn = gtk4::Button::with_label(tr(
        loc,
        "安装 / 更新权限规则",
        "Install / Update udev Rule",
    ));
    udev_btn.add_css_class("nyx-pill-btn");
    udev_btn.set_valign(gtk4::Align::Center);
    set_pointer(&udev_btn);
    if runtime.read_only_mode {
        udev_btn.set_sensitive(false);
        udev_btn.set_tooltip_text(Some(tr(loc, "只读预览模式", "Read-only preview")));
    }

    udev_row.append(&udev_icon);
    udev_row.append(&udev_col);
    udev_row.append(&udev_badge);
    udev_row.append(&udev_btn);
    readiness_box.append(&udev_row);
    body.append(&readiness_box);

    // ------------------------------------------------------------------------
    // Section C: Unreported 2.4GHz USB Peripherals (hidden when empty)
    // ------------------------------------------------------------------------
    let unreported_box = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
    unreported_box.add_css_class("nyx-subcard");
    unreported_box.set_visible(false);

    let unrep_hdr = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let unrep_title = gtk4::Label::new(Some(tr(
        loc,
        "未公开标准电量接口的 2.4GHz USB 外设",
        "Unreported 2.4GHz USB Wireless Peripherals",
    )));
    unrep_title.add_css_class("nyx-nav-title");
    unrep_title.set_halign(gtk4::Align::Start);
    unrep_title.set_hexpand(true);
    let unrep_count_badge = gtk4::Label::new(None);
    unrep_count_badge.add_css_class("nyx-badge");
    unrep_count_badge.add_css_class("nyx-tabular");
    unrep_hdr.append(&unrep_title);
    unrep_hdr.append(&unrep_count_badge);
    unreported_box.append(&unrep_hdr);

    let unreported_list = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    unreported_box.append(&unreported_list);

    let unreported_note = gtk4::Label::new(Some(unreported_caption_copy(loc)));
    unreported_note.add_css_class("nyx-caption");
    unreported_note.set_halign(gtk4::Align::Start);
    unreported_note.set_xalign(0.0);
    unreported_note.set_wrap(true);
    unreported_box.append(&unreported_note);
    body.append(&unreported_box);

    // ------------------------------------------------------------------------
    // Async Probe + Polkit State Wiring
    // ------------------------------------------------------------------------
    let refresh_slot: RefreshSlot = Rc::new(RefCell::new(None));
    let refresh_slot_weak = Rc::downgrade(&refresh_slot);
    let busy_polkit = Rc::new(Cell::new(false));
    let probing = Rc::new(Cell::new(false));
    let syncing_bluez = Rc::new(Cell::new(false));

    let install_udev_with_refresh: Rc<dyn Fn(Option<gtk4::Button>)> = {
        let rt_u = runtime.clone();
        let coord_u = coord.clone();
        let busy_u = Rc::clone(&busy_polkit);
        let slot_w = refresh_slot_weak.clone();
        let udev_b = udev_btn.clone();

        Rc::new(move |trigger_btn: Option<gtk4::Button>| {
            if rt_u.read_only_mode || busy_u.get() {
                return;
            }
            let parent_w = trigger_btn.clone().unwrap_or_else(|| udev_b.clone());
            let busy_run = Rc::clone(&busy_u);
            let udev_run = udev_b.clone();
            let rt_run = rt_u.clone();
            let coord_run = coord_u.clone();
            let slot_run = slot_w.clone();
            let trig_run = trigger_btn;

            super::confirm_suggested(
                Some(&parent_w),
                tr(loc, "安装无线外设 udev 权限规则？", "Install Peripheral udev Rules?"),
                tr(
                    loc,
                    "将通过 Polkit 管理员授权安装 65-selandia-rgb.rules 并刷新 udev，以允许当前会话安全读取受支持的无线外设电量。是否继续？",
                    "Requests Polkit authorization to install 65-selandia-rgb.rules and reload udev for non-root peripheral battery access. Continue?",
                ),
                tr(loc, "授权安装", "Authorize & Install"),
                loc,
                move || {
                    busy_run.set(true);
                    udev_run.set_sensitive(false);
                    if let Some(ref btn) = trig_run {
                        btn.set_sensitive(false);
                    }

                    let busy_done = Rc::clone(&busy_run);
                    let coord_done = coord_run.clone();
                    let slot_done = slot_run.clone();
                    let udev_done = udev_run.clone();
                    let rt_done = rt_run.clone();

                    coord_run.spawn_scoped(
                        &rt_run,
                        async move {
                            tokio::task::spawn_blocking(install_peripheral_udev_rules_via_polkit)
                                .await
                                .map_err(|e| SystemOpsError::CommandFailed(e.to_string()))?
                        },
                        move |res| {
                            busy_done.set(false);
                            udev_done.set_sensitive(!rt_done.read_only_mode);
                            if let Some(btn) = trig_run {
                                btn.set_sensitive(!rt_done.read_only_mode);
                            }
                            match res {
                                Ok(()) => {
                                    coord_done.toast(tr(
                                        loc,
                                        "已安装无线外设 udev 权限规则并刷新设备，正在重新读取电量。",
                                        "Installed peripheral udev rules and reloaded devices; refreshing battery telemetry.",
                                    ));
                                }
                                Err(ref err) => {
                                    let msg = format_polkit_err(
                                        err,
                                        "已取消 Polkit 授权，外设权限规则未变更。",
                                        "Polkit authentication cancelled; peripheral udev rules unchanged.",
                                        "安装外设权限规则失败",
                                        "Failed installing peripheral udev rules",
                                        loc,
                                    );
                                    coord_done.toast(&msg);
                                }
                            }
                            if let Some(slot) = slot_done.upgrade()
                                && let Some(ref rf) = *slot.borrow()
                            {
                                rf();
                            }
                        },
                    );
                },
                || {},
            );
        })
    };

    let apply_snapshot: Rc<dyn Fn(&WirelessBatterySnapshot)> = {
        let rt_c = runtime.clone();
        let sum_b = summary_badge.clone();
        let up_b = upower_badge.clone();
        let dev_list = devices_list.clone();
        let bz_desc = bluez_desc.clone();
        let bz_b = bluez_badge.clone();
        let bz_sw = bluez_switch.clone();
        let sync_bz = Rc::clone(&syncing_bluez);
        let busy_c = Rc::clone(&busy_polkit);
        let ud_b = udev_badge.clone();
        let ud_btn = udev_btn.clone();
        let unrep_box = unreported_box.clone();
        let unrep_cb = unrep_count_badge.clone();
        let unrep_list = unreported_list.clone();
        let install_fn = Rc::clone(&install_udev_with_refresh);

        Rc::new(move |snap: &WirelessBatterySnapshot| {
            let (sum_kind, sum_txt) = summary_badge_copy(snap, loc);
            set_badge_state(&sum_b, sum_kind, &sum_txt);

            if snap.upower_available {
                set_badge_state(&up_b, BadgeKind::Ok, tr(loc, "UPower 在线", "UPower Online"));
            } else {
                set_badge_state(
                    &up_b,
                    BadgeKind::Neutral,
                    tr(loc, "UPower 未运行", "UPower Offline"),
                );
            }

            // Section A: Devices
            clear_box_children(&dev_list);
            if snap.devices.is_empty() {
                let empty_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
                empty_row.add_css_class("nyx-stream-row");
                let icon = safe_icon(Some("battery-good-symbolic"), "input-mouse-symbolic");
                let empty_lbl = gtk4::Label::new(Some(tr(
                    loc,
                    "暂未检测到带有电量报告的无线外设。本中心会自动支持 UPower、内核 HID、蓝牙 BlueZ 与 Razer 无线外设。",
                    "No wireless peripheral batteries detected yet. Automatically supports UPower, kernel HID, Bluetooth BlueZ, and Razer wireless peripherals.",
                )));
                empty_lbl.add_css_class("nyx-caption");
                empty_lbl.set_halign(gtk4::Align::Start);
                empty_lbl.set_xalign(0.0);
                empty_lbl.set_wrap(true);
                empty_lbl.set_hexpand(true);
                empty_row.append(&icon);
                empty_row.append(&empty_lbl);
                dev_list.append(&empty_row);
            } else {
                for dev in &snap.devices {
                    let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
                    row.add_css_class("nyx-stream-row");

                    let icon = safe_icon(Some(dev.kind.icon_name()), "battery-good-symbolic");
                    icon.set_pixel_size(20);
                    icon.set_valign(gtk4::Align::Center);

                    let info_col = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
                    info_col.set_hexpand(true);

                    let top_line = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
                    let display_name = if dev.name.trim().is_empty() {
                        device_kind_fallback_name(dev.kind, loc)
                    } else {
                        dev.name.trim()
                    };
                    let name_lbl = gtk4::Label::new(Some(display_name));
                    name_lbl.add_css_class("nyx-nav-title");
                    name_lbl.add_css_class("nyx-user-content");
                    name_lbl.set_halign(gtk4::Align::Start);
                    configure_ellipsize(&name_lbl, 34);
                    name_lbl.set_tooltip_text(Some(display_name));

                    let source_badge =
                        gtk4::Label::new(Some(battery_source_label(dev.source, loc)));
                    source_badge.add_css_class("nyx-badge");
                    source_badge.set_valign(gtk4::Align::Center);

                    top_line.append(&name_lbl);
                    top_line.append(&source_badge);
                    info_col.append(&top_line);

                    let sub_line = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
                    let status_txt = if dev.percent.is_some() {
                        charging_state_label(dev.charging_state, loc)
                    } else if dev.needs_udev_permission {
                        tr(
                            loc,
                            "当前会话缺少外设读取权限，授权后即可显示实时电量",
                            "Session lacks read permission; grant access to read live battery",
                        )
                    } else {
                        tr(
                            loc,
                            "已发现外设，正在等待设备上报电量百分比",
                            "Device detected; waiting for battery percentage report",
                        )
                    };
                    let status_lbl = gtk4::Label::new(Some(status_txt));
                    status_lbl.add_css_class("nyx-caption");
                    status_lbl.set_halign(gtk4::Align::Start);
                    sub_line.append(&status_lbl);

                    if let Some(meta) = format_device_raw_meta(dev) {
                        let meta_lbl = gtk4::Label::new(Some(&meta));
                        meta_lbl.add_css_class("nyx-caption");
                        meta_lbl.add_css_class("nyx-tabular");
                        meta_lbl.add_css_class("nyx-user-content");
                        meta_lbl.set_halign(gtk4::Align::Start);
                        configure_ellipsize(&meta_lbl, 36);
                        sub_line.append(&meta_lbl);
                    }
                    info_col.append(&sub_line);

                    row.append(&icon);
                    row.append(&info_col);

                    if let Some(pct) = dev.percent {
                        let kind = battery_percent_badge_kind(pct);
                        let bar = gtk4::ProgressBar::new();
                        bar.add_css_class("nyx-meter");
                        bar.update_property(&[gtk4::accessible::Property::Label(display_name)]);
                        match kind {
                            BadgeKind::Warn => bar.add_css_class("warn"),
                            BadgeKind::Err => bar.add_css_class("err"),
                            _ => {}
                        }
                        bar.set_fraction(f64::from(pct.min(100)) / 100.0);
                        bar.set_size_request(96, -1);
                        bar.set_valign(gtk4::Align::Center);

                        let pct_badge = gtk4::Label::new(None);
                        set_badge_state(&pct_badge, kind, &format!("{pct}%"));
                        pct_badge.add_css_class("nyx-tabular");
                        pct_badge.set_valign(gtk4::Align::Center);

                        row.append(&bar);
                        row.append(&pct_badge);
                    } else if dev.needs_udev_permission {
                        let perm_badge = gtk4::Label::new(None);
                        set_badge_state(
                            &perm_badge,
                            BadgeKind::Warn,
                            tr(loc, "需要外设权限", "Permission Needed"),
                        );
                        perm_badge.set_valign(gtk4::Align::Center);

                        let grant_btn =
                            gtk4::Button::with_label(tr(loc, "一键授权读取", "Grant Access"));
                        grant_btn.add_css_class("nyx-action-primary");
                        grant_btn.set_valign(gtk4::Align::Center);
                        set_pointer(&grant_btn);
                        if rt_c.read_only_mode {
                            grant_btn.set_sensitive(false);
                            grant_btn
                                .set_tooltip_text(Some(tr(loc, "只读预览模式", "Read-only preview")));
                        } else {
                            grant_btn.set_sensitive(!busy_c.get());
                            let inst = Rc::clone(&install_fn);
                            grant_btn.connect_clicked(move |btn| {
                                inst(Some(btn.clone()));
                            });
                        }

                        row.append(&perm_badge);
                        row.append(&grant_btn);
                    } else {
                        let wait_badge = gtk4::Label::new(None);
                        set_badge_state(
                            &wait_badge,
                            BadgeKind::Neutral,
                            tr(loc, "等待上报", "Pending"),
                        );
                        wait_badge.set_valign(gtk4::Align::Center);
                        row.append(&wait_badge);
                    }

                    dev_list.append(&row);
                }
            }

            // Section B Row 1: BlueZ Experimental state
            let (bz_kind, bz_txt, bz_tip) =
                bluez_experimental_status_copy(snap.bluez_experimental_enabled, loc);
            set_badge_state(&bz_b, bz_kind, bz_txt);
            bz_desc.set_text(bz_tip);

            sync_bz.set(true);
            let bz_on = snap.bluez_experimental_enabled == Some(true);
            bz_sw.set_active(bz_on);
            bz_sw.set_state(bz_on);
            sync_bz.set(false);
            let bz_can_edit =
                !rt_c.read_only_mode && snap.bluez_experimental_enabled.is_some() && !busy_c.get();
            bz_sw.set_sensitive(bz_can_edit);
            if rt_c.read_only_mode {
                bz_sw.set_tooltip_text(Some(tr(loc, "只读预览模式", "Read-only preview")));
            } else if snap.bluez_experimental_enabled.is_none() {
                bz_sw.set_tooltip_text(Some(tr(
                    loc,
                    "未检测到 /etc/bluetooth/main.conf",
                    "/etc/bluetooth/main.conf not found",
                )));
            } else {
                bz_sw.set_tooltip_text(Some(tr(
                    loc,
                    "通过 Polkit 切换 /etc/bluetooth/main.conf 中的 BlueZ 实验协议",
                    "Toggle BlueZ Experimental battery reporting in /etc/bluetooth/main.conf via Polkit",
                )));
            }

            // Section B Row 2: Peripheral udev rule state
            let (ud_kind, ud_txt) = udev_rule_status_copy(snap.peripheral_udev_rule_installed, loc);
            set_badge_state(&ud_b, ud_kind, ud_txt);
            for cls in ["nyx-pill-btn", "nyx-action-primary"] {
                ud_btn.remove_css_class(cls);
            }
            if snap.peripheral_udev_rule_installed {
                ud_btn.add_css_class("nyx-pill-btn");
            } else {
                ud_btn.add_css_class("nyx-action-primary");
            }
            ud_btn.set_sensitive(!rt_c.read_only_mode && !busy_c.get());

            // Section C: Unreported 2.4GHz USB Peripherals
            clear_box_children(&unrep_list);
            if snap.unreported_peripherals.is_empty() {
                unrep_box.set_visible(false);
            } else {
                unrep_box.set_visible(true);
                unrep_cb.set_text(&match loc {
                    UiLocale::ZhCn => format!("{} 台", snap.unreported_peripherals.len()),
                    UiLocale::EnUs => format!("{}", snap.unreported_peripherals.len()),
                });
                for p in &snap.unreported_peripherals {
                    let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
                    row.add_css_class("nyx-stream-row");

                    let icon = safe_icon(Some(p.kind.icon_name()), "input-gaming-symbolic");
                    let name_lbl = gtk4::Label::new(Some(&p.name));
                    name_lbl.add_css_class("nyx-nav-title");
                    name_lbl.add_css_class("nyx-user-content");
                    name_lbl.set_halign(gtk4::Align::Start);
                    name_lbl.set_hexpand(true);
                    configure_ellipsize(&name_lbl, 38);

                    let vid_pid_lbl = gtk4::Label::new(Some(&p.vid_pid));
                    vid_pid_lbl.add_css_class("nyx-badge");
                    vid_pid_lbl.add_css_class("nyx-tabular");
                    vid_pid_lbl.add_css_class("nyx-user-content");

                    let hz_badge = gtk4::Label::new(Some("2.4GHz"));
                    hz_badge.add_css_class("nyx-badge");

                    row.append(&icon);
                    row.append(&name_lbl);
                    row.append(&vid_pid_lbl);
                    row.append(&hz_badge);
                    unrep_list.append(&row);
                }
            }
        })
    };

    let run_refresh: Rc<dyn Fn()> = {
        let rt_r = runtime.clone();
        let coord_r = coord.clone();
        let apply_fn = Rc::clone(&apply_snapshot);
        let probing_r = Rc::clone(&probing);
        let ref_btn = refresh_btn.clone();

        Rc::new(move || {
            if probing_r.replace(true) {
                return;
            }
            ref_btn.set_sensitive(false);
            let apply_done = Rc::clone(&apply_fn);
            let probing_done = Rc::clone(&probing_r);
            let btn_done = ref_btn.clone();
            coord_r.spawn_scoped(
                &rt_r,
                async move { probe_wireless_battery_snapshot(None).await },
                move |snap| {
                    probing_done.set(false);
                    btn_done.set_sensitive(true);
                    apply_done(&snap);
                },
            );
        })
    };
    *refresh_slot.borrow_mut() = Some(Rc::clone(&run_refresh));
    {
        let slot_clear = Rc::clone(&refresh_slot);
        card.connect_destroy(move |_| {
            *slot_clear.borrow_mut() = None;
        });
    }

    {
        let rf = Rc::clone(&run_refresh);
        refresh_btn.connect_clicked(move |_| rf());
    }

    // Wire Section B Row 1: BlueZ Experimental Polkit Switch (with restart warning dialog)
    {
        let rt_run = runtime.clone();
        let coord_run = coord.clone();
        let sync_c = Rc::clone(&syncing_bluez);
        let busy_c = Rc::clone(&busy_polkit);
        let slot_w = refresh_slot_weak;

        bluez_switch.connect_state_set(move |sw, desired| {
            if sync_c.get() {
                return glib::Propagation::Proceed;
            }
            if rt_run.read_only_mode || busy_c.get() {
                return glib::Propagation::Stop;
            }
            let (heading, body, accept) = if desired {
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
            };

            let sw_run = sw.clone();
            let sw_cancel = sw.clone();
            let sync_cancel = Rc::clone(&sync_c);
            let sync_fin = Rc::clone(&sync_c);
            let busy_fin = Rc::clone(&busy_c);
            let rt_inner = rt_run.clone();
            let coord_fin = coord_run.clone();
            let slot_fin = slot_w.clone();

            let do_toggle = move || {
                busy_fin.set(true);
                sw_run.set_sensitive(false);

                let sw_done = sw_run.clone();
                let sync_done = Rc::clone(&sync_fin);
                let busy_done = Rc::clone(&busy_fin);
                let coord_done = coord_fin.clone();
                let slot_done = slot_fin.clone();

                coord_fin.spawn_scoped(
                    &rt_inner,
                    async move {
                        tokio::task::spawn_blocking(move || {
                            set_bluez_experimental_via_polkit(desired)
                        })
                        .await
                        .map_err(|e| SystemOpsError::CommandFailed(e.to_string()))?
                    },
                    move |res| {
                        busy_done.set(false);
                        // Leave sensitivity controlled by the subsequent `apply_snapshot` refresh.
                        match res {
                            Ok(()) => {
                                sync_done.set(true);
                                sw_done.set_active(desired);
                                sw_done.set_state(desired);
                                sync_done.set(false);
                                let msg = if desired {
                                    tr(
                                        loc,
                                        "已开启 BlueZ 蓝牙电量报告并平滑重启蓝牙服务。",
                                        "Enabled BlueZ battery reporting and restarted bluetooth.service.",
                                    )
                                } else {
                                    tr(
                                        loc,
                                        "已关闭 BlueZ 实验电量报告并重载蓝牙服务。",
                                        "Disabled BlueZ Experimental battery reporting.",
                                    )
                                };
                                coord_done.toast(msg);
                            }
                            Err(ref err) => {
                                sync_done.set(true);
                                sw_done.set_active(!desired);
                                sw_done.set_state(!desired);
                                sync_done.set(false);
                                let msg = format_polkit_err(
                                    err,
                                    "已取消 Polkit 授权，蓝牙电量配置未变更。",
                                    "Polkit authentication cancelled; BlueZ setting unchanged.",
                                    "更新蓝牙电量协议失败",
                                    "Failed updating BlueZ experimental setting",
                                    loc,
                                );
                                coord_done.toast(&msg);
                            }
                        }
                        if let Some(slot) = slot_done.upgrade()
                            && let Some(ref rf) = *slot.borrow()
                        {
                            rf();
                        }
                    },
                );
            };
            let on_cancel = move || {
                sync_cancel.set(true);
                sw_cancel.set_active(!desired);
                sw_cancel.set_state(!desired);
                sync_cancel.set(false);
            };
            if desired {
                super::confirm_suggested(Some(sw), heading, body, accept, loc, do_toggle, on_cancel);
            } else {
                super::confirm_destructive_with_cancel(
                    Some(sw),
                    heading,
                    body,
                    accept,
                    loc,
                    do_toggle,
                    on_cancel,
                );
            }
            glib::Propagation::Stop
        });
    }

    // Wire Section B Row 2: Install / Update peripheral udev rules button
    {
        let inst = Rc::clone(&install_udev_with_refresh);
        udev_btn.connect_clicked(move |_| inst(None));
    }

    run_refresh();
    card
}

#[cfg(test)]
mod tests {
    use super::*;
    use selandia_design::validate_single_language_copy;
    use selandia_sys::UnreportedWirelessPeripheral;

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
                    "安装 /etc/udev/rules.d/65-selandia-rgb.rules，允许当前会话免密读取 Razer 等无线外设 hidraw 电量。",
                    "Install /etc/udev/rules.d/65-selandia-rgb.rules so active sessions can read hidraw battery levels for Razer and compatible peripherals.",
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
}
