//! Domain 5 — Network, Bluetooth & Remote Access (`StudioTab::NetworkRemote`):
//!
//! - **What this file owns**:
//!   1. Card `"net-wifi"`: Wi-Fi radio switch, Ethernet/VPN telemetry, signal-sorted SSID scan &
//!      inline connect, active network interfaces, and quick DNS presets.
//!   2. Card `"net-bluetooth"`: Bluetooth adapter power, discovery scan, paired/discovered device
//!      cards (`org.bluez.Battery1`), plus a compact 1-line **BlueZ Experimental Battery Reporting**
//!      Polkit toggle (`set_bluez_experimental_via_polkit`) and quick jump to `"perf-wireless-battery"`.
//!   3. Card `"net-remote"`: Remote & Sharing (`probe_remote_and_security`: `SSH`, `Tailscale`,
//!      Wayland Remote Desktop Portal).
//! - **Explicitly does NOT touch**: Never invokes `pkexec` or modifies `/etc` in tests or
//!   `read_only_mode`; never runs blocking probes on the GTK main thread; never manages non-BlueZ
//!   wireless HID/`UPower`/`Razer` batteries (`wireless_battery.rs`).
//! - **Fault-isolation & safety boundaries**: Async D-Bus and Polkit operations run via
//!   `coord.spawn_scoped` / `spawn_on_main`; dynamic SSIDs, device names, and interfaces carry
//!   `"nyx-user-content"`; switches revert cleanly when Polkit or D-Bus operations fail/cancel.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use gtk4::prelude::*;
use selandia_design::tr;
use selandia_ipc::{StudioTab, UiLocale};
use selandia_sys::{
    BluetoothDeviceInfo, BluetoothSnapshot, BluezClient, DnsPreset, NetworkInterfaceSummary,
    NetworkManagerClient, NetworkStatus, RemoteSecurityReport, RemoteServiceKind, SystemOpsError,
    WifiAccessPoint, WifiSecurity, apply_nm_connection_dns, control_remote_service_via_polkit,
    detect_matching_dns_preset, is_remote_service_installed, primary_active_nm_connection,
    probe_bluez_experimental, probe_network_interfaces, probe_remote_and_security,
    restart_xdg_portal_user, select_display_interfaces, set_bluez_experimental_via_polkit,
    systemctl_is_active,
};

use super::performance_gaming::wireless_battery::bluez_experimental_status_copy;

use crate::domains::{
    BadgeKind, DomainCoordinator, build_domain_hero, build_section_card, clear_box_children,
    configure_ellipsize, confirm_destructive, create_domain_scroller, make_pill_button, safe_icon,
    set_badge_state, set_pill_active, set_pointer,
};
use crate::i18n_helpers::sanitize_external_device_label;
use crate::runtime::{StudioInitialData, StudioRuntime};

pub fn build_network_remote_domain(
    runtime: &StudioRuntime,
    initial: &StudioInitialData,
    coord: &DomainCoordinator,
) -> gtk4::ScrolledWindow {
    let (scroller, page) = create_domain_scroller();
    let loc = runtime.theme_state.borrow().locale;

    let init_net_summary = match initial.network_status {
        Some(ref st) if st.connected => tr(loc, "网络已连通", "Connected").to_string(),
        Some(_) => tr(loc, "未连接网络", "Disconnected").to_string(),
        None => tr(loc, "网络服务未连接", "NetworkManager Unavailable").to_string(),
    };

    let (hero, hero_badge) = build_domain_hero(
        tr(loc, "网络连接与远程协作", "CONNECTIVITY & REMOTE"),
        tr(loc, "网络与远程", "Network & Remote"),
        tr(
            loc,
            "管理以太网与 Wi-Fi 无线网络、VPN 隧道、蓝牙外设电量以及 SSH、Tailscale 与屏幕共享状态。",
            "Manage Wi-Fi and Ethernet connections, VPN tunnels, Bluetooth peripherals, SSH, Tailscale, and remote desktop portals.",
        ),
        &init_net_summary,
    );
    if initial.network_status.is_none() {
        set_badge_state(&hero_badge, BadgeKind::Warn, &init_net_summary);
    } else if initial.network_status.as_ref().is_some_and(|s| s.connected) {
        set_badge_state(&hero_badge, BadgeKind::Ok, &init_net_summary);
    }
    page.append(&hero);

    let suppress_nm_switch = Rc::new(Cell::new(false));
    let suppress_bt_switch = Rc::new(Cell::new(false));

    // ========================================================================
    // Card 1: Wi-Fi Radio, Active Link, VPN & Signal-Sorted SSIDs
    // ========================================================================
    let (net_card, net_actions, net_body) = build_section_card(
        tr(loc, "无线网络与有线连接", "Wi-Fi & Wired Connections"),
        Some(tr(
            loc,
            "控制 Wi-Fi 开关、扫描周围热点并查看有线链路及 VPN 隧道连接状态。",
            "Control Wi-Fi radio, scan nearby wireless networks, and inspect wired and VPN status.",
        )),
    );
    coord.register_card("net-wifi", &scroller, &net_card);

    let wifi_init_on = initial
        .network_status
        .as_ref()
        .is_some_and(|s| s.wifi_enabled);
    let wifi_switch_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    let wifi_sw_lbl = gtk4::Label::new(Some(tr(loc, "Wi-Fi 开关", "Wi-Fi Radio")));
    wifi_sw_lbl.add_css_class("nyx-caption");
    let wifi_switch = gtk4::Switch::builder()
        .active(wifi_init_on)
        .sensitive(initial.network_status.is_some() && !runtime.read_only_mode)
        .valign(gtk4::Align::Center)
        .build();
    wifi_switch.update_relation(&[gtk4::accessible::Relation::LabelledBy(&[wifi_sw_lbl.upcast_ref()])]);
    if runtime.read_only_mode {
        wifi_switch.set_tooltip_text(Some(tr(loc, "只读预览模式", "Read-only preview")));
    } else {
        wifi_switch.set_tooltip_text(Some(tr(loc, "启用或关闭 Wi-Fi 无线开关", "Toggle Wi-Fi radio power")));
    }
    set_pointer(&wifi_switch);

    let scan_wifi_btn = gtk4::Button::with_label(tr(loc, "扫描热点", "Scan Wi-Fi"));
    scan_wifi_btn.add_css_class("nyx-pill-btn");
    set_pointer(&scan_wifi_btn);

    let disconnect_wifi_btn = gtk4::Button::with_label(tr(loc, "断开无线", "Disconnect"));
    disconnect_wifi_btn.add_css_class("nyx-action-danger");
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

    wifi_switch_box.append(&wifi_sw_lbl);
    wifi_switch_box.append(&wifi_switch);
    net_actions.append(&wifi_switch_box);
    net_actions.append(&scan_wifi_btn);
    net_actions.append(&disconnect_wifi_btn);

    let telemetry_strip = gtk4::Box::new(gtk4::Orientation::Horizontal, 12);
    telemetry_strip.add_css_class("nyx-subcard");

    let net_icon = safe_icon(
        Some("network-wired-activated-symbolic"),
        "network-wireless-symbolic",
    );
    let net_meta_col = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
    net_meta_col.set_hexpand(true);

    let net_primary_lbl = gtk4::Label::new(None);
    net_primary_lbl.add_css_class("nyx-nav-title");
    net_primary_lbl.set_halign(gtk4::Align::Start);

    let net_sub_lbl = gtk4::Label::new(None);
    net_sub_lbl.add_css_class("nyx-caption");
    net_sub_lbl.add_css_class("nyx-tabular");
    net_sub_lbl.set_halign(gtk4::Align::Start);

    net_meta_col.append(&net_primary_lbl);
    net_meta_col.append(&net_sub_lbl);

    let vpn_badge = gtk4::Label::new(Some(tr(loc, "VPN：待命", "VPN: Standby")));
    vpn_badge.add_css_class("nyx-badge");

    telemetry_strip.append(&net_icon);
    telemetry_strip.append(&net_meta_col);
    telemetry_strip.append(&vpn_badge);
    net_body.append(&telemetry_strip);

    let ssid_list_box = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    net_body.append(&ssid_list_box);

    let net_feedback_lbl = gtk4::Label::new(Some(tr(
        loc,
        "点击任意无线热点可直接连接已保存网络或输入密码认证。",
        "Select any wireless network to activate a saved profile or enter a passphrase.",
    )));
    net_feedback_lbl.add_css_class("nyx-caption");
    net_feedback_lbl.set_halign(gtk4::Align::Start);
    configure_ellipsize(&net_feedback_lbl, 92);
    net_body.append(&net_feedback_lbl);

    let iface_sep = gtk4::Separator::new(gtk4::Orientation::Horizontal);
    iface_sep.set_margin_top(4);
    iface_sep.set_margin_bottom(2);
    net_body.append(&iface_sep);

    let iface_hdr_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let iface_hdr_col = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
    iface_hdr_col.set_hexpand(true);

    let iface_hdr_title = gtk4::Label::new(Some(tr(
        loc,
        "活跃网络接口与 DNS 控制",
        "Active Interfaces & Quick DNS",
    )));
    iface_hdr_title.add_css_class("nyx-nav-title");
    iface_hdr_title.set_halign(gtk4::Align::Start);

    let target_conn_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    let target_conn_prefix = gtk4::Label::new(Some(tr(loc, "当前配置：", "Active Profile:")));
    target_conn_prefix.add_css_class("nyx-caption");
    let target_conn_lbl = gtk4::Label::new(Some(tr(loc, "正在探测…", "Probing…")));
    target_conn_lbl.add_css_class("nyx-caption");
    target_conn_lbl.add_css_class("nyx-tabular");
    target_conn_lbl.set_halign(gtk4::Align::Start);
    configure_ellipsize(&target_conn_lbl, 42);
    target_conn_row.append(&target_conn_prefix);
    target_conn_row.append(&target_conn_lbl);

    iface_hdr_col.append(&iface_hdr_title);
    iface_hdr_col.append(&target_conn_row);

    let refresh_ifaces_tip = tr(loc, "刷新活跃网络接口与 DNS 状态", "Refresh interfaces and DNS state");
    let refresh_ifaces_btn = gtk4::Button::from_icon_name("view-refresh-symbolic");
    refresh_ifaces_btn.add_css_class("nyx-icon-btn");
    refresh_ifaces_btn.set_valign(gtk4::Align::Center);
    refresh_ifaces_btn.set_tooltip_text(Some(refresh_ifaces_tip));
    refresh_ifaces_btn.update_property(&[gtk4::accessible::Property::Label(refresh_ifaces_tip)]);
    set_pointer(&refresh_ifaces_btn);

    iface_hdr_row.append(&iface_hdr_col);
    iface_hdr_row.append(&refresh_ifaces_btn);
    net_body.append(&iface_hdr_row);

    let iface_list_box = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    {
        let loading_card = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
        loading_card.add_css_class("nyx-subcard");
        let loading_lbl = gtk4::Label::new(Some(tr(
            loc,
            "正在探测活跃网络接口、网关与 DNS 配置…",
            "Inspecting active network interfaces, gateways, and DNS servers...",
        )));
        loading_lbl.add_css_class("nyx-caption");
        loading_lbl.set_xalign(0.0);
        loading_lbl.set_wrap(true);
        loading_card.append(&loading_lbl);
        iface_list_box.append(&loading_card);
    }
    net_body.append(&iface_list_box);

    let dns_section_lbl = gtk4::Label::new(Some(tr(loc, "一键 DNS 解析切换", "Quick DNS Presets")));
    dns_section_lbl.add_css_class("nyx-caption");
    dns_section_lbl.set_halign(gtk4::Align::Start);
    net_body.append(&dns_section_lbl);

    let dns_pills_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    let mut dns_buttons: Vec<(DnsPreset, gtk4::Button)> = Vec::with_capacity(DnsPreset::ALL.len());
    for preset in DnsPreset::ALL {
        let btn = make_pill_button(dns_preset_button_label(preset, loc), false);
        btn.set_sensitive(false);
        btn.set_tooltip_text(Some(if runtime.read_only_mode {
            tr(loc, "只读预览模式", "Read-only preview")
        } else {
            dns_preset_tooltip(preset, loc)
        }));
        dns_pills_row.append(&btn);
        dns_buttons.push((preset, btn));
    }
    net_body.append(&dns_pills_row);

    let dns_feedback_lbl = gtk4::Label::new(Some(tr(
        loc,
        "选择上方预设即可更新当前活跃连接的 DNS 解析服务器。",
        "Select a preset above to update DNS servers on the active NetworkManager connection.",
    )));
    dns_feedback_lbl.add_css_class("nyx-caption");
    dns_feedback_lbl.set_halign(gtk4::Align::Start);
    configure_ellipsize(&dns_feedback_lbl, 92);
    net_body.append(&dns_feedback_lbl);

    page.append(&net_card);

    // ========================================================================
    // Card 2: Bluetooth Adapter & Paired Peripherals
    // ========================================================================
    let (bt_card, bt_actions, bt_body) = build_section_card(
        tr(loc, "蓝牙设备与电量", "Bluetooth Devices & Battery"),
        Some(tr(
            loc,
            "控制蓝牙适配器电源、搜索周边设备并查看已连接无线外设的实时电量。",
            "Toggle Bluetooth adapter power, discover nearby peripherals, and view wireless battery levels.",
        )),
    );
    coord.register_card("net-bluetooth", &scroller, &bt_card);

    let bt_has_adapter = initial.bluetooth.adapter.is_some();
    let bt_init_on = initial
        .bluetooth
        .adapter
        .as_ref()
        .is_some_and(|a| a.powered);
    let bt_adapter_badge = gtk4::Label::new(Some(tr(loc, "蓝牙适配器", "Bluetooth Adapter")));
    bt_adapter_badge.add_css_class("nyx-badge");

    let bt_sw_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    let bt_sw_lbl = gtk4::Label::new(Some(tr(loc, "蓝牙开关", "Bluetooth")));
    bt_sw_lbl.add_css_class("nyx-caption");
    let bt_switch = gtk4::Switch::builder()
        .active(bt_init_on)
        .sensitive(bt_has_adapter && !runtime.read_only_mode)
        .valign(gtk4::Align::Center)
        .build();
    bt_switch.update_relation(&[gtk4::accessible::Relation::LabelledBy(&[bt_sw_lbl.upcast_ref()])]);
    if runtime.read_only_mode {
        bt_switch.set_tooltip_text(Some(tr(loc, "只读预览模式", "Read-only preview")));
    } else {
        bt_switch.set_tooltip_text(Some(tr(loc, "开关蓝牙适配器电源", "Toggle Bluetooth adapter power")));
    }
    set_pointer(&bt_switch);
    bt_sw_box.append(&bt_sw_lbl);
    bt_sw_box.append(&bt_switch);

    let bt_scan_btn = gtk4::ToggleButton::with_label(tr(loc, "搜索外设", "Scan Devices"));
    bt_scan_btn.add_css_class("nyx-pill-btn");
    bt_scan_btn.set_active(
        initial
            .bluetooth
            .adapter
            .as_ref()
            .is_some_and(|a| a.discovering),
    );
    bt_scan_btn.set_sensitive(bt_init_on && !runtime.read_only_mode);
    bt_scan_btn.set_tooltip_text(Some(tr(
        loc,
        "开启或停止周边蓝牙外设广播扫描",
        "Start or stop Bluetooth peripheral discovery scan",
    )));
    set_pointer(&bt_scan_btn);

    bt_actions.append(&bt_adapter_badge);
    bt_actions.append(&bt_sw_box);
    bt_actions.append(&bt_scan_btn);

    // Compact 1-line BlueZ Experimental battery reporting toggle + jump to Wireless Battery Hub
    let bluez_exp_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    bluez_exp_row.add_css_class("nyx-subcard");
    let bluez_exp_icon = safe_icon(Some("battery-good-symbolic"), "network-bluetooth-symbolic");
    let bluez_exp_lbl = gtk4::Label::new(Some(tr(
        loc,
        "蓝牙电量报告 (BlueZ 实验协议)",
        "Bluetooth Battery Reporting (BlueZ Experimental)",
    )));
    bluez_exp_lbl.add_css_class("nyx-nav-title");
    bluez_exp_lbl.set_halign(gtk4::Align::Start);
    bluez_exp_lbl.set_hexpand(true);
    configure_ellipsize(&bluez_exp_lbl, 44);

    let bluez_exp_badge = gtk4::Label::new(Some(tr(loc, "探测中…", "Probing...")));
    bluez_exp_badge.add_css_class("nyx-badge");
    bluez_exp_badge.set_valign(gtk4::Align::Center);

    let bluez_exp_switch = gtk4::Switch::builder()
        .active(false)
        .sensitive(false)
        .visible(false)
        .valign(gtk4::Align::Center)
        .build();
    bluez_exp_switch.update_relation(&[gtk4::accessible::Relation::LabelledBy(&[
        bluez_exp_lbl.upcast_ref(),
    ])]);
    set_pointer(&bluez_exp_switch);

    let wireless_hub_btn = make_pill_button(tr(loc, "无线电量中心", "Battery Hub"), false);
    wireless_hub_btn.set_valign(gtk4::Align::Center);
    wireless_hub_btn.set_tooltip_text(Some(tr(
        loc,
        "前往性能与硬件工作台查看全部无线外设电量",
        "Open Wireless Device Batteries in Performance & Hardware",
    )));
    {
        let coord_jump = coord.clone();
        wireless_hub_btn.connect_clicked(move |_| {
            coord_jump.navigate_to(StudioTab::PerformanceGaming, "perf-wireless-battery");
        });
    }

    bluez_exp_row.append(&bluez_exp_icon);
    bluez_exp_row.append(&bluez_exp_lbl);
    bluez_exp_row.append(&bluez_exp_badge);
    bluez_exp_row.append(&bluez_exp_switch);
    bluez_exp_row.append(&wireless_hub_btn);
    bt_body.append(&bluez_exp_row);

    let bt_devices_box = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    bt_body.append(&bt_devices_box);
    page.append(&bt_card);

    // ========================================================================
    // Card 3: Remote Access & Screen Sharing (`SSH`, `Tailscale`, `XDG Portal`)
    // ========================================================================
    let (rem_card, rem_actions, rem_body) = build_section_card(
        tr(loc, "远程访问与屏幕共享", "Remote Access & Screen Sharing"),
        Some(tr(
            loc,
            "检视 SSH 服务与密钥代理、Tailscale 虚拟组网以及 Wayland 远程桌面共享门户运行状态。",
            "Inspect SSH daemon and key agent, Tailscale mesh networking, and Wayland remote desktop portal status.",
        )),
    );
    coord.register_card("net-remote", &scroller, &rem_card);

    let refresh_rem_btn = gtk4::Button::with_label(tr(loc, "刷新状态", "Refresh"));
    refresh_rem_btn.add_css_class("nyx-pill-btn");
    set_pointer(&refresh_rem_btn);
    rem_actions.append(&refresh_rem_btn);

    let rem_cards_box = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    rem_body.append(&rem_cards_box);
    page.append(&rem_card);

    let init_sshd_installed = is_remote_service_installed(RemoteServiceKind::Sshd);
    populate_remote_cards(
        &rem_cards_box,
        &initial.remote_security,
        init_sshd_installed,
        None,
        runtime,
        coord,
        loc,
    );
    {
        let rt_init = runtime.clone();
        let coord_init = coord.clone();
        let box_init = rem_cards_box.clone();
        coord.spawn_scoped(
            &rt_init.clone(),
            probe_remote_panel_state(),
            move |(rep, sshd_inst, portal_ok)| {
                populate_remote_cards(
                    &box_init,
                    &rep,
                    sshd_inst,
                    Some(portal_ok),
                    &rt_init,
                    &coord_init,
                    loc,
                );
            },
        );
    }

    {
        let rt = runtime.clone();
        let box_c = rem_cards_box;
        let coord_c = coord.clone();
        refresh_rem_btn.connect_clicked(move |btn| {
            btn.set_sensitive(false);
            let btn_done = btn.clone();
            let box_done = box_c.clone();
            let rt_done = rt.clone();
            let coord_done = coord_c.clone();
            coord_c.spawn_scoped(
                &rt,
                probe_remote_panel_state(),
                move |(rep, sshd_inst, portal_ok)| {
                    btn_done.set_sensitive(true);
                    populate_remote_cards(
                        &box_done,
                        &rep,
                        sshd_inst,
                        Some(portal_ok),
                        &rt_done,
                        &coord_done,
                        loc,
                    );
                },
            );
        });
    }

    // Active interface & DNS inspector state + async loader
    type InterfaceUiRenderer = Rc<dyn Fn(&[NetworkInterfaceSummary])>;
    let active_nm_conn: Rc<RefCell<Option<String>>> = Rc::new(RefCell::new(None));
    let dns_busy = Rc::new(Cell::new(false));
    let dns_buttons_rc = Rc::new(dns_buttons);
    let render_interfaces_ui: InterfaceUiRenderer = {
        let list_box = iface_list_box;
        let conn_lbl = target_conn_lbl;
        let conn_slot = Rc::clone(&active_nm_conn);
        let busy_flag = Rc::clone(&dns_busy);
        let btns = Rc::clone(&dns_buttons_rc);
        let coord_c = coord.clone();
        let read_only = runtime.read_only_mode;
        Rc::new(move |ifaces| {
            rebuild_interface_list(&list_box, ifaces, &coord_c, loc);
            let primary = primary_active_nm_connection(ifaces);
            *conn_slot.borrow_mut() = primary.map(|i| i.connection.clone());

            if let Some(p) = primary {
                conn_lbl.add_css_class("nyx-user-content");
                conn_lbl.set_text(&p.connection);
            } else {
                conn_lbl.remove_css_class("nyx-user-content");
                conn_lbl.set_text(tr(
                    loc,
                    "未检测到活跃网络配置（仅只读展示）",
                    "No active NetworkManager profile",
                ));
            }

            let matched_preset = primary.and_then(|p| {
                detect_matching_dns_preset(&p.dns_servers).or_else(|| {
                    let is_router_dhcp = p.gateway.is_some()
                        && p.dns_servers.first() == p.gateway.as_ref();
                    is_router_dhcp.then_some(DnsPreset::AutomaticDhcp)
                })
            });

            let can_modify = !read_only && primary.is_some() && !busy_flag.get();
            for (preset, btn) in btns.iter() {
                set_pill_active(btn, matched_preset == Some(*preset));
                btn.set_sensitive(can_modify);
                if read_only {
                    btn.set_tooltip_text(Some(tr(loc, "只读预览模式", "Read-only preview")));
                } else if primary.is_none() {
                    btn.set_tooltip_text(Some(tr(
                        loc,
                        "当前无活跃网络连接可修改 DNS",
                        "No active NetworkManager connection available",
                    )));
                } else {
                    btn.set_tooltip_text(Some(dns_preset_tooltip(*preset, loc)));
                }
            }
        })
    };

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

    refresh_interfaces();
    {
        let rf = Rc::clone(&refresh_interfaces);
        refresh_ifaces_btn.connect_clicked(move |_| rf());
    }

    for &(preset, ref btn) in dns_buttons_rc.iter() {
        let rt_d = runtime.clone();
        let coord_d = coord.clone();
        let conn_d = Rc::clone(&active_nm_conn);
        let busy_d = Rc::clone(&dns_busy);
        let btns_d = Rc::clone(&dns_buttons_rc);
        let render_d = Rc::clone(&render_interfaces_ui);
        let fb_d = dns_feedback_lbl.clone();
        btn.connect_clicked(move |clicked_btn| {
            if rt_d.read_only_mode || busy_d.get() {
                return;
            }
            let Some(conn_name) = conn_d.borrow().clone() else {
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
            let btns_bg = Rc::clone(&btns_d);
            let render_bg = Rc::clone(&render_d);
            let fb_bg = fb_d.clone();

            confirm_destructive(Some(clicked_btn), heading, &body, accept, move || {
                busy_bg.set(true);
                for (_, b) in btns_bg.iter() {
                    b.set_sensitive(false);
                }
                fb_bg.set_text(tr(
                    loc,
                    "正在应用 DNS 预设并刷新网络连接…",
                    "Applying DNS preset and reactivating connection...",
                ));

                let conn_run = conn_name.clone();
                let busy_done = Rc::clone(&busy_bg);
                let btns_done = Rc::clone(&btns_bg);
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
                                render_done(&ifaces);
                                let msg = tr(
                                    loc,
                                    "DNS 预设已应用并刷新网络连接。",
                                    "DNS preset applied and connection refreshed.",
                                );
                                fb_done.set_text(msg);
                                coord_done.toast(msg);
                            }
                            Err(SystemOpsError::PermissionDenied(_)) => {
                                for (_, b) in btns_done.iter() {
                                    b.set_sensitive(true);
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
                                for (_, b) in btns_done.iter() {
                                    b.set_sensitive(true);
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
            });
        });
    }

    // UI populators for NetworkManager & BlueZ
    type NetUiRenderer = Rc<dyn Fn(Option<&NetworkStatus>, &[WifiAccessPoint])>;
    let render_net_slot: Rc<RefCell<Option<NetUiRenderer>>> = Rc::new(RefCell::new(None));
    let render_net_ui: NetUiRenderer = {
        let rt = runtime.clone();
        let coord_c = coord.clone();
        let hero_badge = hero_badge;
        let net_primary_lbl = net_primary_lbl;
        let net_sub_lbl = net_sub_lbl;
        let vpn_badge = vpn_badge;
        let wifi_switch = wifi_switch.clone();
        let disconnect_btn = disconnect_wifi_btn.clone();
        let suppress_nm = Rc::clone(&suppress_nm_switch);
        let ssid_list_box = ssid_list_box;
        let feedback_lbl = net_feedback_lbl.clone();
        let net_slot = Rc::clone(&render_net_slot);
        let refresh_if = Rc::clone(&refresh_interfaces);

        Rc::new(move |status_opt, aps| {
            if let Some(st) = status_opt {
                suppress_nm.set(true);
                wifi_switch.set_sensitive(!rt.read_only_mode);
                wifi_switch.set_active(st.wifi_enabled);
                suppress_nm.set(false);
                disconnect_btn.set_sensitive(!rt.read_only_mode && st.connected && st.wifi_enabled);

                if st.connected {
                    net_primary_lbl.set_text(tr(
                        loc,
                        "主干互联网连接正常",
                        "Internet Connection Active",
                    ));
                    set_badge_state(&hero_badge, BadgeKind::Ok, tr(loc, "网络已连通", "Connected"));
                } else {
                    net_primary_lbl.set_text(tr(loc, "当前未连接网络", "Network Disconnected"));
                    set_badge_state(&hero_badge, BadgeKind::Warn, tr(loc, "离线", "Offline"));
                }

                net_sub_lbl.set_text(&match loc {
                    UiLocale::ZhCn => format!(
                        "无线硬件：{} · 可见热点：{} 个",
                        if st.wifi_hardware_enabled { "已就绪" } else { "硬件锁定" },
                        aps.len()
                    ),
                    UiLocale::EnUs => format!(
                        "Wi-Fi Hardware: {} · Visible Networks: {}",
                        if st.wifi_hardware_enabled { "Ready" } else { "Blocked" },
                        aps.len()
                    ),
                });

                if st.vpn_active {
                    set_badge_state(&vpn_badge, BadgeKind::Ok, tr(loc, "VPN：已连接", "VPN: Active"));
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
                &net_slot,
                &refresh_if,
                loc,
            );
        })
    };
    *render_net_slot.borrow_mut() = Some(Rc::clone(&render_net_ui));

    type BtUiRenderer = Rc<dyn Fn(&BluetoothSnapshot)>;
    let render_bt_slot: Rc<RefCell<Option<BtUiRenderer>>> = Rc::new(RefCell::new(None));
    let render_bt_ui: BtUiRenderer = {
        let rt = runtime.clone();
        let coord_c = coord.clone();
        let bt_badge = bt_adapter_badge;
        let bt_sw = bt_switch.clone();
        let bt_scan = bt_scan_btn.clone();
        let suppress_bt = Rc::clone(&suppress_bt_switch);
        let devs_box = bt_devices_box;
        let bt_slot = Rc::clone(&render_bt_slot);

        Rc::new(move |snap| {
            suppress_bt.set(true);
            let adapter_powered = snap.adapter.as_ref().is_some_and(|a| a.powered);
            if let Some(ref ad) = snap.adapter {
                if ad.powered {
                    set_badge_state(
                        &bt_badge,
                        BadgeKind::Ok,
                        tr(loc, "蓝牙适配器已就绪", "Adapter Powered On"),
                    );
                } else {
                    set_badge_state(
                        &bt_badge,
                        BadgeKind::Neutral,
                        tr(loc, "蓝牙适配器已关闭", "Adapter Off"),
                    );
                }
                bt_badge.set_tooltip_text(Some(&ad.address));
                bt_sw.set_sensitive(!rt.read_only_mode);
                bt_sw.set_active(ad.powered);
                bt_scan.set_sensitive(ad.powered && !rt.read_only_mode);
                bt_scan.set_active(ad.discovering);
            } else {
                set_badge_state(
                    &bt_badge,
                    BadgeKind::Warn,
                    tr(loc, "未检测到蓝牙硬件", "No Adapter"),
                );
                bt_badge.set_tooltip_text(None);
                bt_sw.set_sensitive(false);
                bt_sw.set_active(false);
                bt_scan.set_sensitive(false);
                bt_scan.set_active(false);
            }
            suppress_bt.set(false);
            rebuild_bt_devices(
                &devs_box,
                &snap.devices,
                adapter_powered,
                &rt,
                &bt_badge,
                &coord_c,
                &bt_slot,
                loc,
            );
        })
    };
    *render_bt_slot.borrow_mut() = Some(Rc::clone(&render_bt_ui));

    render_net_ui(initial.network_status.as_ref(), &initial.wifi_aps);
    render_bt_ui(&initial.bluetooth);

    // Hydrate & wire BlueZ Experimental battery reporting row
    let syncing_bluez_exp = Rc::new(Cell::new(false));
    let busy_bluez_exp = Rc::new(Cell::new(false));
    let apply_bluez_exp_ui: Rc<dyn Fn(Option<bool>)> = {
        let rt_c = runtime.clone();
        let badge_c = bluez_exp_badge.clone();
        let sw_c = bluez_exp_switch.clone();
        let sync_c = Rc::clone(&syncing_bluez_exp);
        let busy_c = Rc::clone(&busy_bluez_exp);
        Rc::new(move |state: Option<bool>| {
            let (kind, txt, tip) = bluez_experimental_status_copy(state, loc);
            set_badge_state(&badge_c, kind, txt);
            badge_c.set_tooltip_text(Some(tip));

            sync_c.set(true);
            let on = state == Some(true);
            sw_c.set_active(on);
            sw_c.set_state(on);
            sync_c.set(false);

            sw_c.set_visible(state.is_some());
            sw_c.set_sensitive(!rt_c.read_only_mode && state.is_some() && !busy_c.get());
            if rt_c.read_only_mode {
                sw_c.set_tooltip_text(Some(tr(loc, "只读预览模式", "Read-only preview")));
            } else {
                sw_c.set_tooltip_text(Some(tip));
            }
        })
    };
    {
        let apply_init = Rc::clone(&apply_bluez_exp_ui);
        coord.spawn_scoped(
            runtime,
            async move {
                tokio::task::spawn_blocking(probe_bluez_experimental)
                    .await
                    .ok()
                    .flatten()
            },
            move |state| apply_init(state),
        );
    }
    {
        let rt_run = runtime.clone();
        let coord_run = coord.clone();
        let sync_c = Rc::clone(&syncing_bluez_exp);
        let busy_c = Rc::clone(&busy_bluez_exp);
        let apply_c = Rc::clone(&apply_bluez_exp_ui);
        let bt_slot_c = Rc::clone(&render_bt_slot);

        bluez_exp_switch.connect_state_set(move |sw, desired| {
            if sync_c.get() {
                return glib::Propagation::Proceed;
            }
            if rt_run.read_only_mode || busy_c.get() {
                return glib::Propagation::Stop;
            }
            busy_c.set(true);
            sw.set_sensitive(false);

            let sync_done = Rc::clone(&sync_c);
            let busy_done = Rc::clone(&busy_c);
            let coord_done = coord_run.clone();
            let apply_done = Rc::clone(&apply_c);
            let bt_slot_done = Rc::clone(&bt_slot_c);
            let sw_done = sw.clone();

            coord_run.spawn_scoped(
                &rt_run,
                async move {
                    let op_res = tokio::task::spawn_blocking(move || {
                        set_bluez_experimental_via_polkit(desired)
                    })
                    .await
                    .map_err(|e| SystemOpsError::CommandFailed(e.to_string()))
                    .and_then(|r| r);

                    let fresh_exp = tokio::task::spawn_blocking(probe_bluez_experimental)
                        .await
                        .ok()
                        .flatten();
                    let fresh_bt = if op_res.is_ok() {
                        tokio::time::sleep(Duration::from_millis(250)).await;
                        match BluezClient::connect_system().await {
                            Ok(bz) => bz.snapshot().await.ok(),
                            Err(_) => None,
                        }
                    } else {
                        None
                    };
                    (op_res, fresh_exp, fresh_bt)
                },
                move |(op_res, fresh_exp, fresh_bt)| {
                    busy_done.set(false);
                    match op_res {
                        Ok(()) => {
                            let msg = if desired {
                                tr(
                                    loc,
                                    "已开启蓝牙电量报告 (BlueZ 实验协议) 并重启蓝牙服务。",
                                    "Enabled Bluetooth battery reporting (BlueZ Experimental).",
                                )
                            } else {
                                tr(
                                    loc,
                                    "已关闭蓝牙电量报告 (BlueZ 实验协议)。",
                                    "Disabled Bluetooth battery reporting (BlueZ Experimental).",
                                )
                            };
                            coord_done.toast(msg);
                        }
                        Err(SystemOpsError::PermissionDenied(_)) => {
                            sync_done.set(true);
                            sw_done.set_active(!desired);
                            sw_done.set_state(!desired);
                            sync_done.set(false);
                            coord_done.toast(tr(
                                loc,
                                "已取消 Polkit 授权，蓝牙电量配置未变更。",
                                "Polkit authentication cancelled; BlueZ setting unchanged.",
                            ));
                        }
                        Err(err) => {
                            sync_done.set(true);
                            sw_done.set_active(!desired);
                            sw_done.set_state(!desired);
                            sync_done.set(false);
                            let msg = match loc {
                                UiLocale::ZhCn => format!("更新蓝牙电量协议失败：{err}"),
                                UiLocale::EnUs => {
                                    format!("Failed updating BlueZ experimental setting: {err}")
                                }
                            };
                            coord_done.toast(&msg);
                        }
                    }
                    apply_done(fresh_exp);
                    if let Some(bt_snap) = fresh_bt
                        && let Some(ref render_bt) = *bt_slot_done.borrow()
                    {
                        render_bt(&bt_snap);
                    }
                },
            );
            glib::Propagation::Stop
        });
    }

    // Wire Wi-Fi & Bluetooth switches
    {
        let rt = runtime.clone();
        let sup = Rc::clone(&suppress_nm_switch);
        let render_n = Rc::clone(&render_net_ui);
        let refresh_if = Rc::clone(&refresh_interfaces);
        let coord_c = coord.clone();
        wifi_switch.connect_state_set(move |sw, enabled| {
            if sup.get() || rt.read_only_mode {
                return glib::Propagation::Proceed;
            }
            sw.set_sensitive(false);
            let sw_done = sw.clone();
            let sup_done = Rc::clone(&sup);
            let render_done = Rc::clone(&render_n);
            let refresh_done = Rc::clone(&refresh_if);
            let coord_done = coord_c.clone();
            rt.spawn_on_main(
                async move {
                    let nm = NetworkManagerClient::connect_system()
                        .await
                        .map_err(|e| e.to_string())?;
                    nm.set_wifi_enabled(enabled)
                        .await
                        .map_err(|e| e.to_string())?;
                    tokio::time::sleep(Duration::from_millis(250)).await;
                    let st = nm.status().await.ok();
                    let aps = if enabled {
                        nm.list_access_points().await.unwrap_or_default()
                    } else {
                        Vec::new()
                    };
                    Ok::<_, String>((st, aps))
                },
                move |res| {
                    sw_done.set_sensitive(true);
                    match res {
                        Ok((st, aps)) => {
                            render_done(st.as_ref(), &aps);
                            refresh_done();
                        }
                        Err(err) => {
                            sup_done.set(true);
                            sw_done.set_active(!enabled);
                            sup_done.set(false);
                            coord_done.toast(&match loc {
                                UiLocale::ZhCn => format!("切换 Wi-Fi 开关失败：{err}"),
                                UiLocale::EnUs => format!("Failed toggling Wi-Fi radio: {err}"),
                            });
                        }
                    }
                },
            );
            glib::Propagation::Proceed
        });
    }
    {
        let rt = runtime.clone();
        let render_n = Rc::clone(&render_net_ui);
        let refresh_if = Rc::clone(&refresh_interfaces);
        let fb_lbl = net_feedback_lbl.clone();
        let coord_c = coord.clone();
        scan_wifi_btn.connect_clicked(move |btn| {
            btn.set_sensitive(false);
            fb_lbl.set_text(tr(loc, "正在扫描周边无线热点…", "Scanning wireless channels..."));
            let read_only = rt.read_only_mode;
            let render_done = Rc::clone(&render_n);
            let refresh_done = Rc::clone(&refresh_if);
            let fb_done = fb_lbl.clone();
            let btn_done = btn.clone();
            let coord_done = coord_c.clone();
            rt.spawn_on_main(
                async move {
                    let nm = NetworkManagerClient::connect_system()
                        .await
                        .map_err(|e| e.to_string())?;
                    if !read_only {
                        let _ = nm.request_wifi_scan().await;
                        tokio::time::sleep(Duration::from_millis(380)).await;
                    }
                    let st = nm.status().await.ok();
                    let aps = nm.list_access_points().await.unwrap_or_default();
                    Ok::<_, String>((st, aps))
                },
                move |res| {
                    btn_done.set_sensitive(true);
                    match res {
                        Ok((st, aps)) => {
                            fb_done.set_text(&match loc {
                                UiLocale::ZhCn => {
                                    format!("扫描完成，发现 {} 个无线网络。", aps.len())
                                }
                                UiLocale::EnUs => {
                                    format!("Scan complete: {} wireless networks found.", aps.len())
                                }
                            });
                            render_done(st.as_ref(), &aps);
                            refresh_done();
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
        let render_n = Rc::clone(&render_net_ui);
        let refresh_if = Rc::clone(&refresh_interfaces);
        let fb_lbl = net_feedback_lbl;
        let coord_c = coord.clone();
        disconnect_wifi_btn.connect_clicked(move |btn| {
            if rt.read_only_mode {
                return;
            }
            btn.set_sensitive(false);
            let btn_done = btn.clone();
            let render_done = Rc::clone(&render_n);
            let refresh_done = Rc::clone(&refresh_if);
            let fb_done = fb_lbl.clone();
            let coord_done = coord_c.clone();
            rt.spawn_on_main(
                async move {
                    let nm = NetworkManagerClient::connect_system()
                        .await
                        .map_err(|e| e.to_string())?;
                    nm.disconnect_wifi().await.map_err(|e| e.to_string())?;
                    let st = nm.status().await.ok();
                    let aps = nm.list_access_points().await.unwrap_or_default();
                    Ok::<_, String>((st, aps))
                },
                move |res| {
                    btn_done.set_sensitive(true);
                    match res {
                        Ok((st, aps)) => {
                            let msg = tr(loc, "已断开无线连接。", "Disconnected wireless network.");
                            fb_done.set_text(msg);
                            coord_done.toast(msg);
                            render_done(st.as_ref(), &aps);
                            refresh_done();
                        }
                        Err(err) => {
                            let msg = match loc {
                                UiLocale::ZhCn => format!("断开无线网络失败：{err}"),
                                UiLocale::EnUs => format!("Failed disconnecting Wi-Fi: {err}"),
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
        let sup = Rc::clone(&suppress_bt_switch);
        let render_b = Rc::clone(&render_bt_ui);
        let coord_c = coord.clone();
        bt_switch.connect_state_set(move |sw, powered| {
            if sup.get() || rt.read_only_mode {
                return glib::Propagation::Proceed;
            }
            sw.set_sensitive(false);
            let sw_done = sw.clone();
            let sup_done = Rc::clone(&sup);
            let render_done = Rc::clone(&render_b);
            let coord_done = coord_c.clone();
            rt.spawn_on_main(
                async move {
                    let bz = BluezClient::connect_system()
                        .await
                        .map_err(|e| e.to_string())?;
                    bz.set_powered(powered).await.map_err(|e| e.to_string())?;
                    tokio::time::sleep(Duration::from_millis(200)).await;
                    bz.snapshot().await.map_err(|e| e.to_string())
                },
                move |res| {
                    sw_done.set_sensitive(true);
                    match res {
                        Ok(s) => render_done(&s),
                        Err(err) => {
                            sup_done.set(true);
                            sw_done.set_active(!powered);
                            sup_done.set(false);
                            coord_done.toast(&match loc {
                                UiLocale::ZhCn => format!("切换蓝牙开关失败：{err}"),
                                UiLocale::EnUs => format!("Failed toggling Bluetooth power: {err}"),
                            });
                        }
                    }
                },
            );
            glib::Propagation::Proceed
        });
    }
    {
        let rt = runtime.clone();
        let sup = Rc::clone(&suppress_bt_switch);
        let render_b = Rc::clone(&render_bt_ui);
        let coord_c = coord.clone();
        bt_scan_btn.connect_toggled(move |btn| {
            if sup.get() || rt.read_only_mode {
                return;
            }
            let active = btn.is_active();
            btn.set_sensitive(false);
            let btn_done = btn.clone();
            let sup_done = Rc::clone(&sup);
            let render_done = Rc::clone(&render_b);
            let coord_done = coord_c.clone();
            rt.spawn_on_main(
                async move {
                    let bz = BluezClient::connect_system()
                        .await
                        .map_err(|e| e.to_string())?;
                    bz.set_discovery(active).await.map_err(|e| e.to_string())?;
                    tokio::time::sleep(Duration::from_millis(320)).await;
                    bz.snapshot().await.map_err(|e| e.to_string())
                },
                move |res| {
                    btn_done.set_sensitive(true);
                    match res {
                        Ok(s) => render_done(&s),
                        Err(err) => {
                            sup_done.set(true);
                            btn_done.set_active(!active);
                            sup_done.set(false);
                            coord_done.toast(&match loc {
                                UiLocale::ZhCn => format!("蓝牙扫描操作失败：{err}"),
                                UiLocale::EnUs => format!("Bluetooth scan failed: {err}"),
                            });
                        }
                    }
                },
            );
        });
    }

    scroller
}

fn dns_preset_button_label(preset: DnsPreset, locale: UiLocale) -> &'static str {
    match (preset, locale) {
        (DnsPreset::AutomaticDhcp, UiLocale::ZhCn) => "自动获取",
        (DnsPreset::Cloudflare, UiLocale::ZhCn) => "快速解析 1.1.1.1",
        (DnsPreset::Quad9, UiLocale::ZhCn) => "安全解析 9.9.9.9",
        (DnsPreset::Google, UiLocale::ZhCn) => "通用解析 8.8.8.8",
        (DnsPreset::AliDns, UiLocale::ZhCn) => "国内解析 223.5.5.5",
        (DnsPreset::AutomaticDhcp, UiLocale::EnUs) => "Automatic DHCP",
        (DnsPreset::Cloudflare, UiLocale::EnUs) => "Cloudflare 1.1.1.1",
        (DnsPreset::Quad9, UiLocale::EnUs) => "Quad9 9.9.9.9",
        (DnsPreset::Google, UiLocale::EnUs) => "Google 8.8.8.8",
        (DnsPreset::AliDns, UiLocale::EnUs) => "AliDNS 223.5.5.5",
    }
}

fn dns_preset_tooltip(preset: DnsPreset, locale: UiLocale) -> &'static str {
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

fn interface_kind_label(kind: &str, locale: UiLocale) -> &'static str {
    match kind.trim().to_ascii_lowercase().as_str() {
        "ethernet" => tr(locale, "有线网卡", "Ethernet"),
        "wifi" => tr(locale, "无线网卡", "Wi-Fi"),
        "bridge" => tr(locale, "网桥", "Bridge"),
        "wireguard" | "vpn" | "tun" => tr(locale, "虚拟隧道", "Tunnel"),
        "dns" => tr(locale, "系统解析", "System DNS"),
        _ => tr(locale, "网络接口", "Interface"),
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
        empty.add_css_class("nyx-subcard");
        let lbl = gtk4::Label::new(Some(tr(
            locale,
            "当前未检测到活跃的网络接口或地址分配。",
            "No active network interfaces or IP assignments detected.",
        )));
        lbl.add_css_class("nyx-caption");
        lbl.set_xalign(0.0);
        lbl.set_wrap(true);
        empty.append(&lbl);
        container.append(&empty);
        return;
    }

    for iface in visible {
        let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
        row.add_css_class("nyx-subcard");

        let preferred_icon = match iface.kind.as_str() {
            "wifi" => "network-wireless-symbolic",
            "wireguard" | "vpn" | "tun" => "network-vpn-symbolic",
            _ => "network-wired-activated-symbolic",
        };
        let icon = safe_icon(Some(preferred_icon), "network-wired-activated-symbolic");

        let info_col = gtk4::Box::new(gtk4::Orientation::Vertical, 3);
        info_col.set_hexpand(true);

        let top_line = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        let dev_lbl = gtk4::Label::new(Some(&iface.device));
        dev_lbl.add_css_class("nyx-nav-title");
        dev_lbl.add_css_class("nyx-tabular");
        dev_lbl.add_css_class("nyx-user-content");
        dev_lbl.set_halign(gtk4::Align::Start);
        if let Some(ref mac) = iface.mac {
            dev_lbl.set_tooltip_text(Some(mac));
        }

        let kind_badge = gtk4::Label::new(Some(interface_kind_label(&iface.kind, locale)));
        kind_badge.add_css_class("nyx-badge");

        top_line.append(&dev_lbl);
        top_line.append(&kind_badge);

        if !iface.connection.is_empty() && iface.connection != iface.device {
            let conn_badge = gtk4::Label::new(Some(&iface.connection));
            conn_badge.add_css_class("nyx-badge");
            conn_badge.add_css_class("nyx-badge-accent");
            conn_badge.add_css_class("nyx-user-content");
            configure_ellipsize(&conn_badge, 26);
            top_line.append(&conn_badge);
        }
        info_col.append(&top_line);

        let net_line = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
        let v4_key = gtk4::Label::new(Some("IPv4："));
        v4_key.add_css_class("nyx-caption");
        net_line.append(&v4_key);

        if iface.ipv4_addrs.is_empty() {
            let none_lbl = gtk4::Label::new(Some(tr(locale, "未分配", "Unassigned")));
            none_lbl.add_css_class("nyx-caption");
            net_line.append(&none_lbl);
        } else {
            let v4_val = gtk4::Label::new(Some(&iface.ipv4_addrs.join(", ")));
            v4_val.add_css_class("nyx-caption");
            v4_val.add_css_class("nyx-tabular");
            v4_val.add_css_class("nyx-user-content");
            configure_ellipsize(&v4_val, 36);
            net_line.append(&v4_val);
        }

        if let Some(ref gw) = iface.gateway {
            let gw_key = gtk4::Label::new(Some(tr(locale, "网关：", "Gateway:")));
            gw_key.add_css_class("nyx-caption");
            let gw_val = gtk4::Label::new(Some(gw));
            gw_val.add_css_class("nyx-caption");
            gw_val.add_css_class("nyx-tabular");
            gw_val.add_css_class("nyx-user-content");
            net_line.append(&gw_key);
            net_line.append(&gw_val);
        }
        info_col.append(&net_line);

        let dns_line = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
        let dns_key = gtk4::Label::new(Some("DNS："));
        dns_key.add_css_class("nyx-caption");
        dns_line.append(&dns_key);

        if iface.dns_servers.is_empty() {
            let dns_none = gtk4::Label::new(Some(tr(locale, "自动 / 未公布", "Auto / Unspecified")));
            dns_none.add_css_class("nyx-caption");
            dns_line.append(&dns_none);
        } else {
            let dns_val = gtk4::Label::new(Some(&iface.dns_servers.join(", ")));
            dns_val.add_css_class("nyx-caption");
            dns_val.add_css_class("nyx-tabular");
            dns_val.add_css_class("nyx-user-content");
            configure_ellipsize(&dns_val, 44);
            dns_line.append(&dns_val);
        }

        if let Some(first_v6) = iface.ipv6_addrs.first() {
            let v6_key = gtk4::Label::new(Some("IPv6："));
            v6_key.add_css_class("nyx-caption");
            let v6_val = gtk4::Label::new(Some(first_v6));
            v6_val.add_css_class("nyx-caption");
            v6_val.add_css_class("nyx-tabular");
            v6_val.add_css_class("nyx-user-content");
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
            copy_btn.add_css_class("nyx-icon-btn");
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

async fn probe_remote_panel_state() -> (RemoteSecurityReport, bool, bool) {
    let (rep, sshd_inst, portal_ok) = tokio::join!(
        probe_remote_and_security(),
        tokio::task::spawn_blocking(|| is_remote_service_installed(RemoteServiceKind::Sshd)),
        systemctl_is_active("xdg-desktop-portal.service", true)
    );
    (rep, sshd_inst.unwrap_or(false), portal_ok)
}

fn remote_service_tooltip(service: RemoteServiceKind, enable: bool, locale: UiLocale) -> &'static str {
    match (service, enable, locale) {
        (RemoteServiceKind::Sshd, true, UiLocale::ZhCn) => {
            "通过 Polkit 授权启用并立即启动 sshd.service"
        }
        (RemoteServiceKind::Sshd, false, UiLocale::ZhCn) => {
            "通过 Polkit 授权停用并关闭 sshd.service"
        }
        (RemoteServiceKind::Tailscaled, true, UiLocale::ZhCn) => {
            "通过 Polkit 授权启用并立即启动 tailscaled.service"
        }
        (RemoteServiceKind::Tailscaled, false, UiLocale::ZhCn) => {
            "通过 Polkit 授权停用并关闭 tailscaled.service"
        }
        (RemoteServiceKind::Sshd, true, UiLocale::EnUs) => {
            "Enable and start sshd.service via Polkit"
        }
        (RemoteServiceKind::Sshd, false, UiLocale::EnUs) => {
            "Disable and stop sshd.service via Polkit"
        }
        (RemoteServiceKind::Tailscaled, true, UiLocale::EnUs) => {
            "Enable and start tailscaled.service via Polkit"
        }
        (RemoteServiceKind::Tailscaled, false, UiLocale::EnUs) => {
            "Disable and stop tailscaled.service via Polkit"
        }
    }
}

fn remote_service_confirm_copy(
    service: RemoteServiceKind,
    enable: bool,
    locale: UiLocale,
) -> (&'static str, &'static str, &'static str) {
    match (service, enable, locale) {
        (RemoteServiceKind::Sshd, true, UiLocale::ZhCn) => (
            "启用 SSH 远程登录服务？",
            "将通过 Polkit 授权执行启用 sshd.service，允许远程通过 SSH 访问本机。是否继续？",
            "授权启用",
        ),
        (RemoteServiceKind::Sshd, false, UiLocale::ZhCn) => (
            "停用 SSH 远程登录服务？",
            "将通过 Polkit 授权停用 sshd.service 并关闭入站 SSH 监听。是否继续？",
            "授权停用",
        ),
        (RemoteServiceKind::Tailscaled, true, UiLocale::ZhCn) => (
            "启用 Tailscale 组网守护？",
            "将通过 Polkit 授权启用并立即启动 tailscaled.service 守护进程。是否继续？",
            "授权启用",
        ),
        (RemoteServiceKind::Tailscaled, false, UiLocale::ZhCn) => (
            "停用 Tailscale 组网守护？",
            "将通过 Polkit 授权停用 tailscaled.service 并断开虚拟组网隧道。是否继续？",
            "授权停用",
        ),
        (RemoteServiceKind::Sshd, true, UiLocale::EnUs) => (
            "Enable SSH Server?",
            "Requests Polkit authorization to enable and start sshd.service for remote SSH login. Continue?",
            "Authorize & Enable",
        ),
        (RemoteServiceKind::Sshd, false, UiLocale::EnUs) => (
            "Disable SSH Server?",
            "Requests Polkit authorization to disable and stop sshd.service. Continue?",
            "Authorize & Disable",
        ),
        (RemoteServiceKind::Tailscaled, true, UiLocale::EnUs) => (
            "Enable Tailscale Daemon?",
            "Requests Polkit authorization to enable and start tailscaled.service. Continue?",
            "Authorize & Enable",
        ),
        (RemoteServiceKind::Tailscaled, false, UiLocale::EnUs) => (
            "Disable Tailscale Daemon?",
            "Requests Polkit authorization to disable and stop tailscaled.service. Continue?",
            "Authorize & Disable",
        ),
    }
}

fn build_remote_service_action_button(
    service: RemoteServiceKind,
    active: bool,
    container: &gtk4::Box,
    rt: &StudioRuntime,
    coord: &DomainCoordinator,
    locale: UiLocale,
) -> gtk4::Button {
    let want_enable = !active;
    let btn = gtk4::Button::with_label(if active {
        tr(locale, "停用服务", "Disable")
    } else {
        tr(locale, "启用服务", "Enable")
    });
    if active {
        btn.add_css_class("nyx-action-danger");
    } else {
        btn.add_css_class("nyx-pill-btn");
    }
    btn.set_valign(gtk4::Align::Center);
    btn.set_sensitive(!rt.read_only_mode);
    if rt.read_only_mode {
        btn.set_tooltip_text(Some(tr(locale, "只读预览模式", "Read-only preview")));
    } else {
        btn.set_tooltip_text(Some(remote_service_tooltip(service, want_enable, locale)));
    }
    set_pointer(&btn);

    let box_c = container.clone();
    let rt_c = rt.clone();
    let coord_c = coord.clone();
    btn.connect_clicked(move |clicked| {
        if rt_c.read_only_mode {
            return;
        }
        let (heading, body, accept) = remote_service_confirm_copy(service, want_enable, locale);

        let btn_run = clicked.clone();
        let box_run = box_c.clone();
        let rt_run = rt_c.clone();
        let coord_run = coord_c.clone();

        confirm_destructive(Some(clicked), heading, body, accept, move || {
            btn_run.set_sensitive(false);
            let btn_done = btn_run.clone();
            let box_done = box_run.clone();
            let rt_done = rt_run.clone();
            let coord_done = coord_run.clone();

            coord_run.spawn_scoped(
                &rt_run,
                async move {
                    control_remote_service_via_polkit(service, want_enable).await?;
                    Ok::<_, SystemOpsError>(probe_remote_panel_state().await)
                },
                move |res| {
                    btn_done.set_sensitive(true);
                    match res {
                        Ok((rep, sshd_inst, portal_ok)) => {
                            populate_remote_cards(
                                &box_done,
                                &rep,
                                sshd_inst,
                                Some(portal_ok),
                                &rt_done,
                                &coord_done,
                                locale,
                            );
                            let msg = match (service, want_enable, locale) {
                                (RemoteServiceKind::Sshd, true, UiLocale::ZhCn) => {
                                    "已启用并启动 SSH 服务。"
                                }
                                (RemoteServiceKind::Sshd, false, UiLocale::ZhCn) => {
                                    "已停用 SSH 服务。"
                                }
                                (RemoteServiceKind::Tailscaled, true, UiLocale::ZhCn) => {
                                    "已启用并启动 Tailscale 服务。"
                                }
                                (RemoteServiceKind::Tailscaled, false, UiLocale::ZhCn) => {
                                    "已停用 Tailscale 服务。"
                                }
                                (RemoteServiceKind::Sshd, true, UiLocale::EnUs) => {
                                    "SSH service enabled and started."
                                }
                                (RemoteServiceKind::Sshd, false, UiLocale::EnUs) => {
                                    "SSH service disabled."
                                }
                                (RemoteServiceKind::Tailscaled, true, UiLocale::EnUs) => {
                                    "Tailscale service enabled and started."
                                }
                                (RemoteServiceKind::Tailscaled, false, UiLocale::EnUs) => {
                                    "Tailscale service disabled."
                                }
                            };
                            coord_done.toast(msg);
                        }
                        Err(SystemOpsError::PermissionDenied(_)) => {
                            coord_done.toast(tr(
                                locale,
                                "已取消 Polkit 授权，远程服务状态未变更。",
                                "Polkit authentication cancelled; service state unchanged.",
                            ));
                        }
                        Err(err) => {
                            let msg = match locale {
                                UiLocale::ZhCn => format!("切换远程服务失败：{err}"),
                                UiLocale::EnUs => format!("Failed toggling remote service: {err}"),
                            };
                            coord_done.toast(&msg);
                        }
                    }
                },
            );
        });
    });

    btn
}

fn populate_remote_cards(
    container: &gtk4::Box,
    rep: &RemoteSecurityReport,
    sshd_installed: bool,
    portal_ok: Option<bool>,
    rt: &StudioRuntime,
    coord: &DomainCoordinator,
    locale: UiLocale,
) {
    clear_box_children(container);

    let ssh_badge = if !sshd_installed {
        (BadgeKind::Warn, tr(locale, "未安装", "Not installed"))
    } else if rep.sshd_active {
        (BadgeKind::Ok, tr(locale, "运行中", "Active"))
    } else if rep.ssh_agent_socket_present {
        (BadgeKind::Neutral, tr(locale, "仅密钥代理", "Agent Only"))
    } else {
        (BadgeKind::Neutral, tr(locale, "待机", "Standby"))
    };

    let ts_badge = if rep.tailscale_active {
        (BadgeKind::Ok, tr(locale, "已在线", "Active"))
    } else if !rep.tailscale_installed {
        (BadgeKind::Warn, tr(locale, "未安装", "Not installed"))
    } else {
        (BadgeKind::Neutral, tr(locale, "待机", "Standby"))
    };

    let portal_badge = match portal_ok {
        Some(true) => (BadgeKind::Ok, tr(locale, "运行中", "Active")),
        Some(false) => (BadgeKind::Warn, tr(locale, "未激活", "Inactive")),
        None => (BadgeKind::Neutral, tr(locale, "检测中…", "Checking…")),
    };

    let ssh_sub = if !sshd_installed {
        tr(
            locale,
            "未安装 SSH 服务端 (sshd.service)，安装后可在此直接启停管理。",
            "SSH server (sshd.service) is not installed on this system.",
        )
        .to_string()
    } else {
        match locale {
            UiLocale::ZhCn => format!(
                "sshd.service：{} · 密钥代理套接字：{}",
                if rep.sshd_active { "运行中" } else { "未启用" },
                if rep.ssh_agent_socket_present { "已挂载" } else { "未激活" }
            ),
            UiLocale::EnUs => format!(
                "sshd.service: {} · SSH Agent Socket: {}",
                if rep.sshd_active { "Active" } else { "Inactive" },
                if rep.ssh_agent_socket_present { "Present" } else { "Inactive" }
            ),
        }
    };

    let ssh_action = if sshd_installed {
        Some(build_remote_service_action_button(
            RemoteServiceKind::Sshd,
            rep.sshd_active,
            container,
            rt,
            coord,
            locale,
        ))
    } else {
        None
    };

    let ts_action = if rep.tailscale_installed {
        Some(build_remote_service_action_button(
            RemoteServiceKind::Tailscaled,
            rep.tailscale_active,
            container,
            rt,
            coord,
            locale,
        ))
    } else {
        None
    };

    let portal_btn = gtk4::Button::with_label(tr(locale, "重启门户", "Restart Portal"));
    portal_btn.add_css_class("nyx-pill-btn");
    portal_btn.set_valign(gtk4::Align::Center);
    portal_btn.set_sensitive(!rt.read_only_mode);
    if rt.read_only_mode {
        portal_btn.set_tooltip_text(Some(tr(locale, "只读预览模式", "Read-only preview")));
    } else {
        portal_btn.set_tooltip_text(Some(tr(
            locale,
            "重启用户态 xdg-desktop-portal.service 以恢复屏幕共享",
            "Restart user xdg-desktop-portal.service to recover screen sharing",
        )));
    }
    set_pointer(&portal_btn);
    {
        let box_c = container.clone();
        let rt_c = rt.clone();
        let coord_c = coord.clone();
        portal_btn.connect_clicked(move |btn| {
            if rt_c.read_only_mode {
                return;
            }
            btn.set_sensitive(false);
            let btn_done = btn.clone();
            let box_done = box_c.clone();
            let rt_done = rt_c.clone();
            let coord_done = coord_c.clone();
            coord_c.spawn_scoped(
                &rt_c,
                async move {
                    restart_xdg_portal_user().await?;
                    Ok::<_, SystemOpsError>(probe_remote_panel_state().await)
                },
                move |res| {
                    btn_done.set_sensitive(true);
                    match res {
                        Ok((rep, sshd_inst, portal_ok)) => {
                            populate_remote_cards(
                                &box_done,
                                &rep,
                                sshd_inst,
                                Some(portal_ok),
                                &rt_done,
                                &coord_done,
                                locale,
                            );
                            coord_done.toast(tr(
                                locale,
                                "桌面共享门户已重启。",
                                "Desktop sharing portal restarted.",
                            ));
                        }
                        Err(err) => {
                            let msg = match locale {
                                UiLocale::ZhCn => format!("重启桌面共享门户失败：{err}"),
                                UiLocale::EnUs => format!("Failed restarting desktop portal: {err}"),
                            };
                            coord_done.toast(&msg);
                        }
                    }
                },
            );
        });
    }

    let items = [
        (
            "network-server-symbolic",
            tr(locale, "SSH 安全远程服务与密钥代理", "SSH Daemon & Key Agent"),
            ssh_sub,
            ssh_badge,
            ssh_action,
        ),
        (
            "network-vpn-symbolic",
            tr(locale, "Tailscale 零配置组网隧道", "Tailscale Mesh VPN"),
            match locale {
                UiLocale::ZhCn => format!(
                    "客户端：{} · 隧道状态：{}",
                    if rep.tailscale_installed { "已安装" } else { "未安装" },
                    if rep.tailscale_active { "已在线" } else { "未连接" }
                ),
                UiLocale::EnUs => format!(
                    "Client: {} · Tunnel: {}",
                    if rep.tailscale_installed { "Installed" } else { "Not Installed" },
                    if rep.tailscale_active { "Online" } else { "Standby" }
                ),
            },
            ts_badge,
            ts_action,
        ),
        (
            "video-display-symbolic",
            tr(
                locale,
                "Wayland 远程桌面与屏幕共享 (XDG Portal)",
                "Wayland Remote Desktop & ScreenCast Portal",
            ),
            tr(
                locale,
                "通过 PipeWire 与 xdg-desktop-portal 提供窗口级安全屏幕共享授权。",
                "Provides per-window Wayland screen sharing via PipeWire and xdg-desktop-portal.",
            )
            .to_string(),
            portal_badge,
            Some(portal_btn),
        ),
    ];

    for (icon_name, title_txt, sub_txt, (badge_kind, badge_text), action_btn) in items {
        let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
        row.add_css_class("nyx-subcard");
        let icon = safe_icon(Some(icon_name), "network-wired-activated-symbolic");
        let col = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
        col.set_hexpand(true);

        let t = gtk4::Label::new(Some(title_txt));
        t.add_css_class("nyx-nav-title");
        t.set_halign(gtk4::Align::Start);
        let s = gtk4::Label::new(Some(&sub_txt));
        s.add_css_class("nyx-caption");
        s.set_halign(gtk4::Align::Start);
        s.set_wrap(true);
        s.set_xalign(0.0);
        col.append(&t);
        col.append(&s);

        let badge = gtk4::Label::new(None);
        badge.set_valign(gtk4::Align::Center);
        set_badge_state(&badge, badge_kind, badge_text);

        row.append(&icon);
        row.append(&col);
        row.append(&badge);
        if let Some(btn) = action_btn {
            row.append(&btn);
        }
        container.append(&row);
    }
}

fn security_badge_str(sec: WifiSecurity, locale: UiLocale) -> &'static str {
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

type NetUiRendererSlot = Rc<RefCell<Option<Rc<dyn Fn(Option<&NetworkStatus>, &[WifiAccessPoint])>>>>;
type BtUiRendererSlot = Rc<RefCell<Option<Rc<dyn Fn(&BluetoothSnapshot)>>>>;

#[allow(clippy::too_many_arguments)]
fn rebuild_wifi_list(
    container: &gtk4::Box,
    aps: &[WifiAccessPoint],
    rt: &StudioRuntime,
    feedback_lbl: &gtk4::Label,
    coord: &DomainCoordinator,
    net_slot: &NetUiRendererSlot,
    refresh_ifaces: &Rc<dyn Fn()>,
    locale: UiLocale,
) {
    clear_box_children(container);
    if aps.is_empty() {
        let empty = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
        empty.add_css_class("nyx-subcard");
        let lbl = gtk4::Label::new(Some(tr(
            locale,
            "当前无可见 Wi-Fi 列表（正使用高速有线网络连接或无线网卡已关闭）。",
            "No visible Wi-Fi networks (connected via wired Ethernet or Wi-Fi radio is off).",
        )));
        lbl.add_css_class("nyx-caption");
        lbl.set_xalign(0.0);
        lbl.set_wrap(true);
        empty.append(&lbl);
        container.append(&empty);
        return;
    }

    for (idx, ap) in aps.iter().take(10).enumerate() {
        let card = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
        card.add_css_class("nyx-subcard");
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

        let ssid_disp =
            sanitize_external_device_label(&ap.ssid, "无线网络", "Wireless Network", idx, locale);
        let ssid_lbl = gtk4::Label::new(Some(&ssid_disp));
        ssid_lbl.add_css_class("nyx-nav-title");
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
        sig_badge.add_css_class("nyx-badge");
        sig_badge.add_css_class("nyx-tabular");

        let sec_badge = gtk4::Label::new(Some(security_badge_str(ap.security, locale)));
        sec_badge.add_css_class("nyx-badge");

        let action_btn = gtk4::Button::with_label(if ap.active {
            tr(locale, "断开", "Disconnect")
        } else {
            tr(locale, "连接", "Connect")
        });
        if ap.active {
            action_btn.add_css_class("nyx-action-danger");
        } else {
            action_btn.add_css_class("nyx-pill-btn");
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
        let confirm_conn_btn = gtk4::Button::with_label(tr(locale, "确认连接", "Connect Now"));
        confirm_conn_btn.add_css_class("nyx-action-primary");
        if rt.read_only_mode {
            confirm_conn_btn.set_sensitive(false);
            confirm_conn_btn.set_tooltip_text(Some(tr(locale, "只读预览模式", "Read-only preview")));
        }
        set_pointer(&confirm_conn_btn);
        pass_row.append(&pass_entry);
        pass_row.append(&confirm_conn_btn);
        pass_revealer.set_child(Some(&pass_row));
        card.append(&pass_revealer);

        let is_active = ap.active;
        let is_open = ap.security == WifiSecurity::Open;
        let ssid_owned = ap.ssid.clone();
        let rt_c = rt.clone();
        let fb_c = feedback_lbl.clone();
        let rev_c = pass_revealer.clone();
        let coord_c = coord.clone();
        let slot_c = Rc::clone(net_slot);
        let refresh_c = Rc::clone(refresh_ifaces);

        action_btn.connect_clicked(move |btn| {
            if is_active {
                if rt_c.read_only_mode {
                    return;
                }
                btn.set_sensitive(false);
                let btn_done = btn.clone();
                let fb_done = fb_c.clone();
                let coord_done = coord_c.clone();
                let slot_done = Rc::clone(&slot_c);
                let refresh_done = Rc::clone(&refresh_c);
                rt_c.spawn_on_main(
                    async move {
                        let nm = NetworkManagerClient::connect_system()
                            .await
                            .map_err(|e| e.to_string())?;
                        nm.disconnect_wifi().await.map_err(|e| e.to_string())?;
                        let st = nm.status().await.ok();
                        let aps = nm.list_access_points().await.unwrap_or_default();
                        Ok::<_, String>((st, aps))
                    },
                    move |res| {
                        btn_done.set_sensitive(true);
                        match res {
                            Ok((st, aps)) => {
                                let msg = tr(locale, "已断开无线网络。", "Disconnected Wi-Fi.");
                                fb_done.set_text(msg);
                                coord_done.toast(msg);
                                if let Some(ref f) = *slot_done.borrow() {
                                    f(st.as_ref(), &aps);
                                }
                                refresh_done();
                            }
                            Err(err) => {
                                let msg = match locale {
                                    UiLocale::ZhCn => format!("断开无线网络失败：{err}"),
                                    UiLocale::EnUs => format!("Failed disconnecting Wi-Fi: {err}"),
                                };
                                fb_done.set_text(&msg);
                                coord_done.toast(&msg);
                            }
                        }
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
                let slot_done = Rc::clone(&slot_c);
                let refresh_done = Rc::clone(&refresh_c);
                rt_c.spawn_on_main(
                    async move {
                        let nm = NetworkManagerClient::connect_system()
                            .await
                            .map_err(|e| e.to_string())?;
                        nm.connect_wifi(&target, None)
                            .await
                            .map_err(|e| e.to_string())?;
                        let st = nm.status().await.ok();
                        let aps = nm.list_access_points().await.unwrap_or_default();
                        Ok::<_, String>((st, aps))
                    },
                    move |res| {
                        btn_done.set_sensitive(true);
                        match res {
                            Ok((st, aps)) => {
                                let msg = tr(locale, "已连接开放网络。", "Connected.");
                                fb_done.set_text(msg);
                                coord_done.toast(msg);
                                if let Some(ref f) = *slot_done.borrow() {
                                    f(st.as_ref(), &aps);
                                }
                                refresh_done();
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
                rev_c.set_reveal_child(!rev_c.reveals_child());
            }
        });

        let ssid_for_psk = ap.ssid.clone();
        let rt_psk = rt.clone();
        let fb_psk = feedback_lbl.clone();
        let entry_psk = pass_entry;
        let rev_psk = pass_revealer;
        let coord_psk = coord.clone();
        let slot_psk = Rc::clone(net_slot);
        let refresh_psk = Rc::clone(refresh_ifaces);
        confirm_conn_btn.connect_clicked(move |btn| {
            if rt_psk.read_only_mode {
                return;
            }
            btn.set_sensitive(false);
            entry_psk.remove_css_class("error");
            let pwd = entry_psk.text().to_string();
            let pwd_opt = if pwd.trim().is_empty() { None } else { Some(pwd) };
            let target = ssid_for_psk.clone();
            let fb_done = fb_psk.clone();
            let entry_done = entry_psk.clone();
            let rev_done = rev_psk.clone();
            let btn_done = btn.clone();
            let coord_done = coord_psk.clone();
            let slot_done = Rc::clone(&slot_psk);
            let refresh_done = Rc::clone(&refresh_psk);
            fb_done.set_text(tr(locale, "正在验证并连接无线网络…", "Authenticating Wi-Fi..."));
            rt_psk.spawn_on_main(
                async move {
                    let nm = NetworkManagerClient::connect_system()
                        .await
                        .map_err(|e| e.to_string())?;
                    nm.connect_wifi(&target, pwd_opt.as_deref())
                        .await
                        .map_err(|e| e.to_string())?;
                    let st = nm.status().await.ok();
                    let aps = nm.list_access_points().await.unwrap_or_default();
                    Ok::<_, String>((st, aps))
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
                            if let Some(ref f) = *slot_done.borrow() {
                                f(st.as_ref(), &aps);
                            }
                            refresh_done();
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
}

#[allow(clippy::too_many_arguments)]
fn rebuild_bt_devices(
    container: &gtk4::Box,
    devices: &[BluetoothDeviceInfo],
    adapter_powered: bool,
    rt: &StudioRuntime,
    status_badge: &gtk4::Label,
    coord: &DomainCoordinator,
    bt_slot: &BtUiRendererSlot,
    locale: UiLocale,
) {
    clear_box_children(container);
    if devices.is_empty() {
        let empty = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
        empty.add_css_class("nyx-subcard");
        let icon = safe_icon(
            Some("network-bluetooth-activated-symbolic"),
            "network-bluetooth-symbolic",
        );
        let lbl = gtk4::Label::new(Some(tr(
            locale,
            "暂无已配对蓝牙外设。开启蓝牙开关并点击搜索外设即可连接无线耳机、手柄与键鼠。",
            "No paired Bluetooth devices yet. Enable Bluetooth and click Scan Devices to pair peripherals.",
        )));
        lbl.add_css_class("nyx-caption");
        lbl.set_xalign(0.0);
        lbl.set_wrap(true);
        lbl.set_hexpand(true);
        empty.append(&icon);
        empty.append(&lbl);
        container.append(&empty);
        return;
    }

    for (idx, dev) in devices.iter().enumerate() {
        let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
        row.add_css_class("nyx-subcard");
        if dev.connected {
            row.add_css_class("selected");
        }

        let icon = safe_icon(Some(&dev.icon), "network-bluetooth-symbolic");
        let text_col = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
        text_col.set_hexpand(true);

        let disp_name =
            sanitize_external_device_label(&dev.name, "蓝牙外设", "Bluetooth Device", idx, locale);
        let name_lbl = gtk4::Label::new(Some(&disp_name));
        name_lbl.add_css_class("nyx-nav-title");
        name_lbl.set_halign(gtk4::Align::Start);
        configure_ellipsize(&name_lbl, 36);

        let flags = match locale {
            UiLocale::ZhCn => format!(
                "{} · {}",
                if dev.connected { "已连接" } else { "未连接" },
                if dev.paired { "已配对" } else { "新发现" }
            ),
            UiLocale::EnUs => format!(
                "{} · {}",
                if dev.connected { "Connected" } else { "Disconnected" },
                if dev.paired { "Paired" } else { "Discovered" }
            ),
        };
        let sub_lbl = gtk4::Label::new(Some(&flags));
        sub_lbl.add_css_class("nyx-caption");
        sub_lbl.add_css_class("nyx-tabular");
        sub_lbl.set_halign(gtk4::Align::Start);
        configure_ellipsize(&sub_lbl, 36);
        sub_lbl.set_tooltip_text(Some(&dev.address));
        name_lbl.set_tooltip_text(Some(&dev.address));

        text_col.append(&name_lbl);
        text_col.append(&sub_lbl);
        row.append(&icon);
        row.append(&text_col);

        if let Some(bat) = dev.battery_percent {
            let bat_pill = gtk4::Label::new(Some(&format!("{bat}%")));
            bat_pill.add_css_class("nyx-badge");
            bat_pill.add_css_class("nyx-tabular");
            if bat >= 50 {
                bat_pill.add_css_class("nyx-badge-ok");
            } else if bat >= 20 {
                bat_pill.add_css_class("nyx-badge-warn");
            } else {
                bat_pill.add_css_class("nyx-badge-err");
            }
            row.append(&bat_pill);
        }

        let state_badge = gtk4::Label::new(Some(if dev.connected {
            tr(locale, "已连接", "Connected")
        } else {
            tr(locale, "未连接", "Standby")
        }));
        state_badge.add_css_class("nyx-badge");
        if dev.connected {
            state_badge.add_css_class("nyx-badge-accent");
        }
        row.append(&state_badge);

        let conn_btn = gtk4::Button::with_label(if dev.connected {
            tr(locale, "断开", "Disconnect")
        } else {
            tr(locale, "连接", "Connect")
        });
        if dev.connected {
            conn_btn.add_css_class("nyx-action-danger");
        } else {
            conn_btn.add_css_class("nyx-pill-btn");
        }
        conn_btn.set_sensitive(adapter_powered && !rt.read_only_mode);
        if rt.read_only_mode {
            conn_btn.set_tooltip_text(Some(tr(locale, "只读预览模式", "Read-only preview")));
        } else if !adapter_powered {
            conn_btn.set_tooltip_text(Some(tr(
                locale,
                "请先开启蓝牙适配器电源",
                "Power on Bluetooth adapter first",
            )));
        }
        set_pointer(&conn_btn);

        let dev_path = dev.object_path.clone();
        let was_connected = dev.connected;
        let rt_c = rt.clone();
        let badge_c = status_badge.clone();
        let coord_c = coord.clone();
        let slot_c = Rc::clone(bt_slot);

        conn_btn.connect_clicked(move |btn| {
            if rt_c.read_only_mode {
                return;
            }
            btn.set_sensitive(false);
            let path = dev_path.clone();
            let badge_done = badge_c.clone();
            let btn_done = btn.clone();
            let coord_done = coord_c.clone();
            let slot_done = Rc::clone(&slot_c);
            rt_c.spawn_on_main(
                async move {
                    let bz = BluezClient::connect_system()
                        .await
                        .map_err(|e| e.to_string())?;
                    if was_connected {
                        bz.disconnect_device(&path)
                            .await
                            .map_err(|e| e.to_string())?;
                    } else {
                        bz.connect_device(&path).await.map_err(|e| e.to_string())?;
                    }
                    bz.snapshot().await.map_err(|e| e.to_string())
                },
                move |res| {
                    btn_done.set_sensitive(true);
                    match res {
                        Ok(snap) => {
                            let msg = if was_connected {
                                tr(locale, "已断开外设", "Disconnected")
                            } else {
                                tr(locale, "已连接外设", "Connected")
                            };
                            set_badge_state(&badge_done, BadgeKind::Ok, msg);
                            coord_done.toast(msg);
                            if let Some(ref f) = *slot_done.borrow() {
                                f(&snap);
                            }
                        }
                        Err(err) => {
                            let msg = match locale {
                                UiLocale::ZhCn => format!("蓝牙设备连接操作失败：{err}"),
                                UiLocale::EnUs => format!("Bluetooth operation failed: {err}"),
                            };
                            set_badge_state(
                                &badge_done,
                                BadgeKind::Err,
                                tr(locale, "操作失败", "Failed"),
                            );
                            badge_done.set_tooltip_text(Some(&err));
                            coord_done.toast(&msg);
                        }
                    }
                },
            );
        });

        row.append(&conn_btn);

        if !dev.paired {
            let pair_btn = gtk4::Button::with_label(tr(locale, "配对", "Pair"));
            pair_btn.add_css_class("nyx-pill-btn");
            pair_btn.set_sensitive(adapter_powered && !rt.read_only_mode);
            if rt.read_only_mode {
                pair_btn.set_tooltip_text(Some(tr(locale, "只读预览模式", "Read-only preview")));
            } else if !adapter_powered {
                pair_btn.set_tooltip_text(Some(tr(
                    locale,
                    "请先开启蓝牙适配器电源",
                    "Power on Bluetooth adapter first",
                )));
            }
            set_pointer(&pair_btn);

            let pair_path = dev.object_path.clone();
            let rt_p = rt.clone();
            let badge_p = status_badge.clone();
            let coord_p = coord.clone();
            let slot_p = Rc::clone(bt_slot);
            pair_btn.connect_clicked(move |btn| {
                if rt_p.read_only_mode {
                    return;
                }
                btn.set_sensitive(false);
                btn.set_label(tr(locale, "配对中…", "Pairing…"));
                let path = pair_path.clone();
                let badge_done = badge_p.clone();
                let btn_done = btn.clone();
                let coord_done = coord_p.clone();
                let slot_done = Rc::clone(&slot_p);
                rt_p.spawn_on_main(
                    async move {
                        let bz = BluezClient::connect_system()
                            .await
                            .map_err(|e| e.to_string())?;
                        bz.pair_device(&path).await.map_err(|e| e.to_string())?;
                        let _ = bz.set_device_trusted(&path, true).await;
                        bz.snapshot().await.map_err(|e| e.to_string())
                    },
                    move |res| {
                        btn_done.set_label(tr(locale, "配对", "Pair"));
                        btn_done.set_sensitive(true);
                        match res {
                            Ok(snap) => {
                                let msg = tr(locale, "蓝牙设备已配对", "Bluetooth device paired");
                                set_badge_state(&badge_done, BadgeKind::Ok, msg);
                                coord_done.toast(msg);
                                if let Some(ref f) = *slot_done.borrow() {
                                    f(&snap);
                                }
                            }
                            Err(err) => {
                                let msg = match locale {
                                    UiLocale::ZhCn => format!("蓝牙配对失败：{err}"),
                                    UiLocale::EnUs => format!("Bluetooth pairing failed: {err}"),
                                };
                                set_badge_state(
                                    &badge_done,
                                    BadgeKind::Err,
                                    tr(locale, "操作失败", "Failed"),
                                );
                                badge_done.set_tooltip_text(Some(&err));
                                coord_done.toast(&msg);
                            }
                        }
                    },
                );
            });
            row.append(&pair_btn);
        } else {
            let forget_btn = gtk4::Button::with_label(tr(locale, "忘记", "Forget"));
            forget_btn.add_css_class("nyx-action-danger");
            forget_btn.set_sensitive(!rt.read_only_mode);
            if rt.read_only_mode {
                forget_btn.set_tooltip_text(Some(tr(locale, "只读预览模式", "Read-only preview")));
            }
            set_pointer(&forget_btn);

            let rem_path = dev.object_path.clone();
            let rem_name = disp_name.clone();
            let rt_f = rt.clone();
            let badge_f = status_badge.clone();
            let coord_f = coord.clone();
            let slot_f = Rc::clone(bt_slot);
            forget_btn.connect_clicked(move |btn| {
                if rt_f.read_only_mode {
                    return;
                }
                let heading = match locale {
                    UiLocale::ZhCn => format!("忘记蓝牙设备 {rem_name}？"),
                    UiLocale::EnUs => format!("Forget Bluetooth Device {rem_name}?"),
                };
                let body = tr(
                    locale,
                    "移除配对后将清除已保存的配对密钥，下次连接需重新配对。是否继续？",
                    "Removing this paired device clears its pairing keys; you will need to pair again to reconnect. Continue?",
                );
                let btn_c = btn.clone();
                let path = rem_path.clone();
                let rt_bg = rt_f.clone();
                let badge_bg = badge_f.clone();
                let coord_bg = coord_f.clone();
                let slot_bg = Rc::clone(&slot_f);
                confirm_destructive(
                    Some(btn),
                    &heading,
                    body,
                    tr(locale, "忘记设备", "Forget Device"),
                    move || {
                        btn_c.set_sensitive(false);
                        let badge_done = badge_bg.clone();
                        let btn_done = btn_c.clone();
                        let coord_done = coord_bg.clone();
                        let slot_done = Rc::clone(&slot_bg);
                        rt_bg.spawn_on_main(
                            async move {
                                let bz = BluezClient::connect_system()
                                    .await
                                    .map_err(|e| e.to_string())?;
                                bz.remove_device(&path).await.map_err(|e| e.to_string())?;
                                bz.snapshot().await.map_err(|e| e.to_string())
                            },
                            move |res| {
                                btn_done.set_sensitive(true);
                                match res {
                                    Ok(snap) => {
                                        let msg = tr(
                                            locale,
                                            "已移除蓝牙设备",
                                            "Bluetooth device removed",
                                        );
                                        set_badge_state(&badge_done, BadgeKind::Neutral, msg);
                                        coord_done.toast(msg);
                                        if let Some(ref f) = *slot_done.borrow() {
                                            f(&snap);
                                        }
                                    }
                                    Err(err) => {
                                        let msg = match locale {
                                            UiLocale::ZhCn => {
                                                format!("移除蓝牙设备失败：{err}")
                                            }
                                            UiLocale::EnUs => {
                                                format!("Failed to remove Bluetooth device: {err}")
                                            }
                                        };
                                        set_badge_state(
                                            &badge_done,
                                            BadgeKind::Err,
                                            tr(locale, "操作失败", "Failed"),
                                        );
                                        badge_done.set_tooltip_text(Some(&err));
                                        coord_done.toast(&msg);
                                    }
                                }
                            },
                        );
                    },
                );
            });
            row.append(&forget_btn);
        }
        container.append(&row);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wifi_security_badge_formats_all_variants_in_both_locales() {
        assert_eq!(security_badge_str(WifiSecurity::Open, UiLocale::ZhCn), "开放网络");
        assert_eq!(security_badge_str(WifiSecurity::Open, UiLocale::EnUs), "Open");
        assert_eq!(security_badge_str(WifiSecurity::Wep, UiLocale::ZhCn), "基础加密");
        assert_eq!(security_badge_str(WifiSecurity::Wep, UiLocale::EnUs), "WEP");
        assert_eq!(security_badge_str(WifiSecurity::Wpa2, UiLocale::ZhCn), "个人加密");
        assert_eq!(security_badge_str(WifiSecurity::Wpa2, UiLocale::EnUs), "WPA2");
        assert_eq!(security_badge_str(WifiSecurity::Wpa3, UiLocale::ZhCn), "增强加密");
        assert_eq!(security_badge_str(WifiSecurity::Wpa3, UiLocale::EnUs), "WPA3-SAE");
        assert_eq!(security_badge_str(WifiSecurity::Enterprise, UiLocale::ZhCn), "企业认证");
        assert_eq!(security_badge_str(WifiSecurity::Enterprise, UiLocale::EnUs), "802.1X");
    }

    #[test]
    fn dns_presets_and_interface_kinds_pass_single_language_copy_audit() {
        use selandia_design::{UiLocale as DesignLocale, validate_single_language_copy};

        for (ipc_loc, des_loc) in [
            (UiLocale::ZhCn, DesignLocale::ZhCn),
            (UiLocale::EnUs, DesignLocale::EnUs),
        ] {
            for preset in DnsPreset::ALL {
                assert_eq!(
                    validate_single_language_copy(des_loc, dns_preset_button_label(preset, ipc_loc)),
                    Ok(())
                );
                assert_eq!(
                    validate_single_language_copy(des_loc, dns_preset_tooltip(preset, ipc_loc)),
                    Ok(())
                );
            }
            for kind in ["ethernet", "wifi", "bridge", "wireguard", "vpn", "tun", "dns", "other"] {
                assert_eq!(
                    validate_single_language_copy(des_loc, interface_kind_label(kind, ipc_loc)),
                    Ok(())
                );
            }
            for svc in RemoteServiceKind::ALL {
                for enable in [true, false] {
                    assert_eq!(
                        validate_single_language_copy(
                            des_loc,
                            remote_service_tooltip(svc, enable, ipc_loc)
                        ),
                        Ok(())
                    );
                    let (h, b, a) = remote_service_confirm_copy(svc, enable, ipc_loc);
                    for s in [h, b, a] {
                        assert_eq!(validate_single_language_copy(des_loc, s), Ok(()));
                    }
                }
            }
            for extra in [
                tr(ipc_loc, "当前无活跃网络连接可修改 DNS", "No active NetworkManager connection available"),
                tr(ipc_loc, "未安装 SSH 服务端 (sshd.service)，安装后可在此直接启停管理。", "SSH server (sshd.service) is not installed on this system."),
                tr(ipc_loc, "重启门户", "Restart Portal"),
                tr(ipc_loc, "重启用户态 xdg-desktop-portal.service 以恢复屏幕共享", "Restart user xdg-desktop-portal.service to recover screen sharing"),
                tr(ipc_loc, "桌面共享门户已重启。", "Desktop sharing portal restarted."),
                tr(ipc_loc, "蓝牙电量报告 (BlueZ 实验协议)", "Bluetooth Battery Reporting (BlueZ Experimental)"),
                tr(ipc_loc, "无线电量中心", "Battery Hub"),
                tr(ipc_loc, "前往性能与硬件工作台查看全部无线外设电量", "Open Wireless Device Batteries in Performance & Hardware"),
                tr(ipc_loc, "已开启蓝牙电量报告 (BlueZ 实验协议) 并重启蓝牙服务。", "Enabled Bluetooth battery reporting (BlueZ Experimental)."),
                tr(ipc_loc, "已关闭蓝牙电量报告 (BlueZ 实验协议)。", "Disabled Bluetooth battery reporting (BlueZ Experimental)."),
                tr(ipc_loc, "已取消 Polkit 授权，蓝牙电量配置未变更。", "Polkit authentication cancelled; BlueZ setting unchanged."),
            ] {
                assert_eq!(validate_single_language_copy(des_loc, extra), Ok(()));
            }
        }
    }
}
