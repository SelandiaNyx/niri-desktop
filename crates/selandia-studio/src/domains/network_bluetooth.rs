//! Domain 4 — 网络与蓝牙连接 (`NetworkBluetooth`):
//! - Live `NetworkManagerClient`: Wi-Fi radio switch, active connection & VPN/Tailscale telemetry card,
//!   signal-sorted SSID scan list with security badges (`WPA3`/`WPA2`/`802.1X`/`OPEN`) & connect/disconnect
//! - Live `BluezClient`: Bluetooth radio switch, scan button, and paired device cards with live
//!   `org.bluez.Battery1` percentage pills

use std::cell::Cell;
use std::rc::Rc;
use std::time::Duration;

use gtk4::prelude::*;
use selandia_sys::{
    BluetoothDeviceInfo, BluetoothSnapshot, BluezClient, NetworkManagerClient, NetworkStatus,
    WifiAccessPoint, WifiSecurity,
};

use crate::domains::{
    DomainCoordinator, build_domain_hero, build_section_card, configure_ellipsize,
    create_domain_scroller, safe_icon, set_pointer,
};
use crate::runtime::{StudioInitialData, StudioRuntime};

pub fn build_network_bluetooth_domain(
    runtime: &StudioRuntime,
    initial: &StudioInitialData,
    coord: &DomainCoordinator,
) -> gtk4::ScrolledWindow {
    let (scroller, page) = create_domain_scroller();

    let init_net_summary = match initial.network_status {
        Some(ref st) if st.connected => {
            let detail = st
                .active_ssid
                .as_deref()
                .unwrap_or(&st.primary_connection_type);
            format!("ONLINE · {detail}")
        }
        Some(_) => "DISCONNECTED".into(),
        None => "NetworkManager D-Bus".into(),
    };

    let (hero, hero_badge) = build_domain_hero(
        "DOMAIN 04",
        "网络与蓝牙连接",
        "NETWORKMANAGER WI-FI · VPN · BLUEZ PERIPHERALS",
        "纯异步 zbus 6.6 系统总线通信 · 信号排序 SSID 扫描与 WPA3 认证 · 蓝牙外设 org.bluez.Battery1 实时电量",
        &init_net_summary,
    );
    page.append(&hero);

    let suppress_nm_switch = Rc::new(Cell::new(false));
    let suppress_bt_switch = Rc::new(Cell::new(false));

    // ========================================================================
    // Card 1: NetworkManager Wi-Fi, Active Telemetry, VPN & Signal-Sorted SSIDs
    // ========================================================================
    let (net_card, net_actions, net_body) = build_section_card(
        "无线网络与全局链路状态",
        "WI-FI RADIO · ACTIVE TELEMETRY · VPN TUNNELS",
        Some("实时监控以太网 / Wi-Fi 主干路由、WireGuard/Tailscale 隧道及周围无线接入点信号质量"),
    );
    coord.register_card("net-wifi", &scroller, &net_card);

    let wifi_init_on = initial
        .network_status
        .as_ref()
        .is_none_or(|s| s.wifi_enabled);
    let wifi_switch_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    let wifi_sw_lbl = gtk4::Label::new(Some("Wi-Fi 射频"));
    wifi_sw_lbl.add_css_class("nyx-caption");
    let wifi_switch = gtk4::Switch::builder()
        .active(wifi_init_on)
        .valign(gtk4::Align::Center)
        .build();
    set_pointer(&wifi_switch);

    let scan_wifi_btn = gtk4::Button::with_label("⟳ 扫描 SSID");
    scan_wifi_btn.add_css_class("nyx-pill-btn");
    set_pointer(&scan_wifi_btn);

    let disconnect_wifi_btn = gtk4::Button::with_label("断开无线");
    disconnect_wifi_btn.add_css_class("nyx-pill-btn");
    set_pointer(&disconnect_wifi_btn);

    wifi_switch_box.append(&wifi_sw_lbl);
    wifi_switch_box.append(&wifi_switch);
    net_actions.append(&wifi_switch_box);
    net_actions.append(&scan_wifi_btn);
    net_actions.append(&disconnect_wifi_btn);

    // Active Connection & VPN Telemetry Card
    let telemetry_strip = gtk4::Box::new(gtk4::Orientation::Horizontal, 12);
    telemetry_strip.add_css_class("nyx-subcard");

    let net_icon = safe_icon(Some("network-wired-symbolic"), "network-wireless-symbolic");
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

    let vpn_badge = gtk4::Label::new(Some("VPN: STANDBY"));
    vpn_badge.add_css_class("nyx-badge");

    telemetry_strip.append(&net_icon);
    telemetry_strip.append(&net_meta_col);
    telemetry_strip.append(&vpn_badge);
    net_body.append(&telemetry_strip);

    let ssid_list_box = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    net_body.append(&ssid_list_box);

    let net_feedback_lbl = gtk4::Label::new(Some("就绪：点击任一 SSID 可直接激活已保存配置或输入 WPA2/WPA3 密钥连接"));
    net_feedback_lbl.add_css_class("nyx-caption");
    net_feedback_lbl.set_halign(gtk4::Align::Start);
    configure_ellipsize(&net_feedback_lbl, 92);
    net_body.append(&net_feedback_lbl);

    page.append(&net_card);

    // ========================================================================
    // Card 2: BlueZ Adapter & Paired Peripherals (`org.bluez.Battery1`)
    // ========================================================================
    let (bt_card, bt_actions, bt_body) = build_section_card(
        "蓝牙适配器与外设电量",
        "BLUEZ ADAPTER & BATTERY TELEMETRY",
        Some("单次 ObjectManager 原子读取适配器状态、配对音频/键鼠设备及 org.bluez.Battery1 电量百分比"),
    );
    coord.register_card("net-bluetooth", &scroller, &bt_card);

    let bt_init_on = initial
        .bluetooth
        .adapter
        .as_ref()
        .is_some_and(|a| a.powered);
    let bt_adapter_txt = initial
        .bluetooth
        .adapter
        .as_ref()
        .map(|a| format!("{} ({})", a.alias, a.address))
        .unwrap_or_else(|| "hci0 Adapter".into());

    let bt_adapter_badge = gtk4::Label::new(Some(&bt_adapter_txt));
    bt_adapter_badge.add_css_class("nyx-badge");

    let bt_sw_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    let bt_sw_lbl = gtk4::Label::new(Some("蓝牙电源"));
    bt_sw_lbl.add_css_class("nyx-caption");
    let bt_switch = gtk4::Switch::builder()
        .active(bt_init_on)
        .valign(gtk4::Align::Center)
        .build();
    set_pointer(&bt_switch);
    bt_sw_box.append(&bt_sw_lbl);
    bt_sw_box.append(&bt_switch);

    let bt_scan_btn = gtk4::ToggleButton::with_label("搜尋外设 Scan");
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

    // UI populators for NetworkManager & BlueZ
    type NetUiRenderer = Rc<dyn Fn(Option<&NetworkStatus>, &[WifiAccessPoint])>;
    let render_net_ui: NetUiRenderer = {
        let rt = runtime.clone();
        let hero_badge = hero_badge.clone();
        let net_primary_lbl = net_primary_lbl.clone();
        let net_sub_lbl = net_sub_lbl.clone();
        let vpn_badge = vpn_badge.clone();
        let wifi_switch = wifi_switch.clone();
        let suppress_nm = Rc::clone(&suppress_nm_switch);
        let ssid_list_box = ssid_list_box.clone();
        let feedback_lbl = net_feedback_lbl.clone();

        Rc::new(move |status_opt, aps| {
            if let Some(st) = status_opt {
                suppress_nm.set(true);
                wifi_switch.set_active(st.wifi_enabled);
                suppress_nm.set(false);

                let conn_title = if st.connected {
                    if let Some(ref ssid) = st.active_ssid {
                        format!("已连接无线网络: {ssid}")
                    } else if !st.primary_connection_type.is_empty() {
                        format!("已连接有线/主干链路: {}", st.primary_connection_type)
                    } else {
                        "全局互联网已连通 (Connected)".into()
                    }
                } else {
                    "网络未连接 (Disconnected)".into()
                };
                net_primary_lbl.set_text(&conn_title);
                net_sub_lbl.set_text(&format!(
                    "NMState: {}  ·  Connectivity: {}  ·  Wi-Fi HW: {}  ·  可见接入点: {}",
                    st.nm_state,
                    st.connectivity,
                    if st.wifi_hardware_enabled { "READY" } else { "RFKILL" },
                    aps.len()
                ));

                if st.vpn_active {
                    vpn_badge.set_text(&format!("VPN ACTIVE · {}", st.active_vpn_names.join(", ")));
                    vpn_badge.add_css_class("nyx-badge-ok");
                } else {
                    vpn_badge.set_text("VPN / Tailscale: STANDBY");
                    vpn_badge.remove_css_class("nyx-badge-ok");
                }

                hero_badge.set_text(if st.connected {
                    st.active_ssid
                        .as_deref()
                        .unwrap_or(&st.primary_connection_type)
                } else {
                    "OFFLINE"
                });
            } else {
                net_primary_lbl.set_text("NetworkManager 系统服务状态");
                net_sub_lbl.set_text("未能连接 org.freedesktop.NetworkManager 或当前处于离线沙盒");
            }

            rebuild_wifi_list(&ssid_list_box, aps, &rt, &feedback_lbl);
        })
    };

    let render_bt_ui: Rc<dyn Fn(&BluetoothSnapshot)> = {
        let rt = runtime.clone();
        let bt_badge = bt_adapter_badge.clone();
        let bt_sw = bt_switch.clone();
        let bt_scan = bt_scan_btn.clone();
        let suppress_bt = Rc::clone(&suppress_bt_switch);
        let devs_box = bt_devices_box.clone();

        Rc::new(move |snap| {
            suppress_bt.set(true);
            if let Some(ref ad) = snap.adapter {
                bt_badge.set_text(&format!("{} · {}", ad.alias, ad.address));
                bt_sw.set_active(ad.powered);
                bt_scan.set_active(ad.discovering);
            } else {
                bt_badge.set_text("未检测到蓝牙适配器");
                bt_sw.set_active(false);
            }
            suppress_bt.set(false);

            rebuild_bt_devices(&devs_box, &snap.devices, &rt, &bt_badge);
        })
    };

    render_net_ui(initial.network_status.as_ref(), &initial.wifi_aps);
    render_bt_ui(&initial.bluetooth);

    // Wire Wi-Fi Switch, Scan, Disconnect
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
            fb_lbl.set_text("正在触发无线网卡信道扫描…");
            let read_only = rt.read_only_mode;
            let render_done = Rc::clone(&render_n);
            let fb_done = fb_lbl.clone();
            rt.spawn_on_main(
                async move {
                    let nm = NetworkManagerClient::connect_system().await.ok()?;
                    if !read_only {
                        let _ = nm.request_wifi_scan().await;
                        tokio::time::sleep(Duration::from_millis(400)).await;
                    }
                    let st = nm.status().await.ok();
                    let aps = nm.list_access_points().await.unwrap_or_default();
                    Some((st, aps))
                },
                move |res| {
                    if let Some((st, aps)) = res {
                        fb_done.set_text(&format!("扫描完成：共发现 {} 个去重 SSID 接入点", aps.len()));
                        render_done(st.as_ref(), &aps);
                    }
                },
            );
        });
    }

    {
        let rt = runtime.clone();
        let render_n = Rc::clone(&render_net_ui);
        let fb_lbl = net_feedback_lbl.clone();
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
                        fb_done.set_text("已断开当前无线连接");
                        render_done(st.as_ref(), &aps);
                    }
                },
            );
        });
    }

    // Wire Bluetooth Switch & Discovery Scan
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
                    tokio::time::sleep(Duration::from_millis(350)).await;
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

fn clear_children(box_w: &gtk4::Box) {
    while let Some(c) = box_w.first_child() {
        box_w.remove(&c);
    }
}

fn security_badge_str(sec: WifiSecurity) -> &'static str {
    match sec {
        WifiSecurity::Open => "OPEN",
        WifiSecurity::Wep => "WEP",
        WifiSecurity::Wpa2 => "WPA2",
        WifiSecurity::Wpa3 => "WPA3-SAE",
        WifiSecurity::Enterprise => "802.1X",
    }
}

fn rebuild_wifi_list(
    container: &gtk4::Box,
    aps: &[WifiAccessPoint],
    rt: &StudioRuntime,
    feedback_lbl: &gtk4::Label,
) {
    clear_children(container);
    if aps.is_empty() {
        let empty = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
        empty.add_css_class("nyx-subcard");
        let lbl = gtk4::Label::new(Some(
            "当前无可见 Wi-Fi 列表（台式机正通过千兆/万兆有线连接，或无线网卡处于关闭状态）。",
        ));
        lbl.add_css_class("nyx-caption");
        lbl.set_xalign(0.0);
        lbl.set_wrap(true);
        empty.append(&lbl);
        container.append(&empty);
        return;
    }

    for ap in aps.iter().take(10) {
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

        let ssid_lbl = gtk4::Label::new(Some(&ap.ssid));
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

        let sec_badge = gtk4::Label::new(Some(security_badge_str(ap.security)));
        sec_badge.add_css_class("nyx-badge");
        if matches!(ap.security, WifiSecurity::Wpa3) {
            sec_badge.add_css_class("nyx-badge-accent");
        }

        let action_btn = gtk4::Button::with_label(if ap.active { "断开" } else { "连接" });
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

        // Optional inline passphrase revealer for WPA2/WPA3 networks
        let pass_revealer = gtk4::Revealer::builder()
            .transition_type(gtk4::RevealerTransitionType::SlideDown)
            .reveal_child(false)
            .build();
        let pass_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
        let pass_entry = gtk4::PasswordEntry::builder()
            .placeholder_text("输入 Wi-Fi WPA 密码（若已保存配置可直接留空点击确认）…")
            .show_peek_icon(true)
            .hexpand(true)
            .build();
        let confirm_conn_btn = gtk4::Button::with_label("确认连接");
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
                    move |_| fb_done.set_text("已断开无线网络"),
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
                        Some(_) => fb_done.set_text("已成功连接开放网络"),
                        None => fb_done.set_text("连接请求未完成，请检查无线状态"),
                    },
                );
            } else {
                rev_c.set_reveal_child(!rev_c.reveals_child());
            }
        });

        let ssid_for_psk = ap.ssid.clone();
        let rt_psk = rt.clone();
        let fb_psk = feedback_lbl.clone();
        let entry_psk = pass_entry.clone();
        let rev_psk = pass_revealer;
        confirm_conn_btn.connect_clicked(move |_| {
            if rt_psk.read_only_mode {
                return;
            }
            let pwd = entry_psk.text().to_string();
            let pwd_opt = if pwd.trim().is_empty() {
                None
            } else {
                Some(pwd)
            };
            let target = ssid_for_psk.clone();
            let fb_done = fb_psk.clone();
            rev_psk.set_reveal_child(false);
            fb_done.set_text(&format!("正在验证并激活 {target}…"));
            rt_psk.spawn_on_main(
                async move {
                    let nm = NetworkManagerClient::connect_system().await?;
                    nm.connect_wifi(&target, pwd_opt.as_deref()).await
                },
                move |res| match res {
                    Ok(path) => fb_done.set_text(&format!("✓ 已激活连接 ({path})")),
                    Err(e) => fb_done.set_text(&format!("连接失败: {e}")),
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
) {
    clear_children(container);
    if devices.is_empty() {
        let empty = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
        empty.add_css_class("nyx-subcard");
        let icon = safe_icon(Some("bluetooth-active-symbolic"), "network-wireless-symbolic");
        let lbl = gtk4::Label::new(Some(
            "暂无已配对蓝牙外设 — 开启蓝牙电源并点击【搜尋外设 Scan】即可发现附近的蓝牙耳机、手柄与键鼠（连接后自动显示 org.bluez.Battery1 电量胶囊）。",
        ));
        lbl.add_css_class("nyx-caption");
        lbl.set_xalign(0.0);
        lbl.set_wrap(true);
        lbl.set_hexpand(true);
        empty.append(&icon);
        empty.append(&lbl);
        container.append(&empty);
        return;
    }

    for dev in devices {
        let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
        row.add_css_class("nyx-subcard");
        if dev.connected {
            row.add_css_class("selected");
        }

        let icon = safe_icon(Some(&dev.icon), "bluetooth-active-symbolic");
        let text_col = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
        text_col.set_hexpand(true);

        let name_lbl = gtk4::Label::new(Some(&dev.name));
        name_lbl.add_css_class("nyx-nav-title");
        name_lbl.set_halign(gtk4::Align::Start);
        configure_ellipsize(&name_lbl, 36);

        let flags = format!(
            "{}  ·  {}{}",
            dev.address,
            if dev.paired { "已配对" } else { "新发现" },
            if dev.trusted { " · 受信任" } else { "" }
        );
        let sub_lbl = gtk4::Label::new(Some(&flags));
        sub_lbl.add_css_class("nyx-caption");
        sub_lbl.add_css_class("nyx-tabular");
        sub_lbl.set_halign(gtk4::Align::Start);

        text_col.append(&name_lbl);
        text_col.append(&sub_lbl);
        row.append(&icon);
        row.append(&text_col);

        if let Some(bat) = dev.battery_percent {
            let bat_pill = gtk4::Label::new(Some(&format!("󰥉 {bat}%")));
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
            "CONNECTED"
        } else {
            "STANDBY"
        }));
        state_badge.add_css_class("nyx-badge");
        if dev.connected {
            state_badge.add_css_class("nyx-badge-accent");
        }
        row.append(&state_badge);

        let conn_btn = gtk4::Button::with_label(if dev.connected { "断开" } else { "连接" });
        conn_btn.add_css_class("nyx-pill-btn");
        set_pointer(&conn_btn);

        let dev_path = dev.object_path.clone();
        let dev_name = dev.name.clone();
        let was_connected = dev.connected;
        let rt_c = rt.clone();
        let badge_c = status_badge.clone();

        conn_btn.connect_clicked(move |_| {
            if rt_c.read_only_mode {
                return;
            }
            let path = dev_path.clone();
            let name = dev_name.clone();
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
                        badge_done.set_text(&format!(
                            "{}: {}",
                            if was_connected { "已断开" } else { "已连接" },
                            name
                        ));
                    }
                },
            );
        });

        row.append(&conn_btn);
        container.append(&row);
    }
}
