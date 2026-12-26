//! Active network interfaces list and 5-tier DNS preset selector for
//! `network_remote::wifi_interfaces::wifi_card`.
//!
//! Uses `WeakSegmentedControl<DnsPreset>`, `WeakInterfaceWidgets`, and a monotonic
//! `iface_refresh_gen` counter so stale read probes cannot overwrite fresher DNS updates.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    DnsPreset, NetworkInterfaceSummary, SystemOpsError, apply_nm_connection_dns,
    probe_network_interfaces,
};

use super::super::super::{NetSyncHooks, confirm_destructive_with_cancel};
use super::super::helpers::{dns_preset_button_label, dns_preset_tooltip};
use super::weak_widgets::{
    WeakInterfaceWidgets, render_interfaces_state, sanitize_nm_display_name, sanitize_nm_error_text,
};
use crate::domains::{
    DomainCoordinator, WeakSegmentedControl, build_group_label, build_list, build_list_row,
    build_segmented, configure_ellipsize, set_pointer,
};
use crate::runtime::StudioRuntime;

pub(super) type InterfaceUiRenderer = Rc<dyn Fn(&[NetworkInterfaceSummary])>;
pub(super) type InterfaceUiRendererSlot = Rc<RefCell<Option<InterfaceUiRenderer>>>;
pub(super) type LocalVoidSlot = Rc<RefCell<Option<Rc<dyn Fn()>>>>;

pub(super) fn build_interfaces_and_dns_section(
    net_card: &gtk4::Box,
    net_body: &gtk4::Box,
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    sync_hooks: &NetSyncHooks,
    loc: UiLocale,
) -> (LocalVoidSlot, InterfaceUiRendererSlot) {
    let iface_hdr_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let iface_hdr_col = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
    iface_hdr_col.set_hexpand(true);

    let iface_hdr_title = build_group_label(tr(
        loc,
        "活跃网络接口与 DNS 控制",
        "Active Interfaces & Quick DNS",
    ));

    let target_conn_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    let target_conn_prefix = gtk4::Label::new(Some(tr(loc, "当前配置：", "Active Profile:")));
    target_conn_prefix.add_css_class("nd-caption");
    let target_conn_lbl = gtk4::Label::new(Some(tr(loc, "正在探测…", "Probing…")));
    target_conn_lbl.add_css_class("nd-caption");
    target_conn_lbl.add_css_class("nd-tabular");
    target_conn_lbl.set_halign(gtk4::Align::Start);
    configure_ellipsize(&target_conn_lbl, 42);
    target_conn_row.append(&target_conn_prefix);
    target_conn_row.append(&target_conn_lbl);

    iface_hdr_col.append(&iface_hdr_title);
    iface_hdr_col.append(&target_conn_row);

    let refresh_ifaces_tip = tr(
        loc,
        "刷新活跃网络接口与 DNS 状态",
        "Refresh interfaces and DNS state",
    );
    let refresh_ifaces_btn = gtk4::Button::from_icon_name("view-refresh-symbolic");
    refresh_ifaces_btn.add_css_class("nd-icon-btn");
    refresh_ifaces_btn.set_valign(gtk4::Align::Center);
    refresh_ifaces_btn.set_tooltip_text(Some(refresh_ifaces_tip));
    refresh_ifaces_btn.update_property(&[gtk4::accessible::Property::Label(refresh_ifaces_tip)]);
    set_pointer(&refresh_ifaces_btn);

    iface_hdr_row.append(&iface_hdr_col);
    iface_hdr_row.append(&refresh_ifaces_btn);
    net_body.append(&iface_hdr_row);

    let iface_list_box = build_list();
    {
        let loading_card = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
        loading_card.add_css_class("nd-row");
        let loading_lbl = gtk4::Label::new(Some(tr(
            loc,
            "正在探测活跃网络接口、网关与 DNS 配置…",
            "Inspecting active network interfaces, gateways, and DNS servers...",
        )));
        loading_lbl.add_css_class("nd-caption");
        loading_lbl.set_xalign(0.0);
        loading_lbl.set_wrap(true);
        loading_card.append(&loading_lbl);
        iface_list_box.append(&loading_card);
    }
    net_body.append(&iface_list_box);

    let dns_list = build_list();
    let dns_row = build_list_row(
        Some("network-server-symbolic"),
        tr(loc, "DNS 解析预设", "Quick DNS Preset"),
        None,
        false,
    );

    let active_nm_conn: Rc<RefCell<Option<String>>> = Rc::new(RefCell::new(None));
    let dns_busy = Rc::new(Cell::new(false));
    let iface_refresh_gen = Rc::new(Cell::new(0_u64));
    let applied_dns: Rc<Cell<DnsPreset>> = Rc::new(Cell::new(DnsPreset::AutomaticDhcp));
    let dns_seg_slot: Rc<RefCell<Option<WeakSegmentedControl<DnsPreset>>>> =
        Rc::new(RefCell::new(None));
    let render_interfaces_slot: InterfaceUiRendererSlot = Rc::new(RefCell::new(None));

    let dns_feedback_lbl = gtk4::Label::new(Some(tr(
        loc,
        "选择上方预设即可更新当前活跃连接的 DNS 解析服务器。",
        "Select a preset above to update DNS servers on the active NetworkManager connection.",
    )));
    dns_feedback_lbl.add_css_class("nd-caption");
    dns_feedback_lbl.set_halign(gtk4::Align::Start);
    configure_ellipsize(&dns_feedback_lbl, 92);

    let dns_opts: Vec<(DnsPreset, &str, Option<&str>)> = DnsPreset::ALL
        .iter()
        .map(|&preset| {
            let tip = if runtime.read_only_mode {
                tr(loc, "只读预览模式", "Read-only preview")
            } else {
                dns_preset_tooltip(preset, loc)
            };
            (preset, dns_preset_button_label(preset, loc), Some(tip))
        })
        .collect();

    let dns_seg = {
        let rt_d = runtime.clone();
        let coord_d = coord.clone();
        let conn_d = Rc::clone(&active_nm_conn);
        let busy_d = Rc::clone(&dns_busy);
        let gen_d = Rc::clone(&iface_refresh_gen);
        let applied_d = Rc::clone(&applied_dns);
        let seg_d = Rc::clone(&dns_seg_slot);
        let render_d = Rc::clone(&render_interfaces_slot);
        let fb_w = dns_feedback_lbl.downgrade();
        let refresh_btn_w = refresh_ifaces_btn.downgrade();
        let card_weak = net_card.downgrade();

        build_segmented(&dns_opts, DnsPreset::AutomaticDhcp, move |preset| {
            if rt_d.read_only_mode || busy_d.get() {
                if let Some(seg) = seg_d.borrow().clone() {
                    seg.set_active(applied_d.get());
                }
                return;
            }
            let Some(conn_name) = conn_d.borrow().clone() else {
                if let Some(seg) = seg_d.borrow().clone() {
                    seg.set_active(applied_d.get());
                }
                return;
            };
            let display_conn = sanitize_nm_display_name(&conn_name);
            let heading = tr(loc, "切换网络 DNS 解析预设？", "Switch Network DNS Preset?");
            let servers = preset.ipv4_servers();
            let body = match loc {
                UiLocale::ZhCn => {
                    if servers.is_empty() {
                        format!(
                            "将连接“{display_conn}”恢复为 DHCP 自动分配 DNS 并立即重载网络连接，期间网络可能短时重连。是否继续？"
                        )
                    } else {
                        format!(
                            "将连接“{display_conn}”的 IPv4 DNS 切换为 {} 并立即重载网络连接，期间网络可能短时重连。是否继续？",
                            servers.join("、")
                        )
                    }
                }
                UiLocale::EnUs => {
                    if servers.is_empty() {
                        format!(
                            "Restore automatic DHCP DNS servers on \"{display_conn}\" and reactivate the connection? Connectivity may briefly reconnect."
                        )
                    } else {
                        format!(
                            "Switch IPv4 DNS on \"{display_conn}\" to {} and reactivate the connection? Connectivity may briefly reconnect.",
                            servers.join(", ")
                        )
                    }
                }
            };
            let accept = tr(loc, "应用切换", "Apply DNS");

            let rt_bg = rt_d.clone();
            let coord_bg = coord_d.clone();
            let busy_bg = Rc::clone(&busy_d);
            let gen_bg = Rc::clone(&gen_d);
            let seg_bg = Rc::clone(&seg_d);
            let applied_bg = Rc::clone(&applied_d);
            let render_bg = Rc::clone(&render_d);
            let conn_bg = Rc::clone(&conn_d);
            let fb_bg = fb_w.clone();
            let refresh_bg = refresh_btn_w.clone();

            let seg_cancel = Rc::clone(&seg_d);
            let applied_cancel = Rc::clone(&applied_d);
            let parent_w = card_weak.upgrade();

            confirm_destructive_with_cancel(
                parent_w.as_ref(),
                heading,
                &body,
                accept,
                loc,
                move || {
                    busy_bg.set(true);
                    if let Some(seg) = seg_bg.borrow().clone() {
                        seg.set_sensitive(false);
                    }
                    if let Some(btn) = refresh_bg.upgrade() {
                        btn.set_sensitive(false);
                    }
                    if let Some(fb) = fb_bg.upgrade() {
                        fb.set_text(tr(
                            loc,
                            "正在应用 DNS 预设并刷新网络连接…",
                            "Applying DNS preset and reactivating connection...",
                        ));
                    }

                    let conn_run = conn_name.clone();
                    let busy_done = Rc::clone(&busy_bg);
                    let gen_done = Rc::clone(&gen_bg);
                    let seg_done = Rc::clone(&seg_bg);
                    let applied_done = Rc::clone(&applied_bg);
                    let conn_done = conn_bg;
                    let ro_done = rt_bg.read_only_mode;
                    let render_done = Rc::clone(&render_bg);
                    let fb_done = fb_bg.clone();
                    let refresh_done = refresh_bg.clone();
                    let coord_done = coord_bg.clone();

                    coord_bg.spawn_scoped(
                        &rt_bg,
                        async move {
                            apply_nm_connection_dns(&conn_run, preset).await?;
                            let ifaces = probe_network_interfaces().await;
                            Ok::<Vec<NetworkInterfaceSummary>, SystemOpsError>(ifaces)
                        },
                        move |res| {
                            busy_done.set(false);
                            if let Some(btn) = refresh_done.upgrade() {
                                btn.set_sensitive(true);
                            }
                            match res {
                                Ok(ifaces) => {
                                    // Drop any in-flight older read probe so it cannot revert DNS state.
                                    gen_done.set(gen_done.get().wrapping_add(1));
                                    let render_fn = render_done.borrow().clone();
                                    if let Some(render_fn) = render_fn {
                                        render_fn(&ifaces);
                                    }
                                    let msg = tr(
                                        loc,
                                        "DNS 预设已应用并刷新网络连接。",
                                        "DNS preset applied and connection refreshed.",
                                    );
                                    if let Some(fb) = fb_done.upgrade() {
                                        fb.set_text(msg);
                                    }
                                    coord_done.toast(msg);
                                }
                                Err(SystemOpsError::PermissionDenied(_)) => {
                                    let can_mod = !ro_done && conn_done.borrow().is_some();
                                    if let Some(seg) = seg_done.borrow().clone() {
                                        seg.set_active(applied_done.get());
                                        seg.set_sensitive(can_mod);
                                    }
                                    let msg = tr(
                                        loc,
                                        "已取消授权，DNS 配置未变更。",
                                        "Authorization cancelled; DNS settings unchanged.",
                                    );
                                    if let Some(fb) = fb_done.upgrade() {
                                        fb.set_text(msg);
                                    }
                                    coord_done.toast(msg);
                                }
                                Err(err) => {
                                    let can_mod = !ro_done && conn_done.borrow().is_some();
                                    if let Some(seg) = seg_done.borrow().clone() {
                                        seg.set_active(applied_done.get());
                                        seg.set_sensitive(can_mod);
                                    }
                                    let safe_err = sanitize_nm_error_text(&err.to_string());
                                    let msg = match loc {
                                        UiLocale::ZhCn => format!("DNS 切换失败：{safe_err}"),
                                        UiLocale::EnUs => {
                                            format!("Failed switching DNS: {safe_err}")
                                        }
                                    };
                                    if let Some(fb) = fb_done.upgrade() {
                                        fb.set_text(&msg);
                                    }
                                    coord_done.toast(&msg);
                                }
                            }
                        },
                    );
                },
                move || {
                    if let Some(seg) = seg_cancel.borrow().clone() {
                        seg.set_active(applied_cancel.get());
                    }
                },
            );
        })
    };

    dns_seg.container.add_css_class("nd-tabular");
    dns_seg.set_sensitive(false);
    let dns_seg_weak = dns_seg.downgrade();
    *dns_seg_slot.borrow_mut() = Some(dns_seg_weak.clone());
    dns_row.trailing.append(&dns_seg.container);
    dns_list.append(&dns_row.root);
    net_body.append(&dns_list);
    net_body.append(&dns_feedback_lbl);

    let weak_iface = Rc::new(WeakInterfaceWidgets {
        list_box: iface_list_box.downgrade(),
        conn_lbl: target_conn_lbl.downgrade(),
        dns_seg: dns_seg_weak,
    });
    let render_interfaces_ui: InterfaceUiRenderer = {
        let w = Rc::clone(&weak_iface);
        let conn_slot = Rc::clone(&active_nm_conn);
        let busy_flag = Rc::clone(&dns_busy);
        let applied_slot = Rc::clone(&applied_dns);
        let coord_c = coord.clone();
        let read_only = runtime.read_only_mode;
        Rc::new(move |ifaces| {
            render_interfaces_state(
                &w,
                ifaces,
                &conn_slot,
                &busy_flag,
                &applied_slot,
                &coord_c,
                read_only,
                loc,
            );
        })
    };
    *render_interfaces_slot.borrow_mut() = Some(Rc::clone(&render_interfaces_ui));

    let refresh_interfaces: Rc<dyn Fn()> = {
        let rt_r = runtime.clone();
        let coord_r = coord.clone();
        let render_fn = Rc::clone(&render_interfaces_ui);
        let busy_r = Rc::clone(&dns_busy);
        let gen_r = Rc::clone(&iface_refresh_gen);
        let refresh_btn_w = refresh_ifaces_btn.downgrade();
        Rc::new(move || {
            if busy_r.get() {
                return;
            }
            let next_gen = gen_r.get().wrapping_add(1);
            gen_r.set(next_gen);
            if let Some(btn) = refresh_btn_w.upgrade() {
                btn.set_sensitive(false);
            }
            let btn_done = refresh_btn_w.clone();
            let render_done = Rc::clone(&render_fn);
            let gen_done = Rc::clone(&gen_r);
            let busy_done = Rc::clone(&busy_r);
            coord_r.spawn_scoped(
                &rt_r,
                async move { probe_network_interfaces().await },
                move |ifaces| {
                    if gen_done.get() != next_gen {
                        return;
                    }
                    if !busy_done.get()
                        && let Some(btn) = btn_done.upgrade()
                    {
                        btn.set_sensitive(true);
                    }
                    render_done(&ifaces);
                },
            );
        })
    };
    *sync_hooks.refresh_interfaces.borrow_mut() = Some(Rc::downgrade(&refresh_interfaces));
    let iface_holder: LocalVoidSlot = Rc::new(RefCell::new(Some(Rc::clone(&refresh_interfaces))));

    refresh_interfaces();
    {
        let rf = Rc::clone(&refresh_interfaces);
        refresh_ifaces_btn.connect_clicked(move |_| rf());
    }

    (iface_holder, render_interfaces_slot)
}
