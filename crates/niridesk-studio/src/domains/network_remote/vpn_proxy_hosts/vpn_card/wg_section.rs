//! Kernel interface status, not crypto or handshake telemetry. Totals
//! belong to the whole netdev. Peer identities and endpoints are never
//! fetched, rendered in tooltips, logged or saved.

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::WireGuardInterfaceInfo;

use super::helpers::{VPN_IFACE_MAX_CHARS, sanitize_vpn_or_dash};
use crate::domains::{BadgeKind, configure_ellipsize, safe_icon, set_badge_state};
use crate::i18n_helpers::format_bytes_compact;

pub(in crate::domains::network_remote) fn render_wireguard_interfaces(
    list: &gtk4::Box,
    items: &[WireGuardInterfaceInfo],
    loc: UiLocale,
) {
    if items.is_empty() {
        let label = gtk4::Label::new(Some(tr(
            loc,
            "未找到内核 WireGuard 接口。",
            "No kernel WireGuard interfaces.",
        )));
        label.set_xalign(0.0);
        label.add_css_class("nd-caption");
        label.add_css_class("nd-row");
        list.append(&label);
        return;
    }
    for item in items {
        let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
        row.add_css_class("nd-row");
        let icon = safe_icon(
            Some("network-vpn-symbolic"),
            "network-wired-activated-symbolic",
        );
        icon.add_css_class("nd-nav-icon");
        icon.set_pixel_size(16);
        row.append(&icon);
        let name = gtk4::Label::new(Some(&sanitize_vpn_or_dash(
            &item.interface,
            VPN_IFACE_MAX_CHARS,
        )));
        name.set_xalign(0.0);
        name.set_hexpand(true);
        name.add_css_class("nd-row-title");
        name.add_css_class("nd-user-content");
        configure_ellipsize(&name, 24);
        row.append(&name);
        if let Some((received, sent)) = item.traffic {
            let text = format!(
                "↓ {}  ↑ {}",
                format_bytes_compact(received),
                format_bytes_compact(sent)
            );
            let totals = gtk4::Label::new(Some(&text));
            totals.set_tooltip_text(Some(tr(
                loc,
                "接口累计接收与发送流量",
                "Total received and sent on this interface",
            )));
            totals.add_css_class("nd-caption");
            totals.add_css_class("nd-tabular");
            row.append(&totals);
        }
        let badge = gtk4::Label::new(None);
        let (state, copy) = match item.operstate.as_str() {
            "up" => (BadgeKind::Ok, tr(loc, "接口已开启", "Interface up")),
            "down" => (BadgeKind::Neutral, tr(loc, "接口已关闭", "Interface down")),
            _ => (BadgeKind::Warn, tr(loc, "状态未知", "Unknown")),
        };
        set_badge_state(&badge, state, copy);
        row.append(&badge);
        list.append(&row);
    }
}
