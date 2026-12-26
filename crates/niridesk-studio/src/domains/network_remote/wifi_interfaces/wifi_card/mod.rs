//! Card `"net-wifi"` builder (Wi-Fi radio, SSIDs, active interfaces, and 5-tier DNS presets) for
//! `network_remote::wifi_interfaces`.
//!
//! - **Submodules**:
//!   - `mod.rs`: Card shell, telemetry strip, Wi-Fi radio row, `connect_destroy` cleanup & wiring.
//!   - `weak_widgets.rs`: `WeakWifiWidgets`, `WeakInterfaceWidgets`, pure display/DNS helpers, and
//!     weak-ref UI renderers (zero strong GTK reference cycles).
//!   - `dns_section.rs`: Active interfaces list, 5-tier DNS segmented control (`WeakSegmentedControl`),
//!     monotonic `iface_refresh_gen` guard, and confirmation dialogs.
//!   - `tests.rs`: Focused unit tests for DNS inference, Bidi sanitization, and single-language copy.
//! - **UI Design Freeze**: Preserves 100% identical widget tree, CSS classes, tooltips, accessible
//!   relations/properties, and copy.

mod dns_section;
mod weak_widgets;

#[cfg(test)]
mod tests;

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;

use self::dns_section::build_interfaces_and_dns_section;
use self::weak_widgets::{WeakWifiWidgets, render_net_state};
pub(super) use self::weak_widgets::sanitize_nm_error_text;
use super::super::NetSyncHooks;
use super::helpers::{NetUiRenderer, NetUiRendererSlot, NetUiRendererWeakSlot};
use super::wifi_actions::{WifiControlsUi, wire_wifi_controls};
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
    let suppress_nm_switch = Rc::new(Cell::new(false));

    let (net_card, _net_actions, net_body) = build_section_card(
        tr(loc, "无线网络与有线连接", "Wi-Fi & Wired Connections"),
        Some(tr(
            loc,
            "控制 Wi-Fi 开关、扫描周围热点并查看有线链路及 VPN 隧道连接状态。",
            "Control Wi-Fi radio, scan nearby wireless networks, and inspect wired and VPN status.",
        )),
    );

    // Single borderless `.nd-list` unifying connection telemetry, Wi-Fi radio/scan controls, and
    // discovered hotspots (eliminates three-layer card -> subcard -> bordered-row nesting).
    let conn_list = build_list();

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

    let net_sub_lbl = gtk4::Label::new(None);
    net_sub_lbl.add_css_class("nd-caption");
    net_sub_lbl.add_css_class("nd-tabular");
    net_sub_lbl.set_halign(gtk4::Align::Start);

    net_meta_col.append(&net_primary_lbl);
    net_meta_col.append(&net_sub_lbl);

    let vpn_badge = gtk4::Label::new(Some(tr(loc, "VPN：待命", "VPN: Standby")));
    vpn_badge.add_css_class("nd-badge");
    vpn_badge.set_valign(gtk4::Align::Center);

    telemetry_strip.append(&net_icon);
    telemetry_strip.append(&net_meta_col);
    telemetry_strip.append(&vpn_badge);
    conn_list.append(&telemetry_strip);

    // Row 1: Wi-Fi Radio Switch + Scan icon button + Disconnect button
    let wifi_init_on = initial
        .network_status
        .as_ref()
        .is_some_and(|s| s.wifi_enabled);
    let wifi_ctrl_row = build_list_row(
        Some("network-wireless-symbolic"),
        tr(loc, "Wi-Fi 无线开关", "Wi-Fi Radio"),
        Some(tr(
            loc,
            "扫描周边热点，点击热点可连接已保存网络或输入密码认证",
            "Scan nearby hotspots; select any network to connect or enter a passphrase",
        )),
        false,
    );
    let wifi_switch = gtk4::Switch::builder()
        .active(wifi_init_on)
        .sensitive(initial.network_status.is_some() && !runtime.read_only_mode)
        .valign(gtk4::Align::Center)
        .build();
    wifi_switch.update_relation(&[gtk4::accessible::Relation::LabelledBy(&[
        wifi_ctrl_row.title.upcast_ref(),
    ])]);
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

    let scan_wifi_tip = tr(loc, "扫描周边 Wi-Fi 热点", "Scan nearby Wi-Fi networks");
    let scan_wifi_btn = gtk4::Button::from_icon_name("view-refresh-symbolic");
    scan_wifi_btn.add_css_class("nd-icon-btn");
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
        "点击任意无线热点可直接连接已保存网络或输入密码认证。",
        "Select any wireless network to activate a saved profile or enter a passphrase.",
    )));
    net_feedback_lbl.add_css_class("nd-caption");
    net_feedback_lbl.set_halign(gtk4::Align::Start);
    configure_ellipsize(&net_feedback_lbl, 92);
    net_body.append(&net_feedback_lbl);

    let (iface_holder, render_iface_slot) =
        build_interfaces_and_dns_section(&net_card, &net_body, runtime, coord, sync_hooks, loc);

    let render_net_slot: NetUiRendererSlot = Rc::new(RefCell::new(None));
    let render_net_weak: NetUiRendererWeakSlot = Rc::downgrade(&render_net_slot);
    let weak_wifi = WeakWifiWidgets {
        hero_badge: hero_badge.downgrade(),
        net_primary_lbl: net_primary_lbl.downgrade(),
        net_sub_lbl: net_sub_lbl.downgrade(),
        vpn_badge: vpn_badge.downgrade(),
        wifi_switch: wifi_switch.downgrade(),
        disconnect_btn: disconnect_wifi_btn.downgrade(),
        conn_list: conn_list.downgrade(),
        feedback_lbl: net_feedback_lbl.downgrade(),
    };
    let render_net_ui: NetUiRenderer = {
        let rt = runtime.clone();
        let coord_c = coord.clone();
        let suppress_nm = Rc::clone(&suppress_nm_switch);
        let net_slot_w = render_net_weak.clone();
        let hooks_c = sync_hooks.clone();
        Rc::new(move |status_opt, aps| {
            render_net_state(
                &weak_wifi,
                status_opt,
                aps,
                &rt,
                &coord_c,
                &suppress_nm,
                &net_slot_w,
                &hooks_c,
                loc,
            );
        })
    };
    *render_net_slot.borrow_mut() = Some(Rc::clone(&render_net_ui));

    {
        let slot_clear = Rc::clone(&render_net_slot);
        let hook_slot = Rc::clone(&sync_hooks.refresh_interfaces);
        net_card.connect_destroy(move |_| {
            *slot_clear.borrow_mut() = None;
            *iface_holder.borrow_mut() = None;
            *hook_slot.borrow_mut() = None;
            *render_iface_slot.borrow_mut() = None;
        });
    }

    render_net_ui(initial.network_status.as_ref(), &initial.wifi_aps);

    wire_wifi_controls(
        WifiControlsUi {
            suppress_nm_switch: &suppress_nm_switch,
            wifi_switch: &wifi_switch,
            scan_wifi_btn: &scan_wifi_btn,
            disconnect_wifi_btn: &disconnect_wifi_btn,
            net_feedback_lbl: &net_feedback_lbl,
            render_net_weak: &render_net_weak,
        },
        runtime,
        coord,
        sync_hooks,
        loc,
    );

    net_card
}
