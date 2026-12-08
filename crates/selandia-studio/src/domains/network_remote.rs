//! Domain 5 — Network, Bluetooth & Remote Access (`StudioTab::NetworkRemote`):
//! - Wi-Fi radio switch, Ethernet/VPN telemetry, signal-sorted SSID scan & inline connect
//! - Bluetooth adapter power, discovery scan & peripheral battery cards (`org.bluez.Battery1`)
//! - Remote & Sharing (`probe_remote_and_security`: `SSH`, `Tailscale`, Wayland Remote Desktop Portal)

use std::cell::Cell;
use std::rc::Rc;
use std::time::Duration;

use gtk4::prelude::*;
use selandia_design::tr;
use selandia_ipc::UiLocale;
use selandia_sys::{
    BluetoothDeviceInfo, BluetoothSnapshot, BluezClient, NetworkManagerClient, NetworkStatus,
    RemoteSecurityReport, WifiAccessPoint, WifiSecurity, probe_remote_and_security,
    systemctl_is_active,
};

use crate::domains::{
    DomainCoordinator, build_domain_hero, build_section_card, clear_box_children,
    configure_ellipsize, create_domain_scroller, safe_icon, set_pointer,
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
        None => tr(loc, "系统网络就绪", "Network Ready").to_string(),
    };

    let (hero, hero_badge) = build_domain_hero(
        tr(loc, "网络连接与远程协作", "CONNECTIVITY & REMOTE"),
        tr(loc, "网络与远程", "Network & Remote"),
        tr(
            loc,
            "管理以太网与 Wi-Fi 无线网络、VPN 隧道、Bluetooth 蓝牙外设电量以及 SSH、Tailscale 与屏幕共享状态。",
            "Manage Wi-Fi and Ethernet connections, VPN tunnels, Bluetooth peripherals, SSH, Tailscale, and remote desktop portals.",
        ),
        &init_net_summary,
    );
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
        .is_none_or(|s| s.wifi_enabled);
    let wifi_switch_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    let wifi_sw_lbl = gtk4::Label::new(Some(tr(loc, "Wi-Fi 开关", "Wi-Fi Radio")));
    wifi_sw_lbl.add_css_class("nyx-caption");
    let wifi_switch = gtk4::Switch::builder()
        .active(wifi_init_on)
        .valign(gtk4::Align::Center)
        .build();
    set_pointer(&wifi_switch);

    let scan_wifi_btn = gtk4::Button::with_label(tr(loc, "扫描热点", "Scan Wi-Fi"));
    scan_wifi_btn.add_css_class("nyx-pill-btn");
    set_pointer(&scan_wifi_btn);

    let disconnect_wifi_btn = gtk4::Button::with_label(tr(loc, "断开无线", "Disconnect"));
    disconnect_wifi_btn.add_css_class("nyx-pill-btn");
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

    page.append(&net_card);

    // ========================================================================
    // Card 2: Bluetooth Adapter & Paired Peripherals
    // ========================================================================
    let (bt_card, bt_actions, bt_body) = build_section_card(
        tr(loc, "Bluetooth 蓝牙设备与电量", "Bluetooth Devices & Battery"),
        Some(tr(
            loc,
            "控制蓝牙适配器电源、搜索周边设备并查看已连接无线外设的实时电量。",
            "Toggle Bluetooth adapter power, discover nearby peripherals, and view wireless battery levels.",
        )),
    );
    coord.register_card("net-bluetooth", &scroller, &bt_card);

    let bt_init_on = initial
        .bluetooth
        .adapter
        .as_ref()
        .is_some_and(|a| a.powered);
    let bt_adapter_badge = gtk4::Label::new(Some(tr(loc, "Bluetooth 适配器", "Bluetooth Adapter")));
    bt_adapter_badge.add_css_class("nyx-badge");

    let bt_sw_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    let bt_sw_lbl = gtk4::Label::new(Some(tr(loc, "蓝牙开关", "Bluetooth")));
    bt_sw_lbl.add_css_class("nyx-caption");
    let bt_switch = gtk4::Switch::builder()
        .active(bt_init_on)
        .valign(gtk4::Align::Center)
        .build();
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
    set_pointer(&bt_scan_btn);

    bt_actions.append(&bt_adapter_badge);
    bt_actions.append(&bt_sw_box);
    bt_actions.append(&bt_scan_btn);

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

    populate_remote_cards(&rem_cards_box, &initial.remote_security, true, loc);

    {
        let rt = runtime.clone();
        let box_c = rem_cards_box;
        refresh_rem_btn.connect_clicked(move |_| {
            let box_done = box_c.clone();
            rt.spawn_on_main(
                async move {
                    let (rep, portal_ok) = tokio::join!(
                        probe_remote_and_security(),
                        systemctl_is_active("xdg-desktop-portal.service", true)
                    );
                    (rep, portal_ok)
                },
                move |(rep, portal_ok)| {
                    populate_remote_cards(&box_done, &rep, portal_ok, loc);
                },
            );
        });
    }

    // UI populators for NetworkManager & BlueZ
    type NetUiRenderer = Rc<dyn Fn(Option<&NetworkStatus>, &[WifiAccessPoint])>;
    let render_net_ui: NetUiRenderer = {
        let rt = runtime.clone();
        let hero_badge = hero_badge;
        let net_primary_lbl = net_primary_lbl;
        let net_sub_lbl = net_sub_lbl;
        let vpn_badge = vpn_badge;
        let wifi_switch = wifi_switch.clone();
        let suppress_nm = Rc::clone(&suppress_nm_switch);
        let ssid_list_box = ssid_list_box;
        let feedback_lbl = net_feedback_lbl.clone();

        Rc::new(move |status_opt, aps| {
            if let Some(st) = status_opt {
                suppress_nm.set(true);
                wifi_switch.set_active(st.wifi_enabled);
                suppress_nm.set(false);

                if st.connected {
                    net_primary_lbl.set_text(tr(
                        loc,
                        "主干互联网连接正常",
                        "Internet Connection Active",
                    ));
                    hero_badge.set_text(tr(loc, "网络已连通", "Connected"));
                } else {
                    net_primary_lbl.set_text(tr(loc, "当前未连接网络", "Network Disconnected"));
                    hero_badge.set_text(tr(loc, "离线", "Offline"));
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
                    vpn_badge.set_text(tr(loc, "VPN：已连接", "VPN: Active"));
                    vpn_badge.add_css_class("nyx-badge-ok");
                } else {
                    vpn_badge.set_text(tr(loc, "VPN：待命", "VPN: Standby"));
                    vpn_badge.remove_css_class("nyx-badge-ok");
                }
            } else {
                net_primary_lbl.set_text(tr(loc, "系统网络服务", "System Network Service"));
                net_sub_lbl.set_text(tr(
                    loc,
                    "当前通过本地或有线接口通信。",
                    "Operating on local or wired network interfaces.",
                ));
            }

            rebuild_wifi_list(&ssid_list_box, aps, &rt, &feedback_lbl, loc);
        })
    };

    let render_bt_ui: Rc<dyn Fn(&BluetoothSnapshot)> = {
        let rt = runtime.clone();
        let bt_badge = bt_adapter_badge;
        let bt_sw = bt_switch.clone();
        let bt_scan = bt_scan_btn.clone();
        let suppress_bt = Rc::clone(&suppress_bt_switch);
        let devs_box = bt_devices_box;

        Rc::new(move |snap| {
            suppress_bt.set(true);
            if let Some(ref ad) = snap.adapter {
                match loc {
                    UiLocale::ZhCn => bt_badge.set_text(if ad.powered {
                        "蓝牙适配器已就绪"
                    } else {
                        "蓝牙适配器已关闭"
                    }),
                    UiLocale::EnUs => bt_badge.set_text(&ad.address),
                }
                bt_sw.set_active(ad.powered);
                bt_scan.set_active(ad.discovering);
            } else {
                bt_badge.set_text(tr(loc, "未检测到蓝牙硬件", "No Adapter"));
                bt_sw.set_active(false);
            }
            suppress_bt.set(false);
            rebuild_bt_devices(&devs_box, &snap.devices, &rt, &bt_badge, loc);
        })
    };

    render_net_ui(initial.network_status.as_ref(), &initial.wifi_aps);
    render_bt_ui(&initial.bluetooth);

    // Wire Wi-Fi & Bluetooth switches
    {
        let rt = runtime.clone();
        let sup = Rc::clone(&suppress_nm_switch);
        let render_n = Rc::clone(&render_net_ui);
        wifi_switch.connect_state_set(move |_, enabled| {
            if sup.get() || rt.read_only_mode {
                return glib::Propagation::Proceed;
            }
            let render_done = Rc::clone(&render_n);
            rt.spawn_on_main(
                async move {
                    let nm = NetworkManagerClient::connect_system().await.ok()?;
                    let _ = nm.set_wifi_enabled(enabled).await;
                    tokio::time::sleep(Duration::from_millis(250)).await;
                    let st = nm.status().await.ok();
                    let aps = if enabled {
                        nm.list_access_points().await.unwrap_or_default()
                    } else {
                        Vec::new()
                    };
                    Some((st, aps))
                },
                move |res| {
                    if let Some((st, aps)) = res {
                        render_done(st.as_ref(), &aps);
                    }
                },
            );
            glib::Propagation::Proceed
        });
    }
    {
        let rt = runtime.clone();
        let render_n = Rc::clone(&render_net_ui);
        let fb_lbl = net_feedback_lbl.clone();
        scan_wifi_btn.connect_clicked(move |_| {
            fb_lbl.set_text(tr(loc, "正在扫描周边无线热点…", "Scanning wireless channels..."));
            let read_only = rt.read_only_mode;
            let render_done = Rc::clone(&render_n);
            let fb_done = fb_lbl.clone();
            rt.spawn_on_main(
                async move {
                    let nm = NetworkManagerClient::connect_system().await.ok()?;
                    if !read_only {
                        let _ = nm.request_wifi_scan().await;
                        tokio::time::sleep(Duration::from_millis(380)).await;
                    }
                    let st = nm.status().await.ok();
                    let aps = nm.list_access_points().await.unwrap_or_default();
                    Some((st, aps))
                },
                move |res| {
                    if let Some((st, aps)) = res {
                        fb_done.set_text(&match loc {
                            UiLocale::ZhCn => format!("扫描完成，发现 {} 个无线网络。", aps.len()),
                            UiLocale::EnUs => format!("Scan complete: {} wireless networks found.", aps.len()),
                        });
                        render_done(st.as_ref(), &aps);
                    }
                },
            );
        });
    }
    {
        let rt = runtime.clone();
        let render_n = Rc::clone(&render_net_ui);
        let fb_lbl = net_feedback_lbl;
        disconnect_wifi_btn.connect_clicked(move |_| {
            if rt.read_only_mode {
                return;
            }
            let render_done = Rc::clone(&render_n);
            let fb_done = fb_lbl.clone();
            rt.spawn_on_main(
                async move {
                    let nm = NetworkManagerClient::connect_system().await.ok()?;
                    let _ = nm.disconnect_wifi().await;
                    let st = nm.status().await.ok();
                    let aps = nm.list_access_points().await.unwrap_or_default();
                    Some((st, aps))
                },
                move |res| {
                    if let Some((st, aps)) = res {
                        fb_done.set_text(tr(loc, "已断开无线连接。", "Disconnected wireless network."));
                        render_done(st.as_ref(), &aps);
                    }
                },
            );
        });
    }
    {
        let rt = runtime.clone();
        let sup = Rc::clone(&suppress_bt_switch);
        let render_b = Rc::clone(&render_bt_ui);
        bt_switch.connect_state_set(move |_, powered| {
            if sup.get() || rt.read_only_mode {
                return glib::Propagation::Proceed;
            }
            let render_done = Rc::clone(&render_b);
            rt.spawn_on_main(
                async move {
                    let bz = BluezClient::connect_system().await.ok()?;
                    let _ = bz.set_powered(powered).await;
                    tokio::time::sleep(Duration::from_millis(200)).await;
                    bz.snapshot().await.ok()
                },
                move |snap_opt| {
                    if let Some(ref s) = snap_opt {
                        render_done(s);
                    }
                },
            );
            glib::Propagation::Proceed
        });
    }
    {
        let rt = runtime.clone();
        let render_b = Rc::clone(&render_bt_ui);
        bt_scan_btn.connect_toggled(move |btn| {
            if rt.read_only_mode {
                return;
            }
            let active = btn.is_active();
            let render_done = Rc::clone(&render_b);
            rt.spawn_on_main(
                async move {
                    let bz = BluezClient::connect_system().await.ok()?;
                    let _ = bz.set_discovery(active).await;
                    tokio::time::sleep(Duration::from_millis(320)).await;
                    bz.snapshot().await.ok()
                },
                move |snap_opt| {
                    if let Some(ref s) = snap_opt {
                        render_done(s);
                    }
                },
            );
        });
    }

    scroller
}

fn populate_remote_cards(
    container: &gtk4::Box,
    rep: &RemoteSecurityReport,
    portal_ok: bool,
    locale: UiLocale,
) {
    clear_box_children(container);

    let items = [
        (
            "network-server-symbolic",
            tr(locale, "SSH 安全远程服务与密钥代理", "SSH Daemon & Key Agent"),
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
            },
            rep.sshd_active || rep.ssh_agent_socket_present,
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
            rep.tailscale_active,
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
            portal_ok,
        ),
    ];

    for (icon_name, title_txt, sub_txt, is_active) in items {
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

        let badge = gtk4::Label::new(Some(if is_active {
            tr(locale, "就绪", "Active")
        } else {
            tr(locale, "待机", "Standby")
        }));
        badge.add_css_class("nyx-badge");
        if is_active {
            badge.add_css_class("nyx-badge-ok");
        }

        row.append(&icon);
        row.append(&col);
        row.append(&badge);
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

fn rebuild_wifi_list(
    container: &gtk4::Box,
    aps: &[WifiAccessPoint],
    rt: &StudioRuntime,
    feedback_lbl: &gtk4::Label,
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
        action_btn.add_css_class("nyx-pill-btn");
        if ap.active {
            action_btn.add_css_class("active");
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

        action_btn.connect_clicked(move |_| {
            if is_active {
                if rt_c.read_only_mode {
                    return;
                }
                let fb_done = fb_c.clone();
                rt_c.spawn_on_main(
                    async move {
                        let nm = NetworkManagerClient::connect_system().await.ok()?;
                        nm.disconnect_wifi().await.ok()
                    },
                    move |_| fb_done.set_text(tr(locale, "已断开无线网络。", "Disconnected Wi-Fi.")),
                );
            } else if is_open {
                if rt_c.read_only_mode {
                    return;
                }
                let target = ssid_owned.clone();
                let fb_done = fb_c.clone();
                rt_c.spawn_on_main(
                    async move {
                        let nm = NetworkManagerClient::connect_system().await.ok()?;
                        nm.connect_wifi(&target, None).await.ok()
                    },
                    move |res| match res {
                        Some(_) => fb_done.set_text(tr(locale, "已连接开放网络。", "Connected.")),
                        None => fb_done.set_text(tr(locale, "连接未成功。", "Connection failed.")),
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
        confirm_conn_btn.connect_clicked(move |_| {
            if rt_psk.read_only_mode {
                return;
            }
            let pwd = entry_psk.text().to_string();
            let pwd_opt = if pwd.trim().is_empty() { None } else { Some(pwd) };
            let target = ssid_for_psk.clone();
            let fb_done = fb_psk.clone();
            rev_psk.set_reveal_child(false);
            fb_done.set_text(tr(locale, "正在验证并连接无线网络…", "Authenticating Wi-Fi..."));
            rt_psk.spawn_on_main(
                async move {
                    let nm = NetworkManagerClient::connect_system().await?;
                    nm.connect_wifi(&target, pwd_opt.as_deref()).await
                },
                move |res| match res {
                    Ok(_) => fb_done.set_text(tr(locale, "已成功激活无线连接。", "Wi-Fi connected.")),
                    Err(_) => fb_done.set_text(tr(locale, "认证失败，请检查密码。", "Authentication failed.")),
                },
            );
        });

        container.append(&card);
    }
}

fn rebuild_bt_devices(
    container: &gtk4::Box,
    devices: &[BluetoothDeviceInfo],
    rt: &StudioRuntime,
    status_badge: &gtk4::Label,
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
                dev.address,
                if dev.paired { "Paired" } else { "Discovered" }
            ),
        };
        let sub_lbl = gtk4::Label::new(Some(&flags));
        sub_lbl.add_css_class("nyx-caption");
        sub_lbl.add_css_class("nyx-tabular");
        sub_lbl.set_halign(gtk4::Align::Start);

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
        conn_btn.add_css_class("nyx-pill-btn");
        set_pointer(&conn_btn);

        let dev_path = dev.object_path.clone();
        let was_connected = dev.connected;
        let rt_c = rt.clone();
        let badge_c = status_badge.clone();

        conn_btn.connect_clicked(move |_| {
            if rt_c.read_only_mode {
                return;
            }
            let path = dev_path.clone();
            let badge_done = badge_c.clone();
            rt_c.spawn_on_main(
                async move {
                    let bz = BluezClient::connect_system().await.ok()?;
                    if was_connected {
                        bz.disconnect_device(&path).await.ok()
                    } else {
                        bz.connect_device(&path).await.ok()
                    }
                },
                move |res| {
                    if res.is_some() {
                        badge_done.set_text(if was_connected {
                            tr(locale, "已断开外设", "Disconnected")
                        } else {
                            tr(locale, "已连接外设", "Connected")
                        });
                    }
                },
            );
        });

        row.append(&conn_btn);
        container.append(&row);
    }
}
