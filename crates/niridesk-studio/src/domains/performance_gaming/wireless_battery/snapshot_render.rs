//! Snapshot rendering helper updating Sections A/B/C of `"perf-wireless-battery"`.

use std::cell::Cell;
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::WirelessBatterySnapshot;

use super::copy_helpers::{
    battery_percent_badge_kind, battery_source_label, bluez_experimental_status_copy,
    charging_state_label, device_kind_fallback_name, format_device_raw_meta, summary_badge_copy,
    udev_rule_status_copy,
};
use crate::domains::{
    BadgeKind, clear_box_children, configure_ellipsize, safe_icon, set_badge_state, set_pointer,
};
use crate::runtime::StudioRuntime;

pub(super) struct WirelessBatteryWidgets {
    pub(super) rt_c: StudioRuntime,
    pub(super) sum_b: gtk4::Label,
    pub(super) up_b: gtk4::Label,
    pub(super) dev_list: gtk4::Box,
    pub(super) bz_desc: gtk4::Label,
    pub(super) bz_b: gtk4::Label,
    pub(super) bz_sw: gtk4::Switch,
    pub(super) sync_bz: Rc<Cell<bool>>,
    pub(super) busy_c: Rc<Cell<bool>>,
    pub(super) ud_b: gtk4::Label,
    pub(super) ud_btn: gtk4::Button,
    pub(super) unrep_box: gtk4::Box,
    pub(super) unrep_cb: gtk4::Label,
    pub(super) unrep_list: gtk4::Box,
    pub(super) install_fn: Rc<dyn Fn(Option<gtk4::Button>)>,
}

pub(super) fn render_wireless_battery_snapshot(
    widgets: &WirelessBatteryWidgets,
    snap: &WirelessBatterySnapshot,
    loc: UiLocale,
) {
    let rt_c = &widgets.rt_c;
    let sum_b = &widgets.sum_b;
    let up_b = &widgets.up_b;
    let dev_list = &widgets.dev_list;
    let bz_desc = &widgets.bz_desc;
    let bz_b = &widgets.bz_b;
    let bz_sw = &widgets.bz_sw;
    let sync_bz = &widgets.sync_bz;
    let busy_c = &widgets.busy_c;
    let ud_b = &widgets.ud_b;
    let ud_btn = &widgets.ud_btn;
    let unrep_box = &widgets.unrep_box;
    let unrep_cb = &widgets.unrep_cb;
    let unrep_list = &widgets.unrep_list;
    let install_fn = &widgets.install_fn;
            let (sum_kind, sum_txt) = summary_badge_copy(snap, loc);
            set_badge_state(sum_b, sum_kind, &sum_txt);

            if snap.upower_available {
                set_badge_state(up_b, BadgeKind::Ok, tr(loc, "UPower 在线", "UPower Online"));
            } else {
                set_badge_state(
                    up_b,
                    BadgeKind::Neutral,
                    tr(loc, "UPower 未运行", "UPower Offline"),
                );
            }

            // Section A: Devices
            clear_box_children(dev_list);
            if snap.devices.is_empty() {
                let empty_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
                empty_row.add_css_class("nd-row");
                let icon = safe_icon(Some("battery-good-symbolic"), "input-mouse-symbolic");
                icon.set_pixel_size(16);
                icon.add_css_class("nd-nav-icon");
                let empty_lbl = gtk4::Label::new(Some(tr(
                    loc,
                    "暂未检测到带有电量报告的无线外设。本中心会自动支持 UPower、内核 HID、蓝牙 BlueZ 与 Razer 无线外设。",
                    "No wireless peripheral batteries detected yet. Automatically supports UPower, kernel HID, Bluetooth BlueZ, and Razer wireless peripherals.",
                )));
                empty_lbl.add_css_class("nd-caption");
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
                    row.add_css_class("nd-row");

                    let icon = safe_icon(Some(dev.kind.icon_name()), "battery-good-symbolic");
                    icon.set_pixel_size(16);
                    icon.add_css_class("nd-nav-icon");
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
                    name_lbl.add_css_class("nd-nav-title");
                    name_lbl.add_css_class("nd-user-content");
                    name_lbl.set_halign(gtk4::Align::Start);
                    configure_ellipsize(&name_lbl, 34);
                    name_lbl.set_tooltip_text(Some(display_name));

                    let source_badge =
                        gtk4::Label::new(Some(battery_source_label(dev.source, loc)));
                    source_badge.add_css_class("nd-badge");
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
                    status_lbl.add_css_class("nd-caption");
                    status_lbl.set_halign(gtk4::Align::Start);
                    sub_line.append(&status_lbl);

                    if let Some(meta) = format_device_raw_meta(dev) {
                        let meta_lbl = gtk4::Label::new(Some(&meta));
                        meta_lbl.add_css_class("nd-caption");
                        meta_lbl.add_css_class("nd-tabular");
                        meta_lbl.add_css_class("nd-user-content");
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
                        bar.add_css_class("nd-meter");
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
                        pct_badge.add_css_class("nd-tabular");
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
                        grant_btn.add_css_class("nd-action-primary");
                        grant_btn.set_valign(gtk4::Align::Center);
                        set_pointer(&grant_btn);
                        if rt_c.read_only_mode {
                            grant_btn.set_sensitive(false);
                            grant_btn
                                .set_tooltip_text(Some(tr(loc, "只读预览模式", "Read-only preview")));
                        } else {
                            grant_btn.set_sensitive(!busy_c.get());
                            let inst = Rc::clone(install_fn);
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
            set_badge_state(bz_b, bz_kind, bz_txt);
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
            set_badge_state(ud_b, ud_kind, ud_txt);
            for cls in ["nd-pill-btn", "nd-action-primary"] {
                ud_btn.remove_css_class(cls);
            }
            if snap.peripheral_udev_rule_installed {
                ud_btn.add_css_class("nd-pill-btn");
            } else {
                ud_btn.add_css_class("nd-action-primary");
            }
            ud_btn.set_sensitive(!rt_c.read_only_mode && !busy_c.get());

            // Section C: Unreported 2.4GHz USB Peripherals
            clear_box_children(unrep_list);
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
                    row.add_css_class("nd-row");
                    row.add_css_class("compact");

                    let icon = safe_icon(Some(p.kind.icon_name()), "input-gaming-symbolic");
                    icon.set_pixel_size(16);
                    icon.add_css_class("nd-nav-icon");
                    let name_lbl = gtk4::Label::new(Some(&p.name));
                    name_lbl.add_css_class("nd-row-title");
                    name_lbl.add_css_class("nd-user-content");
                    name_lbl.set_halign(gtk4::Align::Start);
                    name_lbl.set_hexpand(true);
                    configure_ellipsize(&name_lbl, 38);

                    let vid_pid_lbl = gtk4::Label::new(Some(&p.vid_pid));
                    vid_pid_lbl.add_css_class("nd-badge");
                    vid_pid_lbl.add_css_class("nd-tabular");
                    vid_pid_lbl.add_css_class("nd-user-content");

                    let hz_badge = gtk4::Label::new(Some("2.4GHz"));
                    hz_badge.add_css_class("nd-badge");

                    row.append(&icon);
                    row.append(&name_lbl);
                    row.append(&vid_pid_lbl);
                    row.append(&hz_badge);
                    unrep_list.append(&row);
                }
            }
}
