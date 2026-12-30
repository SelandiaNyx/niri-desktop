//! Existing net-wifi card. Wi-Fi radio and interface discovery remain
//! separate from the DNS editor. The editor never assumes that an interface
//! with a gateway is the user's intended connection.

mod dns_section;
mod weak_widgets;

#[cfg(test)]
mod tests;
#[cfg(test)]
mod widget_tests;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;

use self::dns_section::build_interfaces_and_dns_section;
pub(super) use self::weak_widgets::{WeakWifiWidgets, sanitize_nm_error_text};
use super::super::NetSyncHooks;
use super::wifi_actions::WirelessCard;
use crate::domains::{
    DomainCoordinator, build_list, build_list_row, build_section_card, configure_ellipsize,
    safe_icon, set_pointer,
};
use crate::runtime::{StudioInitialData, StudioRuntime};

/// Build Card `"net-wifi"` (Wi-Fi radio, SSIDs, active interfaces, and 5-tier DNS presets).
pub(in crate::domains::network_remote) fn build_wifi_and_interfaces_card(
    runtime: &StudioRuntime,
    initial: &StudioInitialData,
    coord: &DomainCoordinator,
    hero_badge: &gtk4::Label,
    sync_hooks: &NetSyncHooks,
    loc: UiLocale,
) -> gtk4::Box {
    let (net_card, net_actions, net_body) = build_section_card(
        tr(loc, "无线网络与有线连接", "Wi-Fi & Wired Connections"),
        Some(tr(
            loc,
            "打开时仅查看网络缓存，扫描需手动发起。首次连接只在本次会话中使用。",
            "View cached networks and scan on request. New connections last for one session.",
        )),
    );

    // Single borderless `.nd-list` unifying connection telemetry, Wi-Fi radio/scan controls, and
    // discovered hotspots (eliminates three-layer card -> subcard -> bordered-row nesting).
    let conn_list = build_list();
    let refresh = gtk4::Button::with_label(tr(loc, "刷新", "Refresh"));
    refresh.add_css_class("nd-pill-btn");
    refresh.set_tooltip_text(Some(tr(
        loc,
        "重新读取网络缓存，不发起扫描",
        "Read the cache without starting a scan",
    )));
    let undo = gtk4::Button::with_label(tr(loc, "撤销", "Undo"));
    undo.add_css_class("nd-pill-btn");
    undo.set_sensitive(false);
    set_pointer(&refresh);
    set_pointer(&undo);
    net_actions.append(&undo);
    net_actions.append(&refresh);

    // Row 0: Primary connection status & VPN badge
    let telemetry_strip = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
    telemetry_strip.add_css_class("nd-row");

    let net_icon = safe_icon(
        Some("network-wired-activated-symbolic"),
        "network-wireless-symbolic",
    );
    net_icon.set_pixel_size(16);
    net_icon.add_css_class("nd-nav-icon");
    let net_meta_col = gtk4::Box::new(gtk4::Orientation::Vertical, 1);
    net_meta_col.set_hexpand(true);

    let net_primary_lbl = gtk4::Label::new(None);
    net_primary_lbl.add_css_class("nd-row-title");
    net_primary_lbl.set_halign(gtk4::Align::Start);
    configure_ellipsize(&net_primary_lbl, 32);

    let net_sub_lbl = gtk4::Label::new(None);
    net_sub_lbl.add_css_class("nd-caption");
    net_sub_lbl.add_css_class("nd-tabular");
    net_sub_lbl.set_halign(gtk4::Align::Start);

    net_meta_col.append(&net_primary_lbl);
    net_meta_col.append(&net_sub_lbl);

    let vpn_badge = gtk4::Label::new(Some(tr(loc, "尚未核实", "Not verified")));
    vpn_badge.add_css_class("nd-badge");
    vpn_badge.set_valign(gtk4::Align::Center);

    telemetry_strip.append(&net_icon);
    telemetry_strip.append(&net_meta_col);
    telemetry_strip.append(&vpn_badge);
    conn_list.append(&telemetry_strip);

    // A labelled active scan must look different from the passive
    // refresh in the header, even without hovering for a tooltip.
    let wifi_init_on = initial
        .network_status
        .as_ref()
        .is_some_and(|s| s.wifi_enabled);
    let wifi_ctrl_row = build_list_row(
        Some("network-wireless-symbolic"),
        tr(loc, "Wi-Fi 无线开关", "Wi-Fi Radio"),
        Some(tr(
            loc,
            "通过指定网卡连接。开关会影响全部无线网卡。",
            "Connect using the selected adapter. The switch affects all Wi-Fi adapters.",
        )),
        false,
    );
    let wifi_switch = gtk4::Switch::builder()
        .active(wifi_init_on)
        .sensitive(initial.network_status.is_some() && !runtime.read_only_mode)
        .valign(gtk4::Align::Center)
        .build();
    wifi_switch.update_relation(&[gtk4::accessible::Relation::LabelledBy(&[wifi_ctrl_row
        .title
        .upcast_ref()])]);
    if runtime.read_only_mode {
        wifi_switch.set_tooltip_text(Some(tr(loc, "只读预览模式", "Read-only preview")));
    } else {
        wifi_switch.set_tooltip_text(Some(tr(
            loc,
            "启用或关闭 Wi-Fi 无线开关",
            "Toggle Wi-Fi radio power",
        )));
    }
    set_pointer(&wifi_switch);

    let scan_wifi_tip = tr(
        loc,
        "用可用无线网卡扫描周边热点",
        "Scan for networks on available Wi-Fi adapters",
    );
    let scan_wifi_btn = gtk4::Button::with_label(tr(loc, "扫描", "Scan"));
    scan_wifi_btn.add_css_class("nd-pill-btn");
    scan_wifi_btn.set_valign(gtk4::Align::Center);
    scan_wifi_btn.set_tooltip_text(Some(scan_wifi_tip));
    scan_wifi_btn.update_property(&[gtk4::accessible::Property::Label(scan_wifi_tip)]);
    set_pointer(&scan_wifi_btn);

    let disconnect_wifi_btn = gtk4::Button::with_label(tr(loc, "断开无线", "Disconnect"));
    disconnect_wifi_btn.add_css_class("nd-action-danger");
    disconnect_wifi_btn.set_sensitive(
        !runtime.read_only_mode
            && initial
                .network_status
                .as_ref()
                .is_some_and(|s| s.connected && s.wifi_enabled),
    );
    if runtime.read_only_mode {
        disconnect_wifi_btn.set_tooltip_text(Some(tr(loc, "只读预览模式", "Read-only preview")));
    } else {
        disconnect_wifi_btn.set_tooltip_text(Some(tr(
            loc,
            "断开当前连接的 Wi-Fi 无线网络",
            "Disconnect the active Wi-Fi connection",
        )));
    }
    set_pointer(&disconnect_wifi_btn);

    wifi_ctrl_row.trailing.append(&scan_wifi_btn);
    wifi_ctrl_row.trailing.append(&disconnect_wifi_btn);
    wifi_ctrl_row.trailing.append(&wifi_switch);
    conn_list.append(&wifi_ctrl_row.root);

    net_body.append(&conn_list);

    let net_feedback_lbl = gtk4::Label::new(Some(tr(
        loc,
        "选择接入点后，先核对是否已有配置。",
        "Choose an access point to check for an existing profile.",
    )));
    net_feedback_lbl.add_css_class("nd-caption");
    net_feedback_lbl.set_halign(gtk4::Align::Start);
    net_feedback_lbl.set_wrap(true);
    net_feedback_lbl.set_wrap_mode(gtk4::pango::WrapMode::WordChar);
    net_feedback_lbl.set_xalign(0.0);
    net_feedback_lbl.set_max_width_chars(72);
    configure_ellipsize(&net_primary_lbl, 38);
    configure_ellipsize(&net_sub_lbl, 44);
    net_body.append(&net_feedback_lbl);

    let iface_holder = build_interfaces_and_dns_section(&net_body, runtime, coord, sync_hooks, loc);

    let weak_wifi = WeakWifiWidgets {
        hero_badge: hero_badge.downgrade(),
        net_primary_lbl: net_primary_lbl.downgrade(),
        net_sub_lbl: net_sub_lbl.downgrade(),
        vpn_badge: vpn_badge.downgrade(),
        wifi_switch: wifi_switch.downgrade(),
        disconnect_btn: disconnect_wifi_btn.downgrade(),
        conn_list: conn_list.downgrade(),
        feedback_lbl: net_feedback_lbl.downgrade(),
        scan: scan_wifi_btn.downgrade(),
        undo: undo.downgrade(),
        refresh: refresh.downgrade(),
    };
    WirelessCard::wire(
        runtime,
        coord,
        sync_hooks,
        weak_wifi,
        &refresh,
        initial.network_status.as_ref(),
        loc,
    );
    net_card.connect_destroy(move |_| {
        *iface_holder.borrow_mut() = None;
    });
    net_card
}
