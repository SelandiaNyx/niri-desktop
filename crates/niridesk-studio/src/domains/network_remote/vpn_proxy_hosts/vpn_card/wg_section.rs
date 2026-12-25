//! WireGuard kernel interface & peer list renderer for `network_remote::vpn_proxy_hosts::vpn_card`.
//!
//! - **Owns**: Rendering live `WireGuardInterfaceInfo` rows (status/port badges, public key,
//!   privilege-limitation hint, and peer endpoint/allowed-IPs/traffic rows) into `wg_box`.
//! - **Does NOT own**: NetworkManager VPN profile controls (`nm_profiles_section.rs`), async
//!   probing (`mod.rs`), or `wg` CLI execution (`niridesk-sys`).
//! - **Safety**: Sanitizes all untrusted interface names, public keys, endpoints, and allowed IPs
//!   via `sanitize_vpn_or_dash` before display; preserves `.nd-user-content` and exact widget tree.

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::WireGuardInterfaceInfo;

use super::helpers::{
    VPN_ALLOWED_IPS_MAX_CHARS, VPN_IFACE_MAX_CHARS, VPN_META_MAX_CHARS, format_listen_port_badge,
    sanitize_vpn_or_dash,
};
use crate::domains::{BadgeKind, clear_box_children, configure_ellipsize, safe_icon, set_badge_state};
use crate::i18n_helpers::format_bytes_compact;

/// Rebuild the live kernel WireGuard interfaces & peers list inside `wg_box`.
pub(super) fn render_wireguard_interfaces(
    wg_box: &gtk4::Box,
    wg_ifaces: &[WireGuardInterfaceInfo],
    loc: UiLocale,
) {
    clear_box_children(wg_box);
    if wg_ifaces.is_empty() {
        let empty = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
        empty.add_css_class("nd-row");
        let lbl = gtk4::Label::new(Some(tr(
            loc,
            "当前未检测到活跃的 WireGuard 内核接口。",
            "No active WireGuard kernel interfaces detected.",
        )));
        lbl.add_css_class("nd-caption");
        lbl.set_wrap(true);
        lbl.set_xalign(0.0);
        empty.append(&lbl);
        wg_box.append(&empty);
        return;
    }

    for iface in wg_ifaces {
        let iface_card = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
        iface_card.add_css_class("nd-row");
        let is_up = iface.operstate.eq_ignore_ascii_case("up");
        if is_up {
            iface_card.add_css_class("selected");
        }

        let top = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
        let icon = safe_icon(Some("network-vpn-symbolic"), "network-wired-symbolic");
        icon.set_pixel_size(16);
        icon.add_css_class("nd-nav-icon");

        let safe_dev = sanitize_vpn_or_dash(&iface.interface, VPN_IFACE_MAX_CHARS);
        let dev_lbl = gtk4::Label::new(Some(&safe_dev));
        dev_lbl.add_css_class("nd-row-title");
        dev_lbl.add_css_class("nd-tabular");
        dev_lbl.add_css_class("nd-user-content");
        dev_lbl.set_halign(gtk4::Align::Start);

        let st_badge = gtk4::Label::new(None);
        set_badge_state(
            &st_badge,
            if is_up {
                BadgeKind::Ok
            } else {
                BadgeKind::Neutral
            },
            if is_up {
                tr(loc, "已启用", "Up")
            } else {
                tr(loc, "未启用", "Down")
            },
        );

        top.append(&icon);
        top.append(&dev_lbl);
        top.append(&st_badge);

        if let Some(port) = iface.listen_port {
            let port_txt = format_listen_port_badge(port, loc);
            let port_badge = gtk4::Label::new(Some(&port_txt));
            port_badge.add_css_class("nd-badge");
            port_badge.add_css_class("nd-tabular");
            top.append(&port_badge);
        }

        if let Some(ref pk) = iface.public_key {
            let safe_pk = sanitize_vpn_or_dash(pk, VPN_META_MAX_CHARS);
            let pk_lbl = gtk4::Label::new(Some(&safe_pk));
            pk_lbl.add_css_class("nd-caption");
            pk_lbl.add_css_class("nd-tabular");
            pk_lbl.add_css_class("nd-user-content");
            pk_lbl.set_hexpand(true);
            pk_lbl.set_halign(gtk4::Align::End);
            configure_ellipsize(&pk_lbl, 22);
            top.append(&pk_lbl);
        }
        iface_card.append(&top);

        if iface.telemetry_limited {
            let lim_lbl = gtk4::Label::new(Some(tr(
                loc,
                "当前以普通用户权限探测，仅展示内核接口状态。",
                "Peer handshake and traffic telemetry require elevated WireGuard privileges; showing interface status.",
            )));
            lim_lbl.add_css_class("nd-caption");
            lim_lbl.set_halign(gtk4::Align::Start);
            lim_lbl.set_wrap(true);
            lim_lbl.set_xalign(0.0);
            iface_card.append(&lim_lbl);
        } else if iface.peers.is_empty() {
            let no_peer = gtk4::Label::new(Some(tr(
                loc,
                "该接口暂未配置对端节点。",
                "No peers configured on this interface.",
            )));
            no_peer.add_css_class("nd-caption");
            no_peer.set_halign(gtk4::Align::Start);
            iface_card.append(&no_peer);
        } else {
            for peer in &iface.peers {
                let peer_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
                let ep = peer
                    .endpoint
                    .as_deref()
                    .map(|raw| sanitize_vpn_or_dash(raw, VPN_META_MAX_CHARS))
                    .unwrap_or_else(|| "—".to_string());
                let ips = if peer.allowed_ips.is_empty() {
                    "—".to_string()
                } else {
                    let joined = peer.allowed_ips.join(", ");
                    sanitize_vpn_or_dash(&joined, VPN_ALLOWED_IPS_MAX_CHARS)
                };
                let summary = format!(
                    "{} · {} · ↓{} / ↑{}",
                    ep,
                    ips,
                    format_bytes_compact(peer.rx_bytes),
                    format_bytes_compact(peer.tx_bytes),
                );
                let peer_lbl = gtk4::Label::new(Some(&summary));
                peer_lbl.add_css_class("nd-caption");
                peer_lbl.add_css_class("nd-tabular");
                peer_lbl.add_css_class("nd-user-content");
                peer_lbl.set_halign(gtk4::Align::Start);
                let safe_peer_pk = sanitize_vpn_or_dash(&peer.public_key, VPN_META_MAX_CHARS);
                peer_lbl.set_tooltip_text(Some(&safe_peer_pk));
                configure_ellipsize(&peer_lbl, 86);
                peer_row.append(&peer_lbl);
                iface_card.append(&peer_row);
            }
        }

        wg_box.append(&iface_card);
    }
}
