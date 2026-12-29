//! Active network interface row list builder for `network_remote::wifi_interfaces::list_builders`.
//!
//! - **Owns**: Rebuilding the active interface rows (device, kind/connection badges, IPv4, gateway,
//!   DNS, IPv6, and copy-IPv4 button).
//! - **Does NOT own**: Wi-Fi AP scanning/connection rows (`wifi_list.rs`) or DNS preset mutations
//!   (`wifi_card/dns_section.rs`).
//! - **Safety**: Tags untrusted interface/connection/address labels with `.nd-user-content` and
//!   sanitizes displayed text/tooltips/toasts against Unicode Bidi and control characters. Clipboard
//!   copy writes the CIDR-stripped raw IPv4 value.

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{NetworkInterfaceSummary, select_display_interfaces};

use super::helpers::{
    IFACE_ADDR_MAX_CHARS, IFACE_CONN_MAX_CHARS, IFACE_DEVICE_MAX_CHARS, IFACE_META_MAX_CHARS,
    extract_primary_ipv4, interface_icon_name, sanitize_wifi_display_text,
};
use crate::domains::network_remote::wifi_interfaces::helpers::{
    dns_preset_button_label, iface_label_prefixes, infer_effective_dns_preset, interface_kind_label,
};
use crate::domains::{
    DomainCoordinator, clear_box_children, configure_ellipsize, safe_icon, set_pointer,
};

pub(in crate::domains::network_remote::wifi_interfaces) fn rebuild_interface_list(
    container: &gtk4::Box,
    interfaces: &[NetworkInterfaceSummary],
    coord: &DomainCoordinator,
    locale: UiLocale,
) {
    clear_box_children(container);
    let visible = select_display_interfaces(interfaces);
    if visible.is_empty() {
        let empty = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
        empty.add_css_class("nd-row");
        let lbl = gtk4::Label::new(Some(tr(
            locale,
            "当前未检测到活跃的网络接口或地址分配。",
            "No active network interfaces or IP assignments detected.",
        )));
        lbl.add_css_class("nd-caption");
        lbl.set_xalign(0.0);
        lbl.set_wrap(true);
        empty.append(&lbl);
        container.append(&empty);
        return;
    }

    for iface in visible {
        let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
        row.add_css_class("nd-row");

        let icon = safe_icon(
            Some(interface_icon_name(iface.kind.as_str())),
            "network-wired-activated-symbolic",
        );
        icon.set_pixel_size(16);
        icon.add_css_class("nd-nav-icon");

        let info_col = gtk4::Box::new(gtk4::Orientation::Vertical, 3);
        info_col.set_hexpand(true);

        let top_line = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        let safe_device = sanitize_wifi_display_text(&iface.device, IFACE_DEVICE_MAX_CHARS);
        let dev_lbl = gtk4::Label::new(Some(&safe_device));
        dev_lbl.add_css_class("nd-row-title");
        dev_lbl.add_css_class("nd-tabular");
        dev_lbl.add_css_class("nd-user-content");
        dev_lbl.set_halign(gtk4::Align::Start);
        if let Some(ref mac) = iface.mac {
            let safe_mac = sanitize_wifi_display_text(mac, IFACE_META_MAX_CHARS);
            if !safe_mac.is_empty() {
                dev_lbl.set_tooltip_text(Some(&safe_mac));
            }
        }

        let kind_badge = gtk4::Label::new(Some(interface_kind_label(&iface.kind, locale)));
        kind_badge.add_css_class("nd-badge");

        top_line.append(&dev_lbl);
        top_line.append(&kind_badge);

        if !iface.connection.is_empty() && iface.connection != iface.device {
            let safe_conn = sanitize_wifi_display_text(&iface.connection, IFACE_CONN_MAX_CHARS);
            if !safe_conn.is_empty() {
                let conn_badge = gtk4::Label::new(Some(&safe_conn));
                conn_badge.add_css_class("nd-badge");
                conn_badge.add_css_class("nd-badge-accent");
                conn_badge.add_css_class("nd-user-content");
                configure_ellipsize(&conn_badge, 26);
                top_line.append(&conn_badge);
            }
        }
        info_col.append(&top_line);

        let (v4_prefix, dns_prefix, v6_prefix) = iface_label_prefixes(locale);
        let net_line = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
        let v4_key = gtk4::Label::new(Some(v4_prefix));
        v4_key.add_css_class("nd-caption");
        net_line.append(&v4_key);

        if iface.ipv4_addrs.is_empty() {
            let none_lbl = gtk4::Label::new(Some(tr(locale, "未分配", "Unassigned")));
            none_lbl.add_css_class("nd-caption");
            net_line.append(&none_lbl);
        } else {
            let safe_v4 =
                sanitize_wifi_display_text(&iface.ipv4_addrs.join(", "), IFACE_ADDR_MAX_CHARS);
            let v4_val = gtk4::Label::new(Some(&safe_v4));
            v4_val.add_css_class("nd-caption");
            v4_val.add_css_class("nd-tabular");
            v4_val.add_css_class("nd-user-content");
            configure_ellipsize(&v4_val, 36);
            net_line.append(&v4_val);
        }

        if let Some(ref gw) = iface.gateway {
            let gw_key = gtk4::Label::new(Some(tr(locale, "网关：", "Gateway:")));
            gw_key.add_css_class("nd-caption");
            let safe_gw = sanitize_wifi_display_text(gw, IFACE_META_MAX_CHARS);
            let gw_val = gtk4::Label::new(Some(&safe_gw));
            gw_val.add_css_class("nd-caption");
            gw_val.add_css_class("nd-tabular");
            gw_val.add_css_class("nd-user-content");
            net_line.append(&gw_key);
            net_line.append(&gw_val);
        }
        info_col.append(&net_line);

        let dns_line = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
        let dns_key = gtk4::Label::new(Some(dns_prefix));
        dns_key.add_css_class("nd-caption");
        dns_line.append(&dns_key);

        if iface.dns_servers.is_empty() {
            let dns_none =
                gtk4::Label::new(Some(tr(locale, "未公布", "Unreported")));
            dns_none.add_css_class("nd-caption");
            dns_line.append(&dns_none);
        } else {
            let safe_dns =
                sanitize_wifi_display_text(&iface.dns_servers.join(", "), IFACE_ADDR_MAX_CHARS);
            let dns_val = gtk4::Label::new(Some(&safe_dns));
            dns_val.add_css_class("nd-caption");
            dns_val.add_css_class("nd-tabular");
            dns_val.add_css_class("nd-user-content");
            configure_ellipsize(&dns_val, 44);
            if let Some(preset) = infer_effective_dns_preset(iface) {
                dns_val.set_tooltip_text(Some(&format!("{}\n{} {}",safe_dns,
                    tr(locale,"地址与以下预设相符","Addresses match the preset"),
                    dns_preset_button_label(preset,locale))));
            }
            dns_line.append(&dns_val);
        }

        if let Some(first_v6) = iface.ipv6_addrs.first() {
            let v6_key = gtk4::Label::new(Some(v6_prefix));
            v6_key.add_css_class("nd-caption");
            let safe_v6 = sanitize_wifi_display_text(first_v6, IFACE_ADDR_MAX_CHARS);
            let v6_val = gtk4::Label::new(Some(&safe_v6));
            v6_val.add_css_class("nd-caption");
            v6_val.add_css_class("nd-tabular");
            v6_val.add_css_class("nd-user-content");
            configure_ellipsize(&v6_val, 30);
            dns_line.append(&v6_key);
            dns_line.append(&v6_val);
        }
        info_col.append(&dns_line);

        row.append(&icon);
        row.append(&info_col);

        if let Some(primary_ip) = iface.ipv4_addrs.first() {
            let clean_ip = extract_primary_ipv4(primary_ip);
            let display_ip = sanitize_wifi_display_text(&clean_ip, IFACE_META_MAX_CHARS);
            let copy_tip = tr(locale, "复制 IPv4 地址", "Copy IPv4 Address");
            let copy_btn = gtk4::Button::from_icon_name("edit-copy-symbolic");
            copy_btn.add_css_class("nd-icon-btn");
            copy_btn.set_valign(gtk4::Align::Center);
            copy_btn.set_tooltip_text(Some(copy_tip));
            copy_btn.update_property(&[gtk4::accessible::Property::Label(copy_tip)]);
            set_pointer(&copy_btn);
            let coord_cp = coord.clone();
            copy_btn.connect_clicked(move |btn| {
                btn.display().clipboard().set_text(&clean_ip);
                coord_cp.toast(&match locale {
                    UiLocale::ZhCn => format!("已复制 IPv4 地址：{display_ip}"),
                    UiLocale::EnUs => format!("Copied IPv4 address: {display_ip}"),
                });
            });
            row.append(&copy_btn);
        }

        container.append(&row);
    }
}
