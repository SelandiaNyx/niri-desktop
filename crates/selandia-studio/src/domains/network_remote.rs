//! Domain 5 — Network, Bluetooth & Remote Access (`StudioTab::NetworkRemote`):
//! - Wi-Fi radio switch, Ethernet/VPN telemetry, signal-sorted SSID scan & inline connect
//! - Bluetooth adapter power, discovery scan & peripheral battery cards (`org.bluez.Battery1`)
//! - Remote & Sharing (`probe_remote_and_security`: `SSH`, `Tailscale`, Wayland Remote Desktop Portal)

use std::cell::{Cell, RefCell};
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
    BadgeKind, DomainCoordinator, build_domain_hero, build_section_card, clear_box_children,
    configure_ellipsize, confirm_destructive, create_domain_scroller, safe_icon, set_badge_state,
    set_pointer,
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

    populate_remote_cards(&rem_cards_box, &initial.remote_security, None, loc);
    {
        let rt_init = runtime.clone();
        let box_init = rem_cards_box.clone();
        coord.spawn_scoped(
            &rt_init,
            async move {
                tokio::join!(
                    probe_remote_and_security(),
                    systemctl_is_active("xdg-desktop-portal.service", true)
                )
            },
            move |(rep, portal_ok)| {
                populate_remote_cards(&box_init, &rep, Some(portal_ok), loc);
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
            coord_c.spawn_scoped(
                &rt,
                async move {
                    let (rep, portal_ok) = tokio::join!(
                        probe_remote_and_security(),
                        systemctl_is_active("xdg-desktop-portal.service", true)
                    );
                    (rep, portal_ok)
                },
                move |(rep, portal_ok)| {
                    btn_done.set_sensitive(true);
                    populate_remote_cards(&box_done, &rep, Some(portal_ok), loc);
                },
            );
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

    // Wire Wi-Fi & Bluetooth switches
    {
        let rt = runtime.clone();
        let sup = Rc::clone(&suppress_nm_switch);
        let render_n = Rc::clone(&render_net_ui);
        let coord_c = coord.clone();
        wifi_switch.connect_state_set(move |sw, enabled| {
            if sup.get() || rt.read_only_mode {
                return glib::Propagation::Proceed;
            }
            sw.set_sensitive(false);
            let sw_done = sw.clone();
            let sup_done = Rc::clone(&sup);
            let render_done = Rc::clone(&render_n);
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
        let fb_lbl = net_feedback_lbl.clone();
        let coord_c = coord.clone();
        scan_wifi_btn.connect_clicked(move |btn| {
            btn.set_sensitive(false);
            fb_lbl.set_text(tr(loc, "正在扫描周边无线热点…", "Scanning wireless channels..."));
            let read_only = rt.read_only_mode;
            let render_done = Rc::clone(&render_n);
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
        let fb_lbl = net_feedback_lbl;
        let coord_c = coord.clone();
        disconnect_wifi_btn.connect_clicked(move |btn| {
            if rt.read_only_mode {
                return;
            }
            btn.set_sensitive(false);
            let btn_done = btn.clone();
            let render_done = Rc::clone(&render_n);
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

fn populate_remote_cards(
    container: &gtk4::Box,
    rep: &RemoteSecurityReport,
    portal_ok: Option<bool>,
    locale: UiLocale,
) {
    clear_box_children(container);

    let ssh_badge = if rep.sshd_active {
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
            ssh_badge,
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
        ),
    ];

    for (icon_name, title_txt, sub_txt, (badge_kind, badge_text)) in items {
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
        set_badge_state(&badge, badge_kind, badge_text);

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

type NetUiRendererSlot = Rc<RefCell<Option<Rc<dyn Fn(Option<&NetworkStatus>, &[WifiAccessPoint])>>>>;
type BtUiRendererSlot = Rc<RefCell<Option<Rc<dyn Fn(&BluetoothSnapshot)>>>>;

fn rebuild_wifi_list(
    container: &gtk4::Box,
    aps: &[WifiAccessPoint],
    rt: &StudioRuntime,
    feedback_lbl: &gtk4::Label,
    coord: &DomainCoordinator,
    net_slot: &NetUiRendererSlot,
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
}
