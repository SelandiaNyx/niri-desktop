//! Render passive service reports. Never install permission rules
//! or infer physical radio frequency or battery support from a USB name.

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::WirelessBatterySnapshot;

use super::copy_helpers::{
    battery_percent_badge_kind, battery_source_label, charging_state_label,
    device_kind_fallback_name, format_device_raw_meta, summary_badge_copy,
};
use crate::domains::{
    BadgeKind, clear_box_children, configure_ellipsize, safe_icon, set_badge_state,
};

pub(super) struct WirelessBatteryWidgets {
    pub(super) sum_b: gtk4::Label,
    pub(super) up_b: gtk4::Label,
    pub(super) dev_list: gtk4::Box,
    pub(super) unrep_box: gtk4::Box,
    pub(super) unrep_cb: gtk4::Label,
    pub(super) unrep_list: gtk4::Box,
}

pub(super) fn render_wireless_battery_snapshot(
    widgets: &WirelessBatteryWidgets,
    snap: &WirelessBatterySnapshot,
    loc: UiLocale,
) {
    let sum_b = &widgets.sum_b;
    let up_b = &widgets.up_b;
    let dev_list = &widgets.dev_list;
    let unrep_box = &widgets.unrep_box;
    let unrep_cb = &widgets.unrep_cb;
    let unrep_list = &widgets.unrep_list;
    let (sum_kind, sum_txt) = summary_badge_copy(snap, loc);
    set_badge_state(sum_b, sum_kind, &sum_txt);

    if snap.upower_available {
        set_badge_state(up_b, BadgeKind::Ok, tr(loc, "UPower 在线", "UPower Online"));
    } else {
        set_badge_state(
            up_b,
            BadgeKind::Neutral,
            tr(loc, "UPower 不可用", "UPower unavailable"),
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
            "暂未收到外设电量。部分设备仅在连接后上报，或需要单独读取。",
            "No battery reports yet. Some devices only report while connected or require a separate reading.",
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

            let source_badge = gtk4::Label::new(Some(battery_source_label(dev.source, loc)));
            source_badge.add_css_class("nd-badge");
            source_badge.set_valign(gtk4::Align::Center);

            top_line.append(&name_lbl);
            top_line.append(&source_badge);
            info_col.append(&top_line);

            let sub_line = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
            let status_txt = if dev.has_reading() {
                charging_state_label(dev.charging_state, loc)
            } else if dev.needs_udev_permission {
                tr(
                    loc,
                    "当前会话无法读取此外设",
                    "Access is unavailable in this session",
                )
            } else {
                tr(loc, "当前设备还没有电量报告", "No battery report yet")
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
            } else if let Some(level) = dev.level {
                use niridesk_sys::WirelessBatteryLevel::*;
                let kind = match level {
                    Critical => BadgeKind::Err,
                    Low => BadgeKind::Warn,
                    _ => BadgeKind::Ok,
                };
                let badge = gtk4::Label::new(None);
                let (zh, en) = level.labels();
                set_badge_state(&badge, kind, tr(loc, zh, en));
                badge.set_valign(gtk4::Align::Center);
                row.append(&badge);
            } else if dev.needs_udev_permission {
                let perm_badge = gtk4::Label::new(None);
                set_badge_state(
                    &perm_badge,
                    BadgeKind::Warn,
                    tr(loc, "需要外设权限", "Permission Needed"),
                );
                perm_badge.set_valign(gtk4::Align::Center);

                row.append(&perm_badge);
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

    // Unverified USB receiver hints.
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

            let bus_badge = gtk4::Label::new(Some("USB"));
            bus_badge.add_css_class("nd-badge");

            row.append(&icon);
            row.append(&name_lbl);
            row.append(&vid_pid_lbl);
            row.append(&bus_badge);
            unrep_list.append(&row);
        }
    }
}
