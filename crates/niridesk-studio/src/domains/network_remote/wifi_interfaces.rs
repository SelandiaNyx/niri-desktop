//! Domain 5 Sub-tab 1 (`"network"`) — Wi-Fi, Active Interfaces, 5-Tier DNS Presets (`"net-wifi"`)
//! and Saved NetworkManager Profiles (`"net-profiles"`).
//!
//! - **Owns**:
//!   1. Card `"net-wifi"`: Wi-Fi radio switch, Ethernet/VPN telemetry strip, signal-sorted SSID
//!      scan & inline passphrase connect, active interface IPv4/IPv6/gateway/DNS inspector with
//!      clipboard copy, and 5-tier NetworkManager DNS preset switching (`confirm_destructive`).
//!   2. Card `"net-profiles"`: Dynamic enumeration of saved NetworkManager profiles via
//!      `probe_nm_saved_connections()`, one-click connect/disconnect, `autoconnect` switch, and
//!      guarded deletion (refusing active profiles cleanly with confirmation).
//! - **Does NOT own**: WireGuard/VPN tunnels, system proxy, or `/etc/hosts` (`vpn_proxy_hosts.rs`),
//!   Bluetooth (`bluetooth_devices.rs`), or remote services (`remote_services.rs`).
//! - **Fault-isolation & safety boundaries**: Never blocks the GTK main thread; gracefully degrades
//!   when `NetworkManager` or `nmcli` is absent; disables all mutating controls in `read_only_mode`.

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};
use std::time::Duration;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    DnsPreset, NetworkInterfaceSummary, NetworkManagerClient, NetworkStatus, NmSavedConnection,
    SystemOpsError, WifiAccessPoint, WifiSecurity, apply_nm_connection_dns,
    delete_nm_saved_connection, detect_matching_dns_preset, primary_active_nm_connection,
    probe_network_interfaces, probe_nm_saved_connections, select_display_interfaces,
    set_nm_connection_active, set_nm_connection_autoconnect,
};

use super::{NetSyncHooks, confirm_destructive_with_cancel};
use crate::domains::{
    BadgeKind, DomainCoordinator, SegmentedControl, build_group_label, build_list, build_list_row,
    build_section_card, build_segmented, clear_box_children, configure_ellipsize,
    confirm_destructive, safe_icon, set_badge_state, set_pointer,
};
use crate::runtime::{StudioInitialData, StudioRuntime};

type NetUiRenderer = Rc<dyn Fn(Option<&NetworkStatus>, &[WifiAccessPoint])>;
type NetUiRendererSlot = Rc<RefCell<Option<NetUiRenderer>>>;
type NetUiRendererWeakSlot = Weak<RefCell<Option<NetUiRenderer>>>;

/// Helper to read both status and visible AP list without masking D-Bus errors as offline/empty.
async fn fetch_nm_state_checked(
    nm: &NetworkManagerClient,
    fetch_aps: bool,
) -> Result<(NetworkStatus, Vec<WifiAccessPoint>), String> {
    let st = nm
        .status()
        .await
        .map_err(|e| format!("NetworkManager status error: {e}"))?;
    let aps = if fetch_aps && st.wifi_enabled {
        nm.list_access_points()
            .await
            .map_err(|e| format!("Wi-Fi AP list error: {e}"))?
    } else {
        Vec::new()
    };
    Ok((st, aps))
}

/// Locale-pure field prefixes for active interface rows (prevents CJK `：` leaking into `en_US`).
pub(super) fn iface_label_prefixes(locale: UiLocale) -> (&'static str, &'static str, &'static str) {
    (
        tr(locale, "IPv4：", "IPv4:"),
        tr(locale, "DNS：", "DNS:"),
        tr(locale, "IPv6：", "IPv6:"),
    )
}

/// Build Card `"net-wifi"` (Wi-Fi radio, SSIDs, active interfaces, and 5-tier DNS presets).
pub(super) fn build_wifi_and_interfaces_card(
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

    // Wire Wi-Fi radio switch, scan button, and disconnect button
    {
        let rt = runtime.clone();
        let sup = Rc::clone(&suppress_nm_switch);
        let slot_n = render_net_weak.clone();
        let hooks_c = sync_hooks.clone();
        let coord_c = coord.clone();
        wifi_switch.connect_state_set(move |sw, enabled| {
            if sup.get() {
                return glib::Propagation::Proceed;
            }
            if rt.read_only_mode {
                return glib::Propagation::Stop;
            }
            sw.set_sensitive(false);
            let sw_done = sw.clone();
            let sup_done = Rc::clone(&sup);
            let slot_done = slot_n.clone();
            let hooks_done = hooks_c.clone();
            let coord_done = coord_c.clone();
            coord_c.spawn_scoped(
                &rt,
                async move {
                    let nm = NetworkManagerClient::connect_system()
                        .await
                        .map_err(|e| e.to_string())?;
                    nm.set_wifi_enabled(enabled)
                        .await
                        .map_err(|e| e.to_string())?;
                    tokio::time::sleep(Duration::from_millis(250)).await;
                    fetch_nm_state_checked(&nm, enabled).await
                },
                move |res| {
                    sw_done.set_sensitive(true);
                    match res {
                        Ok((st, aps)) => {
                            if let Some(slot) = slot_done.upgrade()
                                && let Some(ref f) = *slot.borrow()
                            {
                                f(Some(&st), &aps);
                            }
                            coord_done.toast(if enabled {
                                tr(loc, "Wi-Fi 无线开关已开启。", "Wi-Fi radio enabled.")
                            } else {
                                tr(loc, "Wi-Fi 无线开关已关闭。", "Wi-Fi radio disabled.")
                            });
                            hooks_done.trigger_interfaces();
                            hooks_done.trigger_profiles();
                        }
                        Err(err) => {
                            sup_done.set(true);
                            sw_done.set_active(!enabled);
                            sw_done.set_state(!enabled);
                            sup_done.set(false);
                            coord_done.toast(&match loc {
                                UiLocale::ZhCn => format!("切换 Wi-Fi 开关失败：{err}"),
                                UiLocale::EnUs => format!("Failed toggling Wi-Fi radio: {err}"),
                            });
                        }
                    }
                },
            );
            glib::Propagation::Stop
        });
    }
    {
        let rt = runtime.clone();
        let slot_n = render_net_weak.clone();
        let hooks_c = sync_hooks.clone();
        let fb_lbl = net_feedback_lbl.clone();
        let coord_c = coord.clone();
        scan_wifi_btn.connect_clicked(move |btn| {
            btn.set_sensitive(false);
            fb_lbl.set_text(tr(
                loc,
                "正在扫描周边无线热点…",
                "Scanning wireless channels...",
            ));
            let read_only = rt.read_only_mode;
            let slot_done = slot_n.clone();
            let hooks_done = hooks_c.clone();
            let fb_done = fb_lbl.clone();
            let btn_done = btn.clone();
            let coord_done = coord_c.clone();
            coord_c.spawn_scoped(
                &rt,
                async move {
                    let nm = NetworkManagerClient::connect_system()
                        .await
                        .map_err(|e| e.to_string())?;
                    let scan_err = if !read_only {
                        let e = nm.request_wifi_scan().await.err().map(|x| x.to_string());
                        if e.is_none() {
                            tokio::time::sleep(Duration::from_millis(380)).await;
                        }
                        e
                    } else {
                        None
                    };
                    let (st, aps) = fetch_nm_state_checked(&nm, true).await?;
                    Ok::<_, String>((st, aps, scan_err))
                },
                move |res| {
                    btn_done.set_sensitive(true);
                    match res {
                        Ok((st, aps, scan_err)) => {
                            if let Some(err) = scan_err {
                                let msg = match loc {
                                    UiLocale::ZhCn => {
                                        format!("主动扫描失败（已保留 {} 个缓存热点）：{err}", aps.len())
                                    }
                                    UiLocale::EnUs => {
                                        format!("Active scan failed (showing {} cached): {err}", aps.len())
                                    }
                                };
                                fb_done.set_text(&msg);
                                coord_done.toast(&msg);
                            } else {
                                fb_done.set_text(&match loc {
                                    UiLocale::ZhCn => {
                                        format!("扫描完成，发现 {} 个无线网络。", aps.len())
                                    }
                                    UiLocale::EnUs => {
                                        format!("Scan complete: {} wireless networks found.", aps.len())
                                    }
                                });
                            }
                            if let Some(slot) = slot_done.upgrade()
                                && let Some(ref f) = *slot.borrow()
                            {
                                f(Some(&st), &aps);
                            }
                            hooks_done.trigger_interfaces();
                        }
                        Err(err) => {
                            let msg = match loc {
                                UiLocale::ZhCn => format!("扫描无线热点失败：{err}"),
                                UiLocale::EnUs => format!("Wi-Fi scan failed: {err}"),
                            };
                            fb_done.set_text(&msg);
                            coord_done.toast(&msg);
                        }
                    }
                },
            );
        });
    }
    {
        let rt = runtime.clone();
        let slot_n = render_net_weak;
        let hooks_c = sync_hooks.clone();
        let fb_lbl = net_feedback_lbl;
        let coord_c = coord.clone();
        disconnect_wifi_btn.connect_clicked(move |btn| {
            if rt.read_only_mode {
                return;
            }
            let btn_run = btn.clone();
            let rt_run = rt.clone();
            let slot_run = slot_n.clone();
            let hooks_run = hooks_c.clone();
            let fb_run = fb_lbl.clone();
            let coord_run = coord_c.clone();
            confirm_destructive(
                Some(btn),
                tr(loc, "断开当前 Wi-Fi 连接？", "Disconnect Active Wi-Fi?"),
                tr(
                    loc,
                    "断开后正在进行的下载、SSH 会话或在线通话可能会中断。是否继续？",
                    "Active downloads, SSH sessions, or calls over Wi-Fi may be interrupted. Continue?",
                ),
                tr(loc, "断开连接", "Disconnect"),
                move || {
                    btn_run.set_sensitive(false);
                    let btn_done = btn_run.clone();
                    let slot_done = slot_run.clone();
                    let hooks_done = hooks_run.clone();
                    let fb_done = fb_run.clone();
                    let coord_done = coord_run.clone();
                    coord_run.spawn_scoped(
                        &rt_run,
                        async move {
                            let nm = NetworkManagerClient::connect_system()
                                .await
                                .map_err(|e| e.to_string())?;
                            nm.disconnect_wifi().await.map_err(|e| e.to_string())?;
                            fetch_nm_state_checked(&nm, true).await
                        },
                        move |res| {
                            btn_done.set_sensitive(true);
                            match res {
                                Ok((st, aps)) => {
                                    let msg = tr(
                                        loc,
                                        "已断开无线连接。",
                                        "Disconnected wireless network.",
                                    );
                                    fb_done.set_text(msg);
                                    coord_done.toast(msg);
                                    if let Some(slot) = slot_done.upgrade()
                                        && let Some(ref f) = *slot.borrow()
                                    {
                                        f(Some(&st), &aps);
                                    }
                                    hooks_done.trigger_interfaces();
                                    hooks_done.trigger_profiles();
                                }
                                Err(err) => {
                                    let msg = match loc {
                                        UiLocale::ZhCn => format!("断开无线网络失败：{err}"),
                                        UiLocale::EnUs => {
                                            format!("Failed disconnecting Wi-Fi: {err}")
                                        }
                                    };
                                    fb_done.set_text(&msg);
                                    coord_done.toast(&msg);
                                }
                            }
                        },
                    );
                },
            );
        });
    }

    net_card
}

/// Build Card `"net-profiles"` (Saved NetworkManager Profiles: connect/disconnect, autoconnect, safe delete).
pub(super) fn build_saved_profiles_card(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    sync_hooks: &NetSyncHooks,
    loc: UiLocale,
) -> gtk4::Box {
    let (card, actions, body) = build_section_card(
        tr(loc, "已保存的网络配置", "Saved Network Profiles"),
        Some(tr(
            loc,
            "管理本机已保存的 Wi-Fi、有线网卡与隧道连接配置，支持一键启停、开机自动连接与安全删除。",
            "Manage saved NetworkManager Wi-Fi, Ethernet, and tunnel profiles with connect, autoconnect, and guarded delete.",
        )),
    );

    let count_badge = gtk4::Label::new(Some(tr(loc, "探测中…", "Probing…")));
    count_badge.add_css_class("nd-badge");
    count_badge.add_css_class("nd-tabular");

    let refresh_btn = gtk4::Button::with_label(tr(loc, "刷新", "Refresh"));
    refresh_btn.add_css_class("nd-pill-btn");
    refresh_btn.set_tooltip_text(Some(tr(
        loc,
        "重新读取 NetworkManager 已保存连接配置",
        "Reload saved NetworkManager connection profiles",
    )));
    set_pointer(&refresh_btn);

    actions.append(&count_badge);
    actions.append(&refresh_btn);

    let list_box = build_list();
    {
        let probe_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
        probe_row.add_css_class("nd-row");
        let probe_lbl = gtk4::Label::new(Some(tr(
            loc,
            "正在读取已保存的网络配置…",
            "Probing saved NetworkManager profiles...",
        )));
        probe_lbl.add_css_class("nd-caption");
        probe_lbl.set_halign(gtk4::Align::Start);
        probe_row.append(&probe_lbl);
        list_box.append(&probe_row);
    }
    body.append(&list_box);

    type ProfilesRenderer = Rc<dyn Fn(&[NmSavedConnection])>;
    type ProfilesRendererSlot = Rc<RefCell<Option<ProfilesRenderer>>>;
    let render_slot: ProfilesRendererSlot = Rc::new(RefCell::new(None));
    let render_slot_weak = Rc::downgrade(&render_slot);

    let refresh_profiles: Rc<dyn Fn()> = {
        let rt_r = runtime.clone();
        let coord_r = coord.clone();
        let btn_r = refresh_btn.clone();
        let slot_r = render_slot_weak;
        Rc::new(move || {
            btn_r.set_sensitive(false);
            let btn_done = btn_r.clone();
            let slot_done = slot_r.clone();
            coord_r.spawn_scoped(
                &rt_r,
                async move { probe_nm_saved_connections().await },
                move |profiles| {
                    btn_done.set_sensitive(true);
                    if let Some(slot) = slot_done.upgrade()
                        && let Some(ref render_fn) = *slot.borrow()
                    {
                        render_fn(&profiles);
                    }
                },
            );
        })
    };
    *sync_hooks.refresh_profiles.borrow_mut() = Some(Rc::downgrade(&refresh_profiles));
    let refresh_profiles_weak = Rc::downgrade(&refresh_profiles);

    let render_profiles: ProfilesRenderer = {
        let list_w = list_box;
        let badge_w = count_badge;
        let rt_c = runtime.clone();
        let coord_c = coord.clone();
        let hooks_c = sync_hooks.clone();
        let ref_self = refresh_profiles_weak;

        Rc::new(move |profiles: &[NmSavedConnection]| {
            clear_box_children(&list_w);

            let badge_txt = format_profiles_count_badge(profiles.len(), loc);
            set_badge_state(
                &badge_w,
                if profiles.is_empty() {
                    BadgeKind::Neutral
                } else {
                    BadgeKind::Accent
                },
                &badge_txt,
            );

            if profiles.is_empty() {
                let empty = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
                empty.add_css_class("nd-row");
                let lbl = gtk4::Label::new(Some(tr(
                    loc,
                    "未检测到已保存的 NetworkManager 配置（或 NetworkManager 服务未运行）。",
                    "No saved NetworkManager profiles found (or NetworkManager is unavailable).",
                )));
                lbl.add_css_class("nd-caption");
                lbl.set_xalign(0.0);
                lbl.set_wrap(true);
                empty.append(&lbl);
                list_w.append(&empty);
                return;
            }

            for conn in profiles {
                let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
                row.add_css_class("nd-row");
                if conn.is_active {
                    row.add_css_class("selected");
                }

                let icon_name = connection_icon_name(&conn.conn_type);
                let icon = safe_icon(Some(icon_name), "network-wired-activated-symbolic");
                icon.set_pixel_size(16);
                icon.add_css_class("nd-nav-icon");

                let info_col = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
                info_col.set_hexpand(true);

                let top = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
                let name_lbl = gtk4::Label::new(Some(&conn.name));
                name_lbl.add_css_class("nd-row-title");
                name_lbl.add_css_class("nd-user-content");
                name_lbl.set_halign(gtk4::Align::Start);
                name_lbl.set_tooltip_text(Some(&conn.uuid));
                configure_ellipsize(&name_lbl, 30);

                let type_badge = gtk4::Label::new(Some(connection_type_label(&conn.conn_type, loc)));
                type_badge.add_css_class("nd-badge");

                let state_badge = gtk4::Label::new(None);
                if conn.is_active {
                    set_badge_state(
                        &state_badge,
                        BadgeKind::Ok,
                        tr(loc, "已激活", "Active"),
                    );
                } else {
                    set_badge_state(
                        &state_badge,
                        BadgeKind::Neutral,
                        tr(loc, "未激活", "Inactive"),
                    );
                }

                top.append(&name_lbl);
                top.append(&type_badge);
                top.append(&state_badge);

                let sub_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
                if let Some(ref dev) = conn.device {
                    let dev_prefix = gtk4::Label::new(Some(tr(loc, "绑定接口：", "Device:")));
                    dev_prefix.add_css_class("nd-caption");
                    let dev_val = gtk4::Label::new(Some(dev));
                    dev_val.add_css_class("nd-caption");
                    dev_val.add_css_class("nd-tabular");
                    dev_val.add_css_class("nd-user-content");
                    sub_row.append(&dev_prefix);
                    sub_row.append(&dev_val);
                } else {
                    let unbound_lbl = gtk4::Label::new(Some(tr(
                        loc,
                        "暂未分配活动网络接口",
                        "No active device bound",
                    )));
                    unbound_lbl.add_css_class("nd-caption");
                    sub_row.append(&unbound_lbl);
                }

                info_col.append(&top);
                info_col.append(&sub_row);
                row.append(&icon);
                row.append(&info_col);

                // Autoconnect switch
                let ac_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 5);
                let ac_lbl = gtk4::Label::new(Some(tr(loc, "自动连接", "Autoconnect")));
                ac_lbl.add_css_class("nd-caption");
                let ac_sw = gtk4::Switch::builder()
                    .active(conn.autoconnect)
                    .state(conn.autoconnect)
                    .sensitive(!rt_c.read_only_mode)
                    .valign(gtk4::Align::Center)
                    .build();
                ac_sw.update_relation(&[gtk4::accessible::Relation::LabelledBy(&[
                    ac_lbl.upcast_ref()
                ])]);
                ac_sw.set_tooltip_text(Some(if rt_c.read_only_mode {
                    tr(loc, "只读预览模式", "Read-only preview")
                } else {
                    tr(
                        loc,
                        "控制开机或网络可用时是否自动启用此配置",
                        "Toggle automatic connection activation",
                    )
                }));
                set_pointer(&ac_sw);
                ac_box.append(&ac_lbl);
                ac_box.append(&ac_sw);
                row.append(&ac_box);

                let syncing_ac = Rc::new(Cell::new(false));
                {
                    let uuid_ac = conn.uuid.clone();
                    let name_ac = conn.name.clone();
                    let rt_ac = rt_c.clone();
                    let coord_ac = coord_c.clone();
                    let hooks_ac = hooks_c.clone();
                    let ref_ac = ref_self.clone();
                    let sync_flag = Rc::clone(&syncing_ac);

                    ac_sw.connect_state_set(move |sw, want| {
                        if sync_flag.get() {
                            return glib::Propagation::Proceed;
                        }
                        if rt_ac.read_only_mode {
                            return glib::Propagation::Stop;
                        }
                        sw.set_sensitive(false);
                        let sw_done = sw.clone();
                        let sync_done = Rc::clone(&sync_flag);
                        let coord_done = coord_ac.clone();
                        let hooks_done = hooks_ac.clone();
                        let ref_done = ref_ac.clone();
                        let uuid_run = uuid_ac.clone();
                        let name_disp = name_ac.clone();

                        coord_ac.spawn_scoped(
                            &rt_ac,
                            async move { set_nm_connection_autoconnect(&uuid_run, want).await },
                            move |res| {
                                sw_done.set_sensitive(true);
                                match res {
                                    Ok(()) => {
                                        sync_done.set(true);
                                        sw_done.set_active(want);
                                        sw_done.set_state(want);
                                        sync_done.set(false);
                                        coord_done.toast(&match (want, loc) {
                                            (true, UiLocale::ZhCn) => {
                                                format!("已为“{name_disp}”开启自动连接。")
                                            }
                                            (false, UiLocale::ZhCn) => {
                                                format!("已关闭“{name_disp}”的自动连接。")
                                            }
                                            (true, UiLocale::EnUs) => {
                                                format!("Enabled autoconnect for \"{name_disp}\".")
                                            }
                                            (false, UiLocale::EnUs) => {
                                                format!("Disabled autoconnect for \"{name_disp}\".")
                                            }
                                        });
                                        if let Some(rf) = ref_done.upgrade() {
                                            rf();
                                        }
                                        hooks_done.trigger_vpn();
                                    }
                                    Err(err) => {
                                        sync_done.set(true);
                                        sw_done.set_active(!want);
                                        sw_done.set_state(!want);
                                        sync_done.set(false);
                                        coord_done.toast(&match loc {
                                            UiLocale::ZhCn => format!("修改自动连接失败：{err}"),
                                            UiLocale::EnUs => {
                                                format!("Failed updating autoconnect: {err}")
                                            }
                                        });
                                    }
                                }
                            },
                        );
                        glib::Propagation::Stop
                    });
                }

                // Connect / Disconnect button
                let toggle_btn = gtk4::Button::with_label(if conn.is_active {
                    tr(loc, "断开", "Disconnect")
                } else {
                    tr(loc, "连接", "Connect")
                });
                if conn.is_active {
                    toggle_btn.add_css_class("nd-action-danger");
                } else {
                    toggle_btn.add_css_class("nd-pill-btn");
                }
                toggle_btn.set_valign(gtk4::Align::Center);
                toggle_btn.set_sensitive(!rt_c.read_only_mode);
                if rt_c.read_only_mode {
                    toggle_btn.set_tooltip_text(Some(tr(loc, "只读预览模式", "Read-only preview")));
                } else {
                    toggle_btn.set_tooltip_text(Some(if conn.is_active {
                        tr(loc, "断开此活跃网络连接", "Disconnect this active network profile")
                    } else {
                        tr(loc, "激活并连接此网络配置", "Activate and connect this saved profile")
                    }));
                }
                set_pointer(&toggle_btn);
                {
                    let uuid_tg = conn.uuid.clone();
                    let name_tg = conn.name.clone();
                    let want_up = !conn.is_active;
                    let rt_tg = rt_c.clone();
                    let coord_tg = coord_c.clone();
                    let hooks_tg = hooks_c.clone();
                    let ref_tg = ref_self.clone();

                    toggle_btn.connect_clicked(move |btn| {
                        if rt_tg.read_only_mode {
                            return;
                        }
                        let btn_run = btn.clone();
                        let rt_run = rt_tg.clone();
                        let coord_run = coord_tg.clone();
                        let hooks_run = hooks_tg.clone();
                        let ref_run = ref_tg.clone();
                        let uuid_run = uuid_tg.clone();
                        let name_disp = name_tg.clone();
                        let do_toggle = move || {
                            btn_run.set_sensitive(false);
                            let btn_done = btn_run.clone();
                            let coord_done = coord_run.clone();
                            let hooks_done = hooks_run.clone();
                            let ref_done = ref_run.clone();
                            let name_toast = name_disp.clone();

                            coord_run.spawn_scoped(
                                &rt_run,
                                async move { set_nm_connection_active(&uuid_run, want_up).await },
                                move |res| {
                                    btn_done.set_sensitive(true);
                                    match res {
                                        Ok(()) => {
                                            coord_done.toast(&match (want_up, loc) {
                                                (true, UiLocale::ZhCn) => {
                                                    format!("已连接网络配置“{name_toast}”。")
                                                }
                                                (false, UiLocale::ZhCn) => {
                                                    format!("已断开网络配置“{name_toast}”。")
                                                }
                                                (true, UiLocale::EnUs) => {
                                                    format!("Connected \"{name_toast}\".")
                                                }
                                                (false, UiLocale::EnUs) => {
                                                    format!("Disconnected \"{name_toast}\".")
                                                }
                                            });
                                            if let Some(rf) = ref_done.upgrade() {
                                                rf();
                                            }
                                            hooks_done.trigger_interfaces();
                                            hooks_done.trigger_vpn();
                                        }
                                        Err(err) => {
                                            coord_done.toast(&match loc {
                                                UiLocale::ZhCn => {
                                                    format!("切换连接状态失败：{err}")
                                                }
                                                UiLocale::EnUs => {
                                                    format!("Failed toggling connection: {err}")
                                                }
                                            });
                                        }
                                    }
                                },
                            );
                        };
                        if want_up {
                            do_toggle();
                        } else {
                            let heading = match loc {
                                UiLocale::ZhCn => format!("断开网络配置“{name_tg}”？"),
                                UiLocale::EnUs => format!("Disconnect Profile \"{name_tg}\"?"),
                            };
                            confirm_destructive(
                                Some(btn),
                                &heading,
                                tr(
                                    loc,
                                    "断开活跃连接可能导致 SSH 会话、下载或远程访问中断。是否继续？",
                                    "Disconnecting an active profile may interrupt SSH sessions, downloads, or remote access. Continue?",
                                ),
                                tr(loc, "断开连接", "Disconnect"),
                                do_toggle,
                            );
                        }
                    });
                }
                row.append(&toggle_btn);

                // Delete button (refuses active profiles cleanly)
                let del_btn = gtk4::Button::with_label(tr(loc, "删除", "Delete"));
                del_btn.add_css_class("nd-action-danger");
                del_btn.set_valign(gtk4::Align::Center);
                del_btn.set_sensitive(!rt_c.read_only_mode && !conn.is_active);
                if rt_c.read_only_mode {
                    del_btn.set_tooltip_text(Some(tr(loc, "只读预览模式", "Read-only preview")));
                } else if conn.is_active {
                    del_btn.set_tooltip_text(Some(tr(
                        loc,
                        "请先断开当前活跃配置，再执行删除",
                        "Disconnect this active profile before deleting",
                    )));
                } else {
                    del_btn.set_tooltip_text(Some(tr(
                        loc,
                        "删除该已保存的网络配置",
                        "Delete this saved NetworkManager profile",
                    )));
                }
                set_pointer(&del_btn);
                {
                    let uuid_del = conn.uuid.clone();
                    let name_del = conn.name.clone();
                    let rt_del = rt_c.clone();
                    let coord_del = coord_c.clone();
                    let hooks_del = hooks_c.clone();
                    let ref_del = ref_self.clone();

                    del_btn.connect_clicked(move |btn| {
                        if rt_del.read_only_mode {
                            return;
                        }
                        let heading = match loc {
                            UiLocale::ZhCn => format!("删除网络配置“{name_del}”？"),
                            UiLocale::EnUs => format!("Delete Saved Profile \"{name_del}\"?"),
                        };
                        let body = tr(
                            loc,
                            "删除后将移除该配置的连接参数与已保存密钥，若需恢复须重新配对或配置。是否继续？",
                            "Deleting removes this saved profile and its stored credentials. Continue?",
                        );
                        let accept = tr(loc, "确认删除", "Delete Profile");
                        let btn_run = btn.clone();
                        let rt_bg = rt_del.clone();
                        let coord_bg = coord_del.clone();
                        let hooks_bg = hooks_del.clone();
                        let ref_bg = ref_del.clone();
                        let uuid_run = uuid_del.clone();
                        let name_disp = name_del.clone();

                        confirm_destructive(Some(btn), &heading, body, accept, move || {
                            btn_run.set_sensitive(false);
                            let btn_done = btn_run.clone();
                            let coord_done = coord_bg.clone();
                            let hooks_done = hooks_bg.clone();
                            let ref_done = ref_bg.clone();
                            coord_bg.spawn_scoped(
                                &rt_bg,
                                async move { delete_nm_saved_connection(&uuid_run).await },
                                move |res| {
                                    btn_done.set_sensitive(true);
                                    match res {
                                        Ok(()) => {
                                            coord_done.toast(&match loc {
                                                UiLocale::ZhCn => {
                                                    format!("已删除网络配置“{name_disp}”。")
                                                }
                                                UiLocale::EnUs => {
                                                    format!("Deleted profile \"{name_disp}\".")
                                                }
                                            });
                                            if let Some(rf) = ref_done.upgrade() {
                                                rf();
                                            }
                                            hooks_done.trigger_vpn();
                                        }
                                        Err(err) => {
                                            coord_done.toast(&match loc {
                                                UiLocale::ZhCn => {
                                                    format!("删除网络配置失败：{err}")
                                                }
                                                UiLocale::EnUs => {
                                                    format!("Failed deleting profile: {err}")
                                                }
                                            });
                                        }
                                    }
                                },
                            );
                        });
                    });
                }
                row.append(&del_btn);

                list_w.append(&row);
            }
        })
    };

    *render_slot.borrow_mut() = Some(render_profiles);
    {
        let slot_clear = Rc::clone(&render_slot);
        type LocalVoidSlot = Rc<RefCell<Option<Rc<dyn Fn()>>>>;
        let holder: LocalVoidSlot =
            Rc::new(RefCell::new(Some(Rc::clone(&refresh_profiles))));
        let hook_slot = Rc::clone(&sync_hooks.refresh_profiles);
        card.connect_destroy(move |_| {
            *slot_clear.borrow_mut() = None;
            *holder.borrow_mut() = None;
            *hook_slot.borrow_mut() = None;
        });
    }
    refresh_profiles();
    {
        let rf = Rc::clone(&refresh_profiles);
        refresh_btn.connect_clicked(move |_| rf());
    }

    card
}

pub(super) fn format_profiles_count_badge(count: usize, locale: UiLocale) -> String {
    match locale {
        UiLocale::ZhCn => format!("已保存 {count} 项"),
        UiLocale::EnUs => format!("{count} Saved"),
    }
}

pub(super) fn connection_type_label(conn_type: &str, locale: UiLocale) -> &'static str {
    match conn_type.trim().to_ascii_lowercase().as_str() {
        "802-11-wireless" | "wifi" => "Wi-Fi",
        "802-3-ethernet" | "ethernet" => tr(locale, "有线网卡", "Ethernet"),
        "wireguard" => "WireGuard",
        "vpn" => "VPN",
        "tun" => tr(locale, "虚拟隧道", "Tunnel"),
        "bridge" => tr(locale, "网桥", "Bridge"),
        "vlan" => tr(locale, "虚拟局域网", "VLAN"),
        _ => tr(locale, "网络连接", "Network"),
    }
}

fn connection_icon_name(conn_type: &str) -> &'static str {
    match conn_type.trim().to_ascii_lowercase().as_str() {
        "802-11-wireless" | "wifi" => "network-wireless-symbolic",
        "wireguard" | "vpn" | "tun" => "network-vpn-symbolic",
        _ => "network-wired-activated-symbolic",
    }
}

pub(super) fn dns_preset_button_label(preset: DnsPreset, locale: UiLocale) -> &'static str {
    match (preset, locale) {
        (DnsPreset::AutomaticDhcp, UiLocale::ZhCn) => "自动",
        (DnsPreset::AutomaticDhcp, UiLocale::EnUs) => "Auto",
        (DnsPreset::Cloudflare, _) => "1.1.1.1",
        (DnsPreset::Quad9, _) => "9.9.9.9",
        (DnsPreset::Google, _) => "8.8.8.8",
        (DnsPreset::AliDns, _) => "223.5.5.5",
    }
}

pub(super) fn dns_preset_tooltip(preset: DnsPreset, locale: UiLocale) -> &'static str {
    match (preset, locale) {
        (DnsPreset::AutomaticDhcp, UiLocale::ZhCn) => {
            "恢复使用路由器或 DHCP 自动分配的 DNS 服务器"
        }
        (DnsPreset::Cloudflare, UiLocale::ZhCn) => {
            "将当前网络连接切换为 1.1.1.1 / 1.0.0.1 公共 DNS 解析"
        }
        (DnsPreset::Quad9, UiLocale::ZhCn) => {
            "将当前网络连接切换为 9.9.9.9 / 149.112.112.112 安全防护 DNS"
        }
        (DnsPreset::Google, UiLocale::ZhCn) => {
            "将当前网络连接切换为 8.8.8.8 / 8.8.4.4 公共 DNS 解析"
        }
        (DnsPreset::AliDns, UiLocale::ZhCn) => {
            "将当前网络连接切换为 223.5.5.5 / 223.6.6.6 低延迟国内 DNS"
        }
        (DnsPreset::AutomaticDhcp, UiLocale::EnUs) => {
            "Restore automatic DHCP-provided DNS servers"
        }
        (DnsPreset::Cloudflare, UiLocale::EnUs) => {
            "Switch active connection to Cloudflare DNS (1.1.1.1 / 1.0.0.1)"
        }
        (DnsPreset::Quad9, UiLocale::EnUs) => {
            "Switch active connection to Quad9 security DNS (9.9.9.9 / 149.112.112.112)"
        }
        (DnsPreset::Google, UiLocale::EnUs) => {
            "Switch active connection to Google Public DNS (8.8.8.8 / 8.8.4.4)"
        }
        (DnsPreset::AliDns, UiLocale::EnUs) => {
            "Switch active connection to AliDNS (223.5.5.5 / 223.6.6.6)"
        }
    }
}

pub(super) fn interface_kind_label(kind: &str, locale: UiLocale) -> &'static str {
    match kind.trim().to_ascii_lowercase().as_str() {
        "ethernet" => tr(locale, "有线网卡", "Ethernet"),
        "wifi" => tr(locale, "无线网卡", "Wi-Fi"),
        "bridge" => tr(locale, "网桥", "Bridge"),
        "wireguard" | "vpn" | "tun" => tr(locale, "虚拟隧道", "Tunnel"),
        "dns" => tr(locale, "系统解析", "System DNS"),
        _ => tr(locale, "网络接口", "Interface"),
    }
}

pub(super) fn security_badge_str(sec: WifiSecurity, locale: UiLocale) -> &'static str {
    match (sec, locale) {
        (WifiSecurity::Open, UiLocale::ZhCn) => "开放网络",
        (WifiSecurity::Wep, UiLocale::ZhCn) => "基础加密",
        (WifiSecurity::Wpa2, UiLocale::ZhCn) => "个人加密",
        (WifiSecurity::Wpa3, UiLocale::ZhCn) => "增强加密",
        (WifiSecurity::Enterprise, UiLocale::ZhCn) => "企业认证",
        (WifiSecurity::Open, UiLocale::EnUs) => "Open",
        (WifiSecurity::Wep, UiLocale::EnUs) => "WEP",
        (WifiSecurity::Wpa2, UiLocale::EnUs) => "WPA2",
        (WifiSecurity::Wpa3, UiLocale::EnUs) => "WPA3-SAE",
        (WifiSecurity::Enterprise, UiLocale::EnUs) => "802.1X",
    }
}

fn rebuild_interface_list(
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

        let preferred_icon = match iface.kind.as_str() {
            "wifi" => "network-wireless-symbolic",
            "wireguard" | "vpn" | "tun" => "network-vpn-symbolic",
            _ => "network-wired-activated-symbolic",
        };
        let icon = safe_icon(Some(preferred_icon), "network-wired-activated-symbolic");
        icon.set_pixel_size(16);
        icon.add_css_class("nd-nav-icon");

        let info_col = gtk4::Box::new(gtk4::Orientation::Vertical, 3);
        info_col.set_hexpand(true);

        let top_line = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        let dev_lbl = gtk4::Label::new(Some(&iface.device));
        dev_lbl.add_css_class("nd-row-title");
        dev_lbl.add_css_class("nd-tabular");
        dev_lbl.add_css_class("nd-user-content");
        dev_lbl.set_halign(gtk4::Align::Start);
        if let Some(ref mac) = iface.mac {
            dev_lbl.set_tooltip_text(Some(mac));
        }

        let kind_badge = gtk4::Label::new(Some(interface_kind_label(&iface.kind, locale)));
        kind_badge.add_css_class("nd-badge");

        top_line.append(&dev_lbl);
        top_line.append(&kind_badge);

        if !iface.connection.is_empty() && iface.connection != iface.device {
            let conn_badge = gtk4::Label::new(Some(&iface.connection));
            conn_badge.add_css_class("nd-badge");
            conn_badge.add_css_class("nd-badge-accent");
            conn_badge.add_css_class("nd-user-content");
            configure_ellipsize(&conn_badge, 26);
            top_line.append(&conn_badge);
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
            let v4_val = gtk4::Label::new(Some(&iface.ipv4_addrs.join(", ")));
            v4_val.add_css_class("nd-caption");
            v4_val.add_css_class("nd-tabular");
            v4_val.add_css_class("nd-user-content");
            configure_ellipsize(&v4_val, 36);
            net_line.append(&v4_val);
        }

        if let Some(ref gw) = iface.gateway {
            let gw_key = gtk4::Label::new(Some(tr(locale, "网关：", "Gateway:")));
            gw_key.add_css_class("nd-caption");
            let gw_val = gtk4::Label::new(Some(gw));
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
            let dns_none = gtk4::Label::new(Some(tr(locale, "自动 / 未公布", "Auto / Unspecified")));
            dns_none.add_css_class("nd-caption");
            dns_line.append(&dns_none);
        } else {
            let dns_val = gtk4::Label::new(Some(&iface.dns_servers.join(", ")));
            dns_val.add_css_class("nd-caption");
            dns_val.add_css_class("nd-tabular");
            dns_val.add_css_class("nd-user-content");
            configure_ellipsize(&dns_val, 44);
            dns_line.append(&dns_val);
        }

        if let Some(first_v6) = iface.ipv6_addrs.first() {
            let v6_key = gtk4::Label::new(Some(v6_prefix));
            v6_key.add_css_class("nd-caption");
            let v6_val = gtk4::Label::new(Some(first_v6));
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
            let clean_ip = primary_ip
                .split('/')
                .next()
                .unwrap_or(primary_ip)
                .trim()
                .to_string();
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
                    UiLocale::ZhCn => format!("已复制 IPv4 地址：{clean_ip}"),
                    UiLocale::EnUs => format!("Copied IPv4 address: {clean_ip}"),
                });
            });
            row.append(&copy_btn);
        }

        container.append(&row);
    }
}

/// Remove all children in `list` after the first `keep` pinned rows (status + Wi-Fi radio).
fn clear_list_after(list: &gtk4::Box, keep: usize) {
    let mut cur = list.first_child();
    let mut idx = 0_usize;
    while let Some(child) = cur {
        let next = child.next_sibling();
        if idx >= keep {
            list.remove(&child);
        }
        idx += 1;
        cur = next;
    }
}

#[allow(clippy::too_many_arguments)]
fn rebuild_wifi_list(
    container: &gtk4::Box,
    aps: &[WifiAccessPoint],
    rt: &StudioRuntime,
    feedback_lbl: &gtk4::Label,
    coord: &DomainCoordinator,
    net_slot: &NetUiRendererWeakSlot,
    hooks: &NetSyncHooks,
    locale: UiLocale,
) {
    clear_list_after(container, 2);
    if aps.is_empty() {
        let empty = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
        empty.add_css_class("nd-row");
        let lbl = gtk4::Label::new(Some(tr(
            locale,
            "当前无可见 Wi-Fi 热点（正使用有线网络或无线开关已关闭）。",
            "No visible Wi-Fi networks (wired Ethernet active or Wi-Fi radio off).",
        )));
        lbl.add_css_class("nd-caption");
        lbl.set_xalign(0.0);
        lbl.set_single_line_mode(true);
        lbl.set_ellipsize(pango::EllipsizeMode::End);
        lbl.set_width_chars(1);
        lbl.set_hexpand(true);
        lbl.set_tooltip_text(Some(&lbl.text()));
        empty.append(&lbl);
        container.append(&empty);
        return;
    }

    const MAX_VISIBLE_APS: usize = 10;
    for ap in aps.iter().take(MAX_VISIBLE_APS) {
        let card = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
        card.add_css_class("nd-row");
        if ap.active {
            card.add_css_class("selected");
        }

        let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
        let sig_icon = gtk4::Image::from_icon_name(if ap.signal_percent >= 75 {
            "network-wireless-signal-excellent-symbolic"
        } else if ap.signal_percent >= 50 {
            "network-wireless-signal-good-symbolic"
        } else {
            "network-wireless-signal-ok-symbolic"
        });
        sig_icon.set_pixel_size(16);
        sig_icon.add_css_class("nd-nav-icon");

        // Preserve real Wi-Fi SSIDs verbatim and tag `.nd-user-content` so strict
        // single-language auditing permits real network names.
        let ssid_trimmed = ap.ssid.trim();
        let ssid_disp = if ssid_trimmed.is_empty() {
            tr(locale, "隐藏网络", "Hidden Network").to_string()
        } else {
            ssid_trimmed.to_string()
        };
        let ssid_lbl = gtk4::Label::new(Some(&ssid_disp));
        ssid_lbl.add_css_class("nd-row-title");
        if !ssid_trimmed.is_empty() {
            ssid_lbl.add_css_class("nd-user-content");
        }
        ssid_lbl.set_halign(gtk4::Align::Start);
        ssid_lbl.set_hexpand(true);
        configure_ellipsize(&ssid_lbl, 36);

        let band = if ap.frequency_mhz >= 5900 {
            "6GHz"
        } else if ap.frequency_mhz >= 4900 {
            "5GHz"
        } else {
            "2.4GHz"
        };
        let sig_badge = gtk4::Label::new(Some(&format!("{}% · {band}", ap.signal_percent)));
        sig_badge.add_css_class("nd-badge");
        sig_badge.add_css_class("nd-tabular");

        let sec_badge = gtk4::Label::new(Some(security_badge_str(ap.security, locale)));
        sec_badge.add_css_class("nd-badge");

        let action_btn = gtk4::Button::with_label(if ap.active {
            tr(locale, "断开", "Disconnect")
        } else {
            tr(locale, "连接", "Connect")
        });
        if ap.active {
            action_btn.add_css_class("nd-action-danger");
        } else {
            action_btn.add_css_class("nd-pill-btn");
        }
        if rt.read_only_mode {
            action_btn.set_sensitive(false);
            action_btn.set_tooltip_text(Some(tr(locale, "只读预览模式", "Read-only preview")));
        }
        set_pointer(&action_btn);

        row.append(&sig_icon);
        row.append(&ssid_lbl);
        row.append(&sig_badge);
        row.append(&sec_badge);
        row.append(&action_btn);
        card.append(&row);

        let pass_revealer = gtk4::Revealer::builder()
            .transition_type(gtk4::RevealerTransitionType::SlideDown)
            .reveal_child(false)
            .build();
        let pass_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
        let pass_entry = gtk4::PasswordEntry::builder()
            .placeholder_text(tr(
                locale,
                "输入 Wi-Fi 密码（已保存网络可留空直接确认）…",
                "Enter Wi-Fi passphrase (leave blank if already saved)...",
            ))
            .show_peek_icon(true)
            .hexpand(true)
            .build();
        pass_entry.update_property(&[gtk4::accessible::Property::Label(tr(
            locale,
            "Wi-Fi 连接密码",
            "Wi-Fi passphrase",
        ))]);
        let confirm_conn_btn = gtk4::Button::with_label(tr(locale, "确认连接", "Connect Now"));
        confirm_conn_btn.add_css_class("nd-action-primary");
        if rt.read_only_mode {
            confirm_conn_btn.set_sensitive(false);
            confirm_conn_btn.set_tooltip_text(Some(tr(locale, "只读预览模式", "Read-only preview")));
        }
        set_pointer(&confirm_conn_btn);
        {
            let btn_enter = confirm_conn_btn.clone();
            pass_entry.connect_activate(move |_| {
                if btn_enter.is_sensitive() {
                    btn_enter.emit_clicked();
                }
            });
        }
        pass_row.append(&pass_entry);
        pass_row.append(&confirm_conn_btn);
        pass_revealer.set_child(Some(&pass_row));
        card.append(&pass_revealer);

        let is_active = ap.active;
        let is_open = ap.security == WifiSecurity::Open;
        let ssid_owned = ap.ssid.clone();
        let ssid_title = ssid_disp.clone();
        let rt_c = rt.clone();
        let fb_c = feedback_lbl.clone();
        let rev_c = pass_revealer.clone();
        let entry_focus = pass_entry.clone();
        let coord_c = coord.clone();
        let slot_c = net_slot.clone();
        let hooks_c = hooks.clone();

        action_btn.connect_clicked(move |btn| {
            if is_active {
                if rt_c.read_only_mode {
                    return;
                }
                let heading = match locale {
                    UiLocale::ZhCn => format!("断开 Wi-Fi“{ssid_title}”？"),
                    UiLocale::EnUs => format!("Disconnect Wi-Fi \"{ssid_title}\"?"),
                };
                let btn_run = btn.clone();
                let rt_run = rt_c.clone();
                let fb_run = fb_c.clone();
                let coord_run = coord_c.clone();
                let slot_run = slot_c.clone();
                let hooks_run = hooks_c.clone();
                confirm_destructive(
                    Some(btn),
                    &heading,
                    tr(
                        locale,
                        "断开后当前通过该无线网络进行的连接可能会中断。是否继续？",
                        "Disconnecting may interrupt active transfers or SSH sessions. Continue?",
                    ),
                    tr(locale, "断开连接", "Disconnect"),
                    move || {
                        btn_run.set_sensitive(false);
                        let btn_done = btn_run.clone();
                        let fb_done = fb_run.clone();
                        let coord_done = coord_run.clone();
                        let slot_done = slot_run.clone();
                        let hooks_done = hooks_run.clone();
                        coord_run.spawn_scoped(
                            &rt_run,
                            async move {
                                let nm = NetworkManagerClient::connect_system()
                                    .await
                                    .map_err(|e| e.to_string())?;
                                nm.disconnect_wifi().await.map_err(|e| e.to_string())?;
                                fetch_nm_state_checked(&nm, true).await
                            },
                            move |res| {
                                btn_done.set_sensitive(true);
                                match res {
                                    Ok((st, aps)) => {
                                        let msg =
                                            tr(locale, "已断开无线连接。", "Disconnected Wi-Fi.");
                                        fb_done.set_text(msg);
                                        coord_done.toast(msg);
                                        if let Some(slot) = slot_done.upgrade()
                                            && let Some(ref f) = *slot.borrow()
                                        {
                                            f(Some(&st), &aps);
                                        }
                                        hooks_done.trigger_interfaces();
                                        hooks_done.trigger_profiles();
                                    }
                                    Err(err) => {
                                        let msg = match locale {
                                            UiLocale::ZhCn => format!("断开无线网络失败：{err}"),
                                            UiLocale::EnUs => {
                                                format!("Failed disconnecting Wi-Fi: {err}")
                                            }
                                        };
                                        fb_done.set_text(&msg);
                                        coord_done.toast(&msg);
                                    }
                                }
                            },
                        );
                    },
                );
            } else if is_open {
                if rt_c.read_only_mode {
                    return;
                }
                btn.set_sensitive(false);
                let target = ssid_owned.clone();
                let btn_done = btn.clone();
                let fb_done = fb_c.clone();
                let coord_done = coord_c.clone();
                let slot_done = slot_c.clone();
                let hooks_done = hooks_c.clone();
                coord_c.spawn_scoped(
                    &rt_c,
                    async move {
                        let nm = NetworkManagerClient::connect_system()
                            .await
                            .map_err(|e| e.to_string())?;
                        nm.connect_wifi(&target, None)
                            .await
                            .map_err(|e| e.to_string())?;
                        fetch_nm_state_checked(&nm, true).await
                    },
                    move |res| {
                        btn_done.set_sensitive(true);
                        match res {
                            Ok((st, aps)) => {
                                let msg = tr(locale, "已连接开放网络。", "Connected.");
                                fb_done.set_text(msg);
                                coord_done.toast(msg);
                                if let Some(slot) = slot_done.upgrade()
                                    && let Some(ref f) = *slot.borrow()
                                {
                                    f(Some(&st), &aps);
                                }
                                hooks_done.trigger_interfaces();
                                hooks_done.trigger_profiles();
                            }
                            Err(err) => {
                                let msg = match locale {
                                    UiLocale::ZhCn => format!("连接失败：{err}"),
                                    UiLocale::EnUs => format!("Connection failed: {err}"),
                                };
                                fb_done.set_text(&msg);
                                coord_done.toast(&msg);
                            }
                        }
                    },
                );
            } else {
                let will_reveal = !rev_c.reveals_child();
                rev_c.set_reveal_child(will_reveal);
                if will_reveal {
                    entry_focus.grab_focus();
                }
            }
        });

        let ssid_for_psk = ap.ssid.clone();
        let rt_psk = rt.clone();
        let fb_psk = feedback_lbl.clone();
        let entry_psk = pass_entry;
        let rev_psk = pass_revealer;
        let coord_psk = coord.clone();
        let slot_psk = net_slot.clone();
        let hooks_psk = hooks.clone();
        confirm_conn_btn.connect_clicked(move |btn| {
            if rt_psk.read_only_mode {
                return;
            }
            btn.set_sensitive(false);
            entry_psk.remove_css_class("error");
            let pwd = entry_psk.text().to_string();
            let pwd_opt = if pwd.trim().is_empty() {
                None
            } else {
                Some(pwd)
            };
            let target = ssid_for_psk.clone();
            let fb_done = fb_psk.clone();
            let entry_done = entry_psk.clone();
            let rev_done = rev_psk.clone();
            let btn_done = btn.clone();
            let coord_done = coord_psk.clone();
            let slot_done = slot_psk.clone();
            let hooks_done = hooks_psk.clone();
            fb_done.set_text(tr(
                locale,
                "正在验证并连接无线网络…",
                "Authenticating Wi-Fi...",
            ));
            coord_psk.spawn_scoped(
                &rt_psk,
                async move {
                    let nm = NetworkManagerClient::connect_system()
                        .await
                        .map_err(|e| e.to_string())?;
                    nm.connect_wifi(&target, pwd_opt.as_deref())
                        .await
                        .map_err(|e| e.to_string())?;
                    fetch_nm_state_checked(&nm, true).await
                },
                move |res| {
                    btn_done.set_sensitive(true);
                    match res {
                        Ok((st, aps)) => {
                            rev_done.set_reveal_child(false);
                            entry_done.remove_css_class("error");
                            let msg = tr(locale, "已成功激活无线连接。", "Wi-Fi connected.");
                            fb_done.set_text(msg);
                            coord_done.toast(msg);
                            if let Some(slot) = slot_done.upgrade()
                                && let Some(ref f) = *slot.borrow()
                            {
                                f(Some(&st), &aps);
                            }
                            hooks_done.trigger_interfaces();
                            hooks_done.trigger_profiles();
                        }
                        Err(err) => {
                            entry_done.add_css_class("error");
                            entry_done.grab_focus();
                            let msg = match locale {
                                UiLocale::ZhCn => format!("无线认证失败：{err}"),
                                UiLocale::EnUs => format!("Authentication failed: {err}"),
                            };
                            fb_done.set_text(&msg);
                            coord_done.toast(&msg);
                        }
                    }
                },
            );
        });

        container.append(&card);
    }

    if aps.len() > MAX_VISIBLE_APS {
        let extra = aps.len() - MAX_VISIBLE_APS;
        let more_lbl = gtk4::Label::new(Some(&match locale {
            UiLocale::ZhCn => format!("已按信号强度显示前 {MAX_VISIBLE_APS} 个热点，另有 {extra} 个较弱热点未展开。"),
            UiLocale::EnUs => format!("Showing strongest {MAX_VISIBLE_APS} networks (+{extra} more out of range/weaker)."),
        }));
        more_lbl.add_css_class("nd-caption");
        more_lbl.set_halign(gtk4::Align::Start);
        more_lbl.set_xalign(0.0);
        more_lbl.set_wrap(true);
        container.append(&more_lbl);
    }
}
