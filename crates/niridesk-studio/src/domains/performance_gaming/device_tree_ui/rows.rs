//! PCIe/IOMMU and USB hardware topology row builders for `"perf-device-tree"`.
//!
//! - **What this file owns**: `render_pcie_section` and `render_usb_section`.
//! - **Copy purity invariant**: All raw hardware vendor, model, driver, BDF, and bus strings
//!   carry `"nd-user-content"`.

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{PcieDeviceInfo, UsbDeviceNode};

use crate::domains::{BadgeKind, build_group_label, configure_ellipsize, set_badge_state};

pub(super) fn render_pcie_section(
    lb: &gtk4::Box,
    matched_pcie: &[&PcieDeviceInfo],
    loc: UiLocale,
) {
    let pcie_hdr = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    pcie_hdr.add_css_class("nd-row");
    pcie_hdr.add_css_class("compact");
    let h_lbl = build_group_label(tr(loc, "PCIe 与 IOMMU 设备", "PCIe & IOMMU Devices"));
    h_lbl.set_hexpand(true);

    let h_cnt = gtk4::Label::new(Some(&match loc {
        UiLocale::ZhCn => format!("{} 项", matched_pcie.len()),
        UiLocale::EnUs => format!("{} devices", matched_pcie.len()),
    }));
    h_cnt.add_css_class("nd-badge");
    h_cnt.add_css_class("nd-tabular");
    pcie_hdr.append(&h_lbl);
    pcie_hdr.append(&h_cnt);
    lb.append(&pcie_hdr);

    for dev in matched_pcie {
        let row = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
        row.add_css_class("nd-row");
        row.add_css_class("compact");

        let top = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        let dev_lbl = gtk4::Label::new(Some(&dev.device_name));
        dev_lbl.add_css_class("nd-row-title");
        dev_lbl.add_css_class("nd-user-content");
        dev_lbl.set_halign(gtk4::Align::Start);
        dev_lbl.set_hexpand(true);
        configure_ellipsize(&dev_lbl, 42);

        let bdf_badge = gtk4::Label::new(Some(&dev.bdf));
        bdf_badge.add_css_class("nd-badge");
        bdf_badge.add_css_class("nd-tabular");
        bdf_badge.add_css_class("nd-user-content");

        let id_badge = gtk4::Label::new(Some(&format!("{}:{}", dev.vendor_id, dev.device_id)));
        id_badge.add_css_class("nd-badge");
        id_badge.add_css_class("nd-tabular");
        id_badge.add_css_class("nd-user-content");

        top.append(&dev_lbl);
        top.append(&bdf_badge);
        top.append(&id_badge);

        if let Some(group_id) = dev.iommu_group {
            let iommu_badge = gtk4::Label::new(None);
            set_badge_state(
                &iommu_badge,
                BadgeKind::Accent,
                &format!("IOMMU #{group_id}"),
            );
            iommu_badge.add_css_class("nd-tabular");
            top.append(&iommu_badge);
        }
        row.append(&top);

        let bot = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        let sub_lbl = gtk4::Label::new(Some(&format!("{} · {}", dev.vendor_name, dev.class_name)));
        sub_lbl.add_css_class("nd-caption");
        sub_lbl.add_css_class("nd-user-content");
        sub_lbl.set_halign(gtk4::Align::Start);
        sub_lbl.set_hexpand(true);
        configure_ellipsize(&sub_lbl, 48);
        bot.append(&sub_lbl);

        let drv_badge = gtk4::Label::new(None);
        if let Some(ref drv) = dev.driver {
            set_badge_state(&drv_badge, BadgeKind::Ok, drv);
            drv_badge.add_css_class("nd-user-content");
        } else {
            set_badge_state(
                &drv_badge,
                BadgeKind::Neutral,
                tr(loc, "未绑定驱动", "Unbound"),
            );
        }
        bot.append(&drv_badge);

        if let Some(link) = dev.link_summary() {
            let link_badge = gtk4::Label::new(Some(&link));
            link_badge.add_css_class("nd-badge");
            link_badge.add_css_class("nd-tabular");
            link_badge.add_css_class("nd-user-content");
            bot.append(&link_badge);
        }
        if let Some(ref pwr) = dev.runtime_status {
            let pwr_badge = gtk4::Label::new(Some(pwr));
            pwr_badge.add_css_class("nd-badge");
            pwr_badge.add_css_class("nd-user-content");
            bot.append(&pwr_badge);
        }
        row.append(&bot);
        lb.append(&row);
    }
}

pub(super) fn render_usb_section(lb: &gtk4::Box, matched_usb: &[&UsbDeviceNode], loc: UiLocale) {
    let usb_hdr = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let h_lbl = build_group_label(tr(loc, "USB 拓扑与传输速率", "USB Topology & Bus Speeds"));
    h_lbl.set_hexpand(true);

    let h_cnt = gtk4::Label::new(Some(&match loc {
        UiLocale::ZhCn => format!("{} 项", matched_usb.len()),
        UiLocale::EnUs => format!("{} devices", matched_usb.len()),
    }));
    h_cnt.add_css_class("nd-badge");
    h_cnt.add_css_class("nd-tabular");
    usb_hdr.add_css_class("nd-row");
    usb_hdr.add_css_class("compact");
    usb_hdr.append(&h_lbl);
    usb_hdr.append(&h_cnt);
    lb.append(&usb_hdr);

    for usb in matched_usb {
        let row = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
        row.add_css_class("nd-row");
        row.add_css_class("compact");

        let top = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        let title_lbl = gtk4::Label::new(Some(&format!(
            "{} · {}",
            usb.manufacturer, usb.product_name
        )));
        title_lbl.add_css_class("nd-row-title");
        title_lbl.add_css_class("nd-user-content");
        title_lbl.set_halign(gtk4::Align::Start);
        title_lbl.set_hexpand(true);
        configure_ellipsize(&title_lbl, 40);

        let bus_badge = gtk4::Label::new(Some(&usb.sysfs_id));
        bus_badge.add_css_class("nd-badge");
        bus_badge.add_css_class("nd-tabular");
        bus_badge.add_css_class("nd-user-content");

        let vid_pid_badge = gtk4::Label::new(Some(&format!("{}:{}", usb.vendor_id, usb.product_id)));
        vid_pid_badge.add_css_class("nd-badge");
        vid_pid_badge.add_css_class("nd-tabular");
        vid_pid_badge.add_css_class("nd-user-content");

        top.append(&title_lbl);
        top.append(&bus_badge);
        top.append(&vid_pid_badge);

        if usb.is_root_hub {
            let hub_badge = gtk4::Label::new(Some(tr(loc, "根集线器", "Root Hub")));
            hub_badge.add_css_class("nd-badge");
            top.append(&hub_badge);
        }

        if let Some(ref spd) = usb.speed_mbps {
            let speed_val = spd.parse::<f64>().ok().filter(|v| v.is_finite()).unwrap_or(0.0);
            let kind = if speed_val >= 5000.0 {
                BadgeKind::Accent
            } else if speed_val >= 480.0 {
                BadgeKind::Ok
            } else {
                BadgeKind::Neutral
            };
            let spd_badge = gtk4::Label::new(None);
            set_badge_state(&spd_badge, kind, &format!("{spd} Mbps"));
            spd_badge.add_css_class("nd-tabular");
            top.append(&spd_badge);
        }
        row.append(&top);

        let bot = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        if usb.interface_drivers.is_empty() {
            let no_drv = gtk4::Label::new(Some(tr(loc, "无绑定接口驱动", "No Interface Driver")));
            no_drv.add_css_class("nd-caption");
            no_drv.set_halign(gtk4::Align::Start);
            bot.append(&no_drv);
        } else {
            const MAX_USB_DRIVERS: usize = 4;
            for drv in usb.interface_drivers.iter().take(MAX_USB_DRIVERS) {
                let drv_b = gtk4::Label::new(None);
                set_badge_state(&drv_b, BadgeKind::Ok, drv);
                drv_b.add_css_class("nd-user-content");
                bot.append(&drv_b);
            }
            if usb.interface_drivers.len() > MAX_USB_DRIVERS {
                let extra = usb.interface_drivers.len() - MAX_USB_DRIVERS;
                let more_b = gtk4::Label::new(Some(&format!("+{extra}")));
                more_b.add_css_class("nd-badge");
                more_b.add_css_class("nd-tabular");
                bot.append(&more_b);
            }
        }

        let spacer = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
        spacer.set_hexpand(true);
        bot.append(&spacer);

        let pwr_k = gtk4::Label::new(Some(tr(loc, "电源：", "Power:")));
        pwr_k.add_css_class("nd-caption");
        let pwr_v = gtk4::Label::new(Some(&usb.power_control));
        pwr_v.add_css_class("nd-badge");
        pwr_v.add_css_class("nd-user-content");
        bot.append(&pwr_k);
        bot.append(&pwr_v);

        row.append(&bot);
        lb.append(&row);
    }
}
