//! `"perf-wireless-battery"` GTK4 card builder and Polkit/refresh wiring.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_sys::{
    SystemOpsError, WirelessBatterySnapshot, install_peripheral_udev_rules_via_polkit,
    probe_wireless_battery_snapshot, set_bluez_experimental_via_polkit,
};

use super::super::hwmon_usb_power::format_polkit_err;
use super::copy_helpers::unreported_caption_copy;
use super::snapshot_render::{WirelessBatteryWidgets, render_wireless_battery_snapshot};
use crate::domains::{
    DomainCoordinator, build_group_label, build_list, build_section_card, make_pill_button,
    safe_icon, set_pointer,
};
use crate::runtime::StudioRuntime;

type RefreshSlot = Rc<RefCell<Option<Rc<dyn Fn()>>>>;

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
    summary_badge.add_css_class("nd-badge");
    summary_badge.add_css_class("nd-tabular");
    let refresh_btn = make_pill_button(tr(loc, "刷新电量", "Refresh"), false);
    actions.append(&summary_badge);
    actions.append(&refresh_btn);

    // ------------------------------------------------------------------------
    // Section A: Detected Wireless Devices with Battery / Permission Status
    // ------------------------------------------------------------------------
    let devices_section = gtk4::Box::new(gtk4::Orientation::Vertical, 6);

    let devices_hdr = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let devices_title = build_group_label(tr(
        loc,
        "已检测无线外设电量",
        "Detected Wireless Peripheral Batteries",
    ));
    devices_title.set_hexpand(true);

    let upower_badge = gtk4::Label::new(Some(tr(loc, "UPower：探测中", "UPower: Probing")));
    upower_badge.add_css_class("nd-badge");
    devices_hdr.append(&devices_title);
    devices_hdr.append(&upower_badge);
    devices_section.append(&devices_hdr);

    let devices_list = build_list();
    let init_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    init_row.add_css_class("nd-row");
    let init_lbl = gtk4::Label::new(Some(tr(
        loc,
        "正在后台探测 UPower、蓝牙 BlueZ、内核电源接口与 Razer 无线外设…",
        "Probing UPower, BlueZ, kernel HID power supplies, and Razer peripherals in the background...",
    )));
    init_lbl.add_css_class("nd-caption");
    init_lbl.set_halign(gtk4::Align::Start);
    init_lbl.set_xalign(0.0);
    init_lbl.set_wrap(true);
    init_row.append(&init_lbl);
    devices_list.append(&init_row);
    devices_section.append(&devices_list);
    body.append(&devices_section);

    // ------------------------------------------------------------------------
    // Section B: One-Click System Readiness Controls
    // ------------------------------------------------------------------------
    body.append(&build_group_label(tr(
        loc,
        "系统无线电量协议与权限控制",
        "System Readiness Controls",
    )));
    let readiness_box = build_list();

    // Row 1: BlueZ Experimental Battery Reporting
    let bluez_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
    bluez_row.add_css_class("nd-row");
    let bluez_icon = safe_icon(
        Some("bluetooth-active-symbolic"),
        "network-bluetooth-symbolic",
    );
    bluez_icon.set_pixel_size(16);
    bluez_icon.add_css_class("nd-nav-icon");
    let bluez_col = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
    bluez_col.set_hexpand(true);
    let bluez_lbl = gtk4::Label::new(Some(tr(
        loc,
        "蓝牙电量报告 (BlueZ)",
        "Bluetooth Battery Reporting (BlueZ)",
    )));
    bluez_lbl.add_css_class("nd-row-title");
    bluez_lbl.set_halign(gtk4::Align::Start);
    let bluez_desc = gtk4::Label::new(Some(tr(
        loc,
        "正在检查 /etc/bluetooth/main.conf 协议配置…",
        "Checking /etc/bluetooth/main.conf configuration...",
    )));
    bluez_desc.add_css_class("nd-caption");
    bluez_desc.set_halign(gtk4::Align::Start);
    bluez_desc.set_xalign(0.0);
    bluez_desc.set_wrap(true);
    bluez_col.append(&bluez_lbl);
    bluez_col.append(&bluez_desc);

    let bluez_badge = gtk4::Label::new(Some(tr(loc, "探测中…", "Probing...")));
    bluez_badge.add_css_class("nd-badge");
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
    udev_row.add_css_class("nd-row");
    let udev_icon = safe_icon(Some("security-high-symbolic"), "emblem-system-symbolic");
    udev_icon.set_pixel_size(16);
    udev_icon.add_css_class("nd-nav-icon");
    let udev_col = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
    udev_col.set_hexpand(true);
    let udev_lbl = gtk4::Label::new(Some(tr(
        loc,
        "无线外设 udev uaccess 权限规则",
        "Wireless Peripheral udev uaccess Rules",
    )));
    udev_lbl.add_css_class("nd-row-title");
    udev_lbl.set_halign(gtk4::Align::Start);
    let udev_desc = gtk4::Label::new(Some(tr(
        loc,
        "安装 /etc/udev/rules.d/65-niridesk-rgb.rules，允许当前会话免密读取 Razer 等无线外设 hidraw 电量。",
        "Install /etc/udev/rules.d/65-niridesk-rgb.rules so active sessions can read hidraw battery levels for Razer and compatible peripherals.",
    )));
    udev_desc.add_css_class("nd-caption");
    udev_desc.set_halign(gtk4::Align::Start);
    udev_desc.set_xalign(0.0);
    udev_desc.set_wrap(true);
    udev_col.append(&udev_lbl);
    udev_col.append(&udev_desc);

    let udev_badge = gtk4::Label::new(Some(tr(loc, "探测中…", "Probing...")));
    udev_badge.add_css_class("nd-badge");
    udev_badge.set_valign(gtk4::Align::Center);

    let udev_btn = gtk4::Button::with_label(tr(
        loc,
        "安装 / 更新权限规则",
        "Install / Update udev Rule",
    ));
    udev_btn.add_css_class("nd-pill-btn");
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
    let unreported_box = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    unreported_box.set_visible(false);

    let unrep_hdr = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let unrep_title = build_group_label(tr(
        loc,
        "未公开标准电量接口的 2.4GHz USB 外设",
        "Unreported 2.4GHz USB Wireless Peripherals",
    ));
    unrep_title.set_hexpand(true);
    let unrep_count_badge = gtk4::Label::new(None);
    unrep_count_badge.add_css_class("nd-badge");
    unrep_count_badge.add_css_class("nd-tabular");
    unrep_hdr.append(&unrep_title);
    unrep_hdr.append(&unrep_count_badge);
    unreported_box.append(&unrep_hdr);

    let unreported_list = build_list();
    unreported_box.append(&unreported_list);

    let unreported_note = gtk4::Label::new(Some(unreported_caption_copy(loc)));
    unreported_note.add_css_class("nd-caption");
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

            super::super::super::network_remote::confirm_suggested(
                Some(&parent_w),
                tr(loc, "安装无线外设 udev 权限规则？", "Install Peripheral udev Rules?"),
                tr(
                    loc,
                    "将通过 Polkit 管理员授权安装 65-niridesk-rgb.rules 并刷新 udev，以允许当前会话安全读取受支持的无线外设电量。是否继续？",
                    "Requests Polkit authorization to install 65-niridesk-rgb.rules and reload udev for non-root peripheral battery access. Continue?",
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

        let widgets = WirelessBatteryWidgets {
            rt_c,
            sum_b,
            up_b,
            dev_list,
            bz_desc,
            bz_b,
            bz_sw,
            sync_bz,
            busy_c,
            ud_b,
            ud_btn,
            unrep_box,
            unrep_cb,
            unrep_list,
            install_fn,
        };
        Rc::new(move |snap: &WirelessBatterySnapshot| {
            render_wireless_battery_snapshot(&widgets, snap, loc);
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
                super::super::super::network_remote::confirm_suggested(Some(sw), heading, body, accept, loc, do_toggle, on_cancel);
            } else {
                super::super::super::network_remote::confirm_destructive_with_cancel(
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

