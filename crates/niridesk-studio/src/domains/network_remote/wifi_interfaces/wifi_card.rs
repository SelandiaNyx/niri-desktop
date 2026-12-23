//! Card `"net-wifi"` builder (Wi-Fi radio, SSIDs, active interfaces, and 5-tier DNS presets) for
//! `network_remote::wifi_interfaces`.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    DnsPreset, NetworkInterfaceSummary, SystemOpsError, apply_nm_connection_dns,
    detect_matching_dns_preset, primary_active_nm_connection, probe_network_interfaces,
};

use super::super::{NetSyncHooks, confirm_destructive_with_cancel};
use super::helpers::{
    NetUiRenderer, NetUiRendererSlot, NetUiRendererWeakSlot, dns_preset_button_label,
    dns_preset_tooltip,
};
use super::list_builders::{rebuild_interface_list, rebuild_wifi_list};
use super::wifi_actions::{WifiControlsUi, wire_wifi_controls};
use crate::domains::{
    BadgeKind, DomainCoordinator, SegmentedControl, build_group_label, build_list,
    build_list_row, build_section_card, build_segmented, configure_ellipsize, safe_icon,
    set_badge_state, set_pointer,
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
    let applied_dns: Rc<Cell<DnsPreset>> = Rc::new(Cell::new(DnsPreset::AutomaticDhcp));
    let dns_seg_slot: Rc<RefCell<Option<SegmentedControl<DnsPreset>>>> =
        Rc::new(RefCell::new(None));

    type InterfaceUiRenderer = Rc<dyn Fn(&[NetworkInterfaceSummary])>;
    let render_interfaces_slot: Rc<RefCell<Option<InterfaceUiRenderer>>> =
        Rc::new(RefCell::new(None));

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
        let applied_d = Rc::clone(&applied_dns);
        let seg_d = Rc::clone(&dns_seg_slot);
        let render_d = Rc::clone(&render_interfaces_slot);
        let fb_d = dns_feedback_lbl.clone();
        let card_weak = net_card.downgrade();
        build_segmented(&dns_opts, DnsPreset::AutomaticDhcp, move |preset| {
            if rt_d.read_only_mode || busy_d.get() {
                if let Some(seg) = seg_d.borrow().as_ref() {
                    seg.set_active(applied_d.get());
                }
                return;
            }
            let Some(conn_name) = conn_d.borrow().clone() else {
                if let Some(seg) = seg_d.borrow().as_ref() {
                    seg.set_active(applied_d.get());
                }
                return;
            };
            let heading = tr(loc, "切换网络 DNS 解析预设？", "Switch Network DNS Preset?");
            let servers = preset.ipv4_servers();
            let body = match loc {
                UiLocale::ZhCn => {
                    if servers.is_empty() {
                        format!(
                            "将连接“{conn_name}”恢复为 DHCP 自动分配 DNS 并立即重载网络连接，期间网络可能短时重连。是否继续？"
                        )
                    } else {
                        format!(
                            "将连接“{conn_name}”的 IPv4 DNS 切换为 {} 并立即重载网络连接，期间网络可能短时重连。是否继续？",
                            servers.join("、")
                        )
                    }
                }
                UiLocale::EnUs => {
                    if servers.is_empty() {
                        format!(
                            "Restore automatic DHCP DNS servers on \"{conn_name}\" and reactivate the connection? Connectivity may briefly reconnect."
                        )
                    } else {
                        format!(
                            "Switch IPv4 DNS on \"{conn_name}\" to {} and reactivate the connection? Connectivity may briefly reconnect.",
                            servers.join(", ")
                        )
                    }
                }
            };
            let accept = tr(loc, "应用切换", "Apply DNS");

            let rt_bg = rt_d.clone();
            let coord_bg = coord_d.clone();
            let busy_bg = Rc::clone(&busy_d);
            let seg_bg = Rc::clone(&seg_d);
            let applied_bg = Rc::clone(&applied_d);
            let render_bg = Rc::clone(&render_d);
            let conn_bg = Rc::clone(&conn_d);
            let fb_bg = fb_d.clone();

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
                    if let Some(seg) = seg_bg.borrow().as_ref() {
                        seg.set_sensitive(false);
                    }
                    fb_bg.set_text(tr(
                        loc,
                        "正在应用 DNS 预设并刷新网络连接…",
                        "Applying DNS preset and reactivating connection...",
                    ));

                    let conn_run = conn_name.clone();
                    let busy_done = Rc::clone(&busy_bg);
                    let seg_done = Rc::clone(&seg_bg);
                    let applied_done = Rc::clone(&applied_bg);
                    let conn_done = conn_bg;
                    let ro_done = rt_bg.read_only_mode;
                    let render_done = Rc::clone(&render_bg);
                    let fb_done = fb_bg.clone();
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
                            match res {
                                Ok(ifaces) => {
                                    if let Some(ref render_fn) = *render_done.borrow() {
                                        render_fn(&ifaces);
                                    }
                                    let msg = tr(
                                        loc,
                                        "DNS 预设已应用并刷新网络连接。",
                                        "DNS preset applied and connection refreshed.",
                                    );
                                    fb_done.set_text(msg);
                                    coord_done.toast(msg);
                                }
                                Err(SystemOpsError::PermissionDenied(_)) => {
                                    let can_mod = !ro_done && conn_done.borrow().is_some();
                                    if let Some(seg) = seg_done.borrow().as_ref() {
                                        seg.set_active(applied_done.get());
                                        seg.set_sensitive(can_mod);
                                    }
                                    let msg = tr(
                                        loc,
                                        "已取消授权，DNS 配置未变更。",
                                        "Authorization cancelled; DNS settings unchanged.",
                                    );
                                    fb_done.set_text(msg);
                                    coord_done.toast(msg);
                                }
                                Err(err) => {
                                    let can_mod = !ro_done && conn_done.borrow().is_some();
                                    if let Some(seg) = seg_done.borrow().as_ref() {
                                        seg.set_active(applied_done.get());
                                        seg.set_sensitive(can_mod);
                                    }
                                    let msg = match loc {
                                        UiLocale::ZhCn => format!("DNS 切换失败：{err}"),
                                        UiLocale::EnUs => format!("Failed switching DNS: {err}"),
                                    };
                                    fb_done.set_text(&msg);
                                    coord_done.toast(&msg);
                                }
                            }
                        },
                    );
                },
                move || {
                    if let Some(seg) = seg_cancel.borrow().as_ref() {
                        seg.set_active(applied_cancel.get());
                    }
                },
            );
        })
    };
    dns_seg.container.add_css_class("nd-tabular");
    dns_seg.set_sensitive(false);
    *dns_seg_slot.borrow_mut() = Some(dns_seg.clone());
    dns_row.trailing.append(&dns_seg.container);
    dns_list.append(&dns_row.root);
    net_body.append(&dns_list);
    net_body.append(&dns_feedback_lbl);

    let render_interfaces_ui: InterfaceUiRenderer = {
        let list_box = iface_list_box;
        let conn_lbl = target_conn_lbl;
        let conn_slot = Rc::clone(&active_nm_conn);
        let busy_flag = Rc::clone(&dns_busy);
        let applied_slot = Rc::clone(&applied_dns);
        let seg = dns_seg;
        let coord_c = coord.clone();
        let read_only = runtime.read_only_mode;
        Rc::new(move |ifaces| {
            rebuild_interface_list(&list_box, ifaces, &coord_c, loc);
            let primary = primary_active_nm_connection(ifaces);
            *conn_slot.borrow_mut() = primary.map(|i| i.connection.clone());

            if let Some(p) = primary {
                conn_lbl.add_css_class("nd-user-content");
                conn_lbl.set_text(&p.connection);
            } else {
                conn_lbl.remove_css_class("nd-user-content");
                conn_lbl.set_text(tr(
                    loc,
                    "未检测到活跃网络配置（仅只读展示）",
                    "No active NetworkManager profile",
                ));
            }

            let matched_preset = primary.and_then(|p| {
                detect_matching_dns_preset(&p.dns_servers).or_else(|| {
                    // Only infer DHCP automatic DNS when the list is empty or matches the single
                    // gateway address (multi-server custom configs should never be mislabelled).
                    let is_router_dhcp = p.dns_servers.is_empty()
                        || (p.dns_servers.len() == 1
                            && p.gateway.is_some()
                            && p.dns_servers.first() == p.gateway.as_ref());
                    is_router_dhcp.then_some(DnsPreset::AutomaticDhcp)
                })
            });

            if let Some(p) = matched_preset {
                applied_slot.set(p);
                seg.set_active(p);
            }

            let can_modify = !read_only && primary.is_some() && !busy_flag.get();
            seg.set_sensitive(can_modify);
            for preset in DnsPreset::ALL {
                let tip = if read_only {
                    tr(loc, "只读预览模式", "Read-only preview")
                } else if primary.is_none() {
                    tr(
                        loc,
                        "当前无活跃网络连接可修改 DNS",
                        "No active NetworkManager connection available",
                    )
                } else {
                    dns_preset_tooltip(preset, loc)
                };
                seg.set_option_tooltip(preset, Some(tip));
            }
        })
    };
    *render_interfaces_slot.borrow_mut() = Some(Rc::clone(&render_interfaces_ui));

    let refresh_interfaces: Rc<dyn Fn()> = {
        let rt_r = runtime.clone();
        let coord_r = coord.clone();
        let render_fn = Rc::clone(&render_interfaces_ui);
        let refresh_btn = refresh_ifaces_btn.clone();
        Rc::new(move || {
            refresh_btn.set_sensitive(false);
            let btn_done = refresh_btn.clone();
            let render_done = Rc::clone(&render_fn);
            coord_r.spawn_scoped(
                &rt_r,
                async move { probe_network_interfaces().await },
                move |ifaces| {
                    btn_done.set_sensitive(true);
                    render_done(&ifaces);
                },
            );
        })
    };
    *sync_hooks.refresh_interfaces.borrow_mut() = Some(Rc::downgrade(&refresh_interfaces));
    {
        let keep_ref_ifaces = Rc::clone(&refresh_interfaces);
        let hook_slot = Rc::clone(&sync_hooks.refresh_interfaces);
        let render_slot_clear = Rc::clone(&render_interfaces_slot);
        type LocalVoidSlot = Rc<RefCell<Option<Rc<dyn Fn()>>>>;
        let holder: LocalVoidSlot =
            Rc::new(RefCell::new(Some(keep_ref_ifaces)));
        net_card.connect_destroy(move |_| {
            *holder.borrow_mut() = None;
            *hook_slot.borrow_mut() = None;
            *render_slot_clear.borrow_mut() = None;
        });
    }

    refresh_interfaces();
    {
        let rf = Rc::clone(&refresh_interfaces);
        refresh_ifaces_btn.connect_clicked(move |_| rf());
    }

    let render_net_slot: NetUiRendererSlot = Rc::new(RefCell::new(None));
    let render_net_weak: NetUiRendererWeakSlot = Rc::downgrade(&render_net_slot);
    let render_net_ui: NetUiRenderer = {
        let rt = runtime.clone();
        let coord_c = coord.clone();
        let hero_badge = hero_badge.clone();
        let net_primary_lbl = net_primary_lbl;
        let net_sub_lbl = net_sub_lbl;
        let vpn_badge = vpn_badge;
        let wifi_switch = wifi_switch.clone();
        let disconnect_btn = disconnect_wifi_btn.clone();
        let suppress_nm = Rc::clone(&suppress_nm_switch);
        let ssid_list_box = conn_list;
        let feedback_lbl = net_feedback_lbl.clone();
        let net_slot_w = render_net_weak.clone();
        let hooks_c = sync_hooks.clone();

        Rc::new(move |status_opt, aps| {
            if let Some(st) = status_opt {
                suppress_nm.set(true);
                wifi_switch.set_sensitive(!rt.read_only_mode);
                wifi_switch.set_active(st.wifi_enabled);
                wifi_switch.set_state(st.wifi_enabled);
                suppress_nm.set(false);
                disconnect_btn.set_sensitive(!rt.read_only_mode && st.connected && st.wifi_enabled);

                if st.connected {
                    net_primary_lbl.set_text(tr(
                        loc,
                        "主干互联网连接正常",
                        "Internet Connection Active",
                    ));
                    set_badge_state(
                        &hero_badge,
                        BadgeKind::Ok,
                        tr(loc, "网络已连通", "Connected"),
                    );
                } else {
                    net_primary_lbl.set_text(tr(loc, "当前未连接网络", "Network Disconnected"));
                    set_badge_state(&hero_badge, BadgeKind::Warn, tr(loc, "离线", "Offline"));
                }

                net_sub_lbl.set_text(&match loc {
                    UiLocale::ZhCn => format!(
                        "无线硬件：{} · 可见热点：{} 个",
                        if st.wifi_hardware_enabled {
                            "已就绪"
                        } else {
                            "硬件锁定"
                        },
                        aps.len()
                    ),
                    UiLocale::EnUs => format!(
                        "Wi-Fi Hardware: {} · Visible Networks: {}",
                        if st.wifi_hardware_enabled {
                            "Ready"
                        } else {
                            "Blocked"
                        },
                        aps.len()
                    ),
                });

                if st.vpn_active {
                    set_badge_state(
                        &vpn_badge,
                        BadgeKind::Ok,
                        tr(loc, "VPN：已连接", "VPN: Active"),
                    );
                } else {
                    set_badge_state(
                        &vpn_badge,
                        BadgeKind::Neutral,
                        tr(loc, "VPN：待命", "VPN: Standby"),
                    );
                }
            } else {
                suppress_nm.set(true);
                wifi_switch.set_active(false);
                wifi_switch.set_state(false);
                wifi_switch.set_sensitive(false);
                suppress_nm.set(false);
                disconnect_btn.set_sensitive(false);
                set_badge_state(
                    &hero_badge,
                    BadgeKind::Warn,
                    tr(loc, "网络服务未连接", "NetworkManager Unavailable"),
                );
                net_primary_lbl.set_text(tr(
                    loc,
                    "未检测到 NetworkManager 服务",
                    "NetworkManager Unavailable",
                ));
                net_sub_lbl.set_text(tr(
                    loc,
                    "未连接到系统 NetworkManager D-Bus 服务，无法管理在线网络。",
                    "Not connected to NetworkManager system bus.",
                ));
            }

            rebuild_wifi_list(
                &ssid_list_box,
                aps,
                &rt,
                &feedback_lbl,
                &coord_c,
                &net_slot_w,
                &hooks_c,
                loc,
            );
        })
    };
    *render_net_slot.borrow_mut() = Some(Rc::clone(&render_net_ui));
    {
        let slot_clear = Rc::clone(&render_net_slot);
        net_card.connect_destroy(move |_| {
            *slot_clear.borrow_mut() = None;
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
