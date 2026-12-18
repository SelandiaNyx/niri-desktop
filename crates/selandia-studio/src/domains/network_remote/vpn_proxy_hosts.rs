//! Domain 5 Sub-tab 2 (`"vpn-proxy-hosts"`) — WireGuard/VPN Tunnels (`"net-vpn"`),
//! Isolated System Proxy (`"net-proxy"`), and Visual `/etc/hosts` Custom Entries (`"net-hosts"`).
//!
//! - **Owns**:
//!   1. Card `"net-vpn"`: Live WireGuard kernel interface & peer telemetry
//!      (`probe_wireguard_interfaces`, graceful `/sys/class/net` fallback without root) plus
//!      NetworkManager `wireguard` / `vpn` / `tun` profile connect, disconnect, and autoconnect
//!      controls.
//!   2. Card `"net-proxy"`: Isolated `~/.config/environment.d/60-selandia-proxy.conf` manager
//!      (`probe_system_proxy_config` / `apply_system_proxy_config`) with strict URL/host/port &
//!      `NO_PROXY` validation and clean drop-in removal when disabled.
//!   3. Card `"net-hosts"`: Lossless visual manager for `# BEGIN SELANDIA HOSTS` ..
//!      `# END SELANDIA HOSTS` inside `/etc/hosts` (`probe_etc_hosts_entries`,
//!      `apply_etc_hosts_entries_via_polkit` with pre-write backup & confirmation).
//! - **Does NOT own**: Wi-Fi / DNS presets (`wifi_interfaces.rs`), Bluetooth (`bluetooth_devices.rs`),
//!   or SSH/Tailscale/Portal (`remote_services.rs`).
//! - **Fault-isolation & safety boundaries**: Never mutates sibling `environment.d` files or
//!   non-marker `/etc/hosts` lines; never triggers `pkexec` or writes configs in `read_only_mode`.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk4::prelude::*;
use selandia_design::tr;
use selandia_ipc::UiLocale;
use selandia_sys::{
    CustomHostEntry, HostsEntriesSnapshot, NmSavedConnection, SystemOpsError, SystemProxyConfig,
    WireGuardInterfaceInfo, apply_etc_hosts_entries_via_polkit, apply_system_proxy_config,
    parse_hostnames_input, probe_etc_hosts_entries, probe_nm_saved_connections,
    probe_system_proxy_config, probe_wireguard_interfaces, set_nm_connection_active,
    set_nm_connection_autoconnect, validate_custom_host_entry, validate_hosts_ip,
    validate_system_proxy_config,
};

use super::NetSyncHooks;
use super::wifi_interfaces::connection_type_label;
use crate::domains::{
    BadgeKind, DomainCoordinator, build_section_card, clear_box_children, configure_ellipsize,
    confirm_destructive, labeled_field, safe_icon, set_badge_state, set_pointer,
};
use crate::i18n_helpers::format_bytes_compact;
use crate::runtime::StudioRuntime;

// ============================================================================
// Card 1: WireGuard & VPN Tunnels (`"net-vpn"`)
// ============================================================================

/// Build Card `"net-vpn"` for WireGuard kernel telemetry & VPN NetworkManager profiles.
pub(super) fn build_vpn_wireguard_card(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    sync_hooks: &NetSyncHooks,
    loc: UiLocale,
) -> gtk4::Box {
    let (card, actions, body) = build_section_card(
        tr(loc, "VPN 与 WireGuard 隧道", "VPN & WireGuard Tunnels"),
        Some(tr(
            loc,
            "实时检视内核 WireGuard 接口与对端流量，并一键启停已保存的 WireGuard 或 OpenVPN 隧道配置。",
            "Inspect live WireGuard kernel interfaces and peers, and toggle saved WireGuard or OpenVPN profiles.",
        )),
    );

    let status_badge = gtk4::Label::new(Some(tr(loc, "探测中…", "Probing…")));
    status_badge.add_css_class("nyx-badge");
    status_badge.add_css_class("nyx-tabular");

    let refresh_btn = gtk4::Button::with_label(tr(loc, "刷新状态", "Refresh"));
    refresh_btn.add_css_class("nyx-pill-btn");
    set_pointer(&refresh_btn);

    actions.append(&status_badge);
    actions.append(&refresh_btn);

    let wg_hdr = gtk4::Label::new(Some(tr(
        loc,
        "内核 WireGuard 接口与对端节点",
        "WireGuard Kernel Interfaces & Peers",
    )));
    wg_hdr.add_css_class("nyx-nav-title");
    wg_hdr.set_halign(gtk4::Align::Start);
    body.append(&wg_hdr);

    let wg_box = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    {
        let loading = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
        loading.add_css_class("nyx-subcard");
        let lbl = gtk4::Label::new(Some(tr(
            loc,
            "正在探测 WireGuard 内核接口与隧道状态…",
            "Probing WireGuard interfaces and peers...",
        )));
        lbl.add_css_class("nyx-caption");
        loading.append(&lbl);
        wg_box.append(&loading);
    }
    body.append(&wg_box);

    let sep = gtk4::Separator::new(gtk4::Orientation::Horizontal);
    sep.set_margin_top(4);
    sep.set_margin_bottom(2);
    body.append(&sep);

    let nm_vpn_hdr = gtk4::Label::new(Some(tr(
        loc,
        "NetworkManager VPN 与隧道配置",
        "Saved VPN & Tunnel Profiles",
    )));
    nm_vpn_hdr.add_css_class("nyx-nav-title");
    nm_vpn_hdr.set_halign(gtk4::Align::Start);
    body.append(&nm_vpn_hdr);

    let nm_vpn_box = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    body.append(&nm_vpn_box);

    type VpnRenderer = Rc<dyn Fn(&[WireGuardInterfaceInfo], &[NmSavedConnection])>;
    type VpnRenderSlot = Rc<RefCell<Option<VpnRenderer>>>;
    let render_slot: VpnRenderSlot = Rc::new(RefCell::new(None));

    let refresh_vpn: Rc<dyn Fn()> = {
        let rt_r = runtime.clone();
        let coord_r = coord.clone();
        let btn_r = refresh_btn.clone();
        let slot_r = Rc::clone(&render_slot);
        Rc::new(move || {
            btn_r.set_sensitive(false);
            let btn_done = btn_r.clone();
            let slot_done = Rc::clone(&slot_r);
            coord_r.spawn_scoped(
                &rt_r,
                async move {
                    tokio::join!(probe_wireguard_interfaces(), probe_nm_saved_connections())
                },
                move |(wg_ifaces, nm_conns)| {
                    btn_done.set_sensitive(true);
                    if let Some(ref f) = *slot_done.borrow() {
                        f(&wg_ifaces, &nm_conns);
                    }
                },
            );
        })
    };
    *sync_hooks.refresh_vpn.borrow_mut() = Some(Rc::clone(&refresh_vpn));

    let render_vpn: VpnRenderer = {
        let wg_w = wg_box;
        let nm_w = nm_vpn_box;
        let badge_w = status_badge;
        let rt_c = runtime.clone();
        let coord_c = coord.clone();
        let hooks_c = sync_hooks.clone();
        let ref_self = Rc::clone(&refresh_vpn);

        Rc::new(move |wg_ifaces, nm_conns| {
            let vpn_profiles: Vec<&NmSavedConnection> = nm_conns
                .iter()
                .filter(|c| c.is_vpn_or_tunnel)
                .collect();
            let active_count = wg_ifaces
                .iter()
                .filter(|w| w.operstate.eq_ignore_ascii_case("up"))
                .count()
                .max(vpn_profiles.iter().filter(|c| c.is_active).count());

            let badge_txt = format_vpn_active_badge(active_count, loc);
            set_badge_state(
                &badge_w,
                if active_count > 0 {
                    BadgeKind::Ok
                } else {
                    BadgeKind::Neutral
                },
                &badge_txt,
            );

            clear_box_children(&wg_w);
            if wg_ifaces.is_empty() {
                let empty = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
                empty.add_css_class("nyx-subcard");
                let lbl = gtk4::Label::new(Some(tr(
                    loc,
                    "当前未检测到活跃的 WireGuard 内核接口。",
                    "No active WireGuard kernel interfaces detected.",
                )));
                lbl.add_css_class("nyx-caption");
                lbl.set_wrap(true);
                lbl.set_xalign(0.0);
                empty.append(&lbl);
                wg_w.append(&empty);
            } else {
                for iface in wg_ifaces {
                    let iface_card = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
                    iface_card.add_css_class("nyx-subcard");
                    let is_up = iface.operstate.eq_ignore_ascii_case("up");
                    if is_up {
                        iface_card.add_css_class("selected");
                    }

                    let top = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
                    let icon = safe_icon(Some("network-vpn-symbolic"), "network-wired-symbolic");
                    let dev_lbl = gtk4::Label::new(Some(&iface.interface));
                    dev_lbl.add_css_class("nyx-nav-title");
                    dev_lbl.add_css_class("nyx-tabular");
                    dev_lbl.add_css_class("nyx-user-content");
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
                        let port_txt = match loc {
                            UiLocale::ZhCn => format!("端口 {port}"),
                            UiLocale::EnUs => format!("Port {port}"),
                        };
                        let port_badge = gtk4::Label::new(Some(&port_txt));
                        port_badge.add_css_class("nyx-badge");
                        port_badge.add_css_class("nyx-tabular");
                        top.append(&port_badge);
                    }

                    if let Some(ref pk) = iface.public_key {
                        let pk_lbl = gtk4::Label::new(Some(pk));
                        pk_lbl.add_css_class("nyx-caption");
                        pk_lbl.add_css_class("nyx-tabular");
                        pk_lbl.add_css_class("nyx-user-content");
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
                        lim_lbl.add_css_class("nyx-caption");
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
                        no_peer.add_css_class("nyx-caption");
                        no_peer.set_halign(gtk4::Align::Start);
                        iface_card.append(&no_peer);
                    } else {
                        for peer in &iface.peers {
                            let peer_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
                            let ep = peer
                                .endpoint
                                .as_deref()
                                .unwrap_or("—");
                            let ips = if peer.allowed_ips.is_empty() {
                                "—".to_string()
                            } else {
                                peer.allowed_ips.join(", ")
                            };
                            let summary = format!(
                                "{} · {} · ↓{} / ↑{}",
                                ep,
                                ips,
                                format_bytes_compact(peer.rx_bytes),
                                format_bytes_compact(peer.tx_bytes),
                            );
                            let peer_lbl = gtk4::Label::new(Some(&summary));
                            peer_lbl.add_css_class("nyx-caption");
                            peer_lbl.add_css_class("nyx-tabular");
                            peer_lbl.add_css_class("nyx-user-content");
                            peer_lbl.set_halign(gtk4::Align::Start);
                            peer_lbl.set_tooltip_text(Some(&peer.public_key));
                            configure_ellipsize(&peer_lbl, 86);
                            peer_row.append(&peer_lbl);
                            iface_card.append(&peer_row);
                        }
                    }

                    wg_w.append(&iface_card);
                }
            }

            clear_box_children(&nm_w);
            if vpn_profiles.is_empty() {
                let empty = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
                empty.add_css_class("nyx-subcard");
                let lbl = gtk4::Label::new(Some(tr(
                    loc,
                    "暂未检测到已保存的 VPN 或 WireGuard 隧道配置；导入配置后可在此一键启停。",
                    "No saved VPN or WireGuard NetworkManager profiles found yet.",
                )));
                lbl.add_css_class("nyx-caption");
                lbl.set_xalign(0.0);
                lbl.set_wrap(true);
                empty.append(&lbl);
                nm_w.append(&empty);
                return;
            }

            for conn in vpn_profiles {
                let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
                row.add_css_class("nyx-subcard");
                if conn.is_active {
                    row.add_css_class("selected");
                }

                let icon = safe_icon(Some("network-vpn-symbolic"), "network-wired-symbolic");
                let col = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
                col.set_hexpand(true);

                let top = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
                let name_lbl = gtk4::Label::new(Some(&conn.name));
                name_lbl.add_css_class("nyx-nav-title");
                name_lbl.add_css_class("nyx-user-content");
                name_lbl.set_halign(gtk4::Align::Start);
                name_lbl.set_tooltip_text(Some(&conn.uuid));
                configure_ellipsize(&name_lbl, 34);

                let type_badge = gtk4::Label::new(Some(connection_type_label(&conn.conn_type, loc)));
                type_badge.add_css_class("nyx-badge");

                let st_badge = gtk4::Label::new(None);
                set_badge_state(
                    &st_badge,
                    if conn.is_active {
                        BadgeKind::Ok
                    } else {
                        BadgeKind::Neutral
                    },
                    if conn.is_active {
                        tr(loc, "已连接", "Active")
                    } else {
                        tr(loc, "未连接", "Standby")
                    },
                );

                top.append(&name_lbl);
                top.append(&type_badge);
                top.append(&st_badge);
                col.append(&top);

                if let Some(ref dev) = conn.device {
                    let dev_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
                    let dev_prefix = gtk4::Label::new(Some(tr(loc, "隧道接口：", "Interface:")));
                    dev_prefix.add_css_class("nyx-caption");
                    let dev_val = gtk4::Label::new(Some(dev));
                    dev_val.add_css_class("nyx-caption");
                    dev_val.add_css_class("nyx-tabular");
                    dev_val.add_css_class("nyx-user-content");
                    dev_row.append(&dev_prefix);
                    dev_row.append(&dev_val);
                    col.append(&dev_row);
                }

                row.append(&icon);
                row.append(&col);

                let ac_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 5);
                let ac_lbl = gtk4::Label::new(Some(tr(loc, "自动连接", "Autoconnect")));
                ac_lbl.add_css_class("nyx-caption");
                let ac_sw = gtk4::Switch::builder()
                    .active(conn.autoconnect)
                    .state(conn.autoconnect)
                    .sensitive(!rt_c.read_only_mode)
                    .valign(gtk4::Align::Center)
                    .build();
                ac_sw.update_relation(&[gtk4::accessible::Relation::LabelledBy(&[
                    ac_lbl.upcast_ref()
                ])]);
                set_pointer(&ac_sw);
                ac_box.append(&ac_lbl);
                ac_box.append(&ac_sw);
                row.append(&ac_box);

                let syncing_ac = Rc::new(Cell::new(false));
                {
                    let uuid_ac = conn.uuid.clone();
                    let rt_ac = rt_c.clone();
                    let coord_ac = coord_c.clone();
                    let hooks_ac = hooks_c.clone();
                    let ref_ac = Rc::clone(&ref_self);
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
                        let ref_done = Rc::clone(&ref_ac);
                        let uuid_run = uuid_ac.clone();
                        coord_ac.spawn_scoped(
                            &rt_ac,
                            async move { set_nm_connection_autoconnect(&uuid_run, want).await },
                            move |res| {
                                sw_done.set_sensitive(true);
                                sync_done.set(true);
                                match res {
                                    Ok(()) => {
                                        sw_done.set_active(want);
                                        sw_done.set_state(want);
                                        ref_done();
                                        hooks_done.trigger_profiles();
                                    }
                                    Err(err) => {
                                        sw_done.set_active(!want);
                                        sw_done.set_state(!want);
                                        coord_done.toast(&match loc {
                                            UiLocale::ZhCn => format!("修改自动连接失败：{err}"),
                                            UiLocale::EnUs => {
                                                format!("Failed updating autoconnect: {err}")
                                            }
                                        });
                                    }
                                }
                                sync_done.set(false);
                            },
                        );
                        glib::Propagation::Stop
                    });
                }

                let btn = gtk4::Button::with_label(if conn.is_active {
                    tr(loc, "断开", "Disconnect")
                } else {
                    tr(loc, "连接", "Connect")
                });
                if conn.is_active {
                    btn.add_css_class("nyx-action-danger");
                } else {
                    btn.add_css_class("nyx-pill-btn");
                }
                btn.set_valign(gtk4::Align::Center);
                btn.set_sensitive(!rt_c.read_only_mode);
                set_pointer(&btn);
                {
                    let uuid_tg = conn.uuid.clone();
                    let name_tg = conn.name.clone();
                    let want_up = !conn.is_active;
                    let rt_tg = rt_c.clone();
                    let coord_tg = coord_c.clone();
                    let hooks_tg = hooks_c.clone();
                    let ref_tg = Rc::clone(&ref_self);

                    btn.connect_clicked(move |b| {
                        if rt_tg.read_only_mode {
                            return;
                        }
                        b.set_sensitive(false);
                        let b_done = b.clone();
                        let coord_done = coord_tg.clone();
                        let hooks_done = hooks_tg.clone();
                        let ref_done = Rc::clone(&ref_tg);
                        let uuid_run = uuid_tg.clone();
                        let name_disp = name_tg.clone();
                        coord_tg.spawn_scoped(
                            &rt_tg,
                            async move { set_nm_connection_active(&uuid_run, want_up).await },
                            move |res| {
                                b_done.set_sensitive(true);
                                match res {
                                    Ok(()) => {
                                        coord_done.toast(&match (want_up, loc) {
                                            (true, UiLocale::ZhCn) => {
                                                format!("已启动隧道“{name_disp}”。")
                                            }
                                            (false, UiLocale::ZhCn) => {
                                                format!("已断开隧道“{name_disp}”。")
                                            }
                                            (true, UiLocale::EnUs) => {
                                                format!("Connected tunnel \"{name_disp}\".")
                                            }
                                            (false, UiLocale::EnUs) => {
                                                format!("Disconnected tunnel \"{name_disp}\".")
                                            }
                                        });
                                        ref_done();
                                        hooks_done.trigger_profiles();
                                        hooks_done.trigger_interfaces();
                                    }
                                    Err(err) => {
                                        coord_done.toast(&match loc {
                                            UiLocale::ZhCn => format!("隧道切换失败：{err}"),
                                            UiLocale::EnUs => {
                                                format!("Failed toggling VPN tunnel: {err}")
                                            }
                                        });
                                    }
                                }
                            },
                        );
                    });
                }
                row.append(&btn);
                nm_w.append(&row);
            }
        })
    };

    *render_slot.borrow_mut() = Some(render_vpn);
    refresh_vpn();
    {
        let rf = Rc::clone(&refresh_vpn);
        refresh_btn.connect_clicked(move |_| rf());
    }

    card
}

// ============================================================================
// Card 2: Isolated System Proxy (`"net-proxy"`)
// ============================================================================

/// Build Card `"net-proxy"` managing `~/.config/environment.d/60-selandia-proxy.conf`.
pub(super) fn build_proxy_card(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    loc: UiLocale,
) -> gtk4::Box {
    let (card, actions, body) = build_section_card(
        tr(loc, "系统代理配置", "Isolated System Proxy"),
        Some(tr(
            loc,
            "通过独立配置文件 ~/.config/environment.d/60-selandia-proxy.conf 管理代理环境变量，停用时自动清理且零影响其他配置。",
            "Manage session HTTP/HTTPS/SOCKS5/NO_PROXY via isolated ~/.config/environment.d/60-selandia-proxy.conf (removed cleanly when disabled).",
        )),
    );

    let state_badge = gtk4::Label::new(Some(tr(loc, "探测中…", "Probing…")));
    state_badge.add_css_class("nyx-badge");

    let sw_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    let sw_lbl = gtk4::Label::new(Some(tr(loc, "启用代理", "Proxy Active")));
    sw_lbl.add_css_class("nyx-caption");
    let enable_switch = gtk4::Switch::builder()
        .active(false)
        .sensitive(false)
        .valign(gtk4::Align::Center)
        .build();
    enable_switch.update_relation(&[gtk4::accessible::Relation::LabelledBy(&[
        sw_lbl.upcast_ref()
    ])]);
    set_pointer(&enable_switch);
    sw_box.append(&sw_lbl);
    sw_box.append(&enable_switch);

    actions.append(&state_badge);
    actions.append(&sw_box);

    let grid = gtk4::Grid::builder()
        .column_spacing(12)
        .row_spacing(10)
        .column_homogeneous(true)
        .hexpand(true)
        .build();

    let http_entry = gtk4::Entry::builder()
        .placeholder_text(tr(
            loc,
            "输入 HTTP 代理地址与端口",
            "http://127.0.0.1:7890",
        ))
        .hexpand(true)
        .build();
    let https_entry = gtk4::Entry::builder()
        .placeholder_text(tr(
            loc,
            "输入 HTTPS 代理地址与端口",
            "http://127.0.0.1:7890",
        ))
        .hexpand(true)
        .build();
    let all_entry = gtk4::Entry::builder()
        .placeholder_text(tr(
            loc,
            "输入 SOCKS5 或通用代理地址与端口",
            "socks5h://127.0.0.1:1080",
        ))
        .hexpand(true)
        .build();
    let no_proxy_entry = gtk4::Entry::builder()
        .placeholder_text(tr(
            loc,
            "输入逗号分隔的免代理域名或网段",
            "localhost,127.0.0.1,::1,.local",
        ))
        .hexpand(true)
        .build();

    for e in [&http_entry, &https_entry, &all_entry, &no_proxy_entry] {
        e.set_sensitive(!runtime.read_only_mode);
        if runtime.read_only_mode {
            e.set_tooltip_text(Some(tr(loc, "只读预览模式", "Read-only preview")));
        }
    }

    grid.attach(
        &labeled_field(
            tr(loc, "HTTP 代理地址", "HTTP Proxy (HTTP_PROXY)"),
            &http_entry,
        ),
        0,
        0,
        1,
        1,
    );
    grid.attach(
        &labeled_field(
            tr(loc, "HTTPS 代理地址", "HTTPS Proxy (HTTPS_PROXY)"),
            &https_entry,
        ),
        1,
        0,
        1,
        1,
    );
    grid.attach(
        &labeled_field(
            tr(loc, "SOCKS5 全局代理", "SOCKS5 / All Proxy (ALL_PROXY)"),
            &all_entry,
        ),
        0,
        1,
        1,
        1,
    );
    grid.attach(
        &labeled_field(
            tr(loc, "免代理直连列表", "Bypass List (NO_PROXY)"),
            &no_proxy_entry,
        ),
        1,
        1,
        1,
        1,
    );
    body.append(&grid);

    let action_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let feedback_lbl = gtk4::Label::new(Some(tr(
        loc,
        "修改仅作用于独立代理配置片段，新启动应用或重新登录会话后全面生效。",
        "Changes apply solely to the isolated environment.d drop-in for newly launched apps and future logins.",
    )));
    feedback_lbl.add_css_class("nyx-caption");
    feedback_lbl.set_hexpand(true);
    feedback_lbl.set_halign(gtk4::Align::Start);
    feedback_lbl.set_xalign(0.0);
    feedback_lbl.set_wrap(true);

    let disable_btn = gtk4::Button::with_label(tr(loc, "停用并移除配置", "Disable & Remove"));
    disable_btn.add_css_class("nyx-action-danger");
    disable_btn.set_sensitive(!runtime.read_only_mode);
    set_pointer(&disable_btn);

    let save_btn = gtk4::Button::with_label(tr(loc, "保存并应用", "Save & Apply"));
    save_btn.add_css_class("nyx-action-primary");
    save_btn.set_sensitive(!runtime.read_only_mode);
    set_pointer(&save_btn);

    action_row.append(&feedback_lbl);
    action_row.append(&disable_btn);
    action_row.append(&save_btn);
    body.append(&action_row);

    let syncing_sw = Rc::new(Cell::new(false));

    type ProxyUiApplier = Rc<dyn Fn(&SystemProxyConfig, bool)>;
    let apply_ui: ProxyUiApplier = {
        let badge_w = state_badge;
        let sw_w = enable_switch.clone();
        let sync_w = Rc::clone(&syncing_sw);
        let http_w = http_entry.clone();
        let https_w = https_entry.clone();
        let all_w = all_entry.clone();
        let no_w = no_proxy_entry.clone();
        let dis_w = disable_btn.clone();
        let ro = runtime.read_only_mode;

        Rc::new(move |cfg: &SystemProxyConfig, populate_fields: bool| {
            sync_w.set(true);
            sw_w.set_active(cfg.enabled);
            sw_w.set_state(cfg.enabled);
            sw_w.set_sensitive(!ro);
            sync_w.set(false);

            dis_w.set_sensitive(!ro && cfg.enabled);

            if cfg.enabled {
                set_badge_state(&badge_w, BadgeKind::Ok, tr(loc, "已启用", "Active"));
            } else {
                set_badge_state(&badge_w, BadgeKind::Neutral, tr(loc, "未启用", "Disabled"));
            }

            if populate_fields {
                http_w.set_text(&cfg.http_proxy);
                https_w.set_text(&cfg.https_proxy);
                all_w.set_text(&cfg.all_proxy);
                no_w.set_text(&cfg.no_proxy);
            }
        })
    };

    // Initial async probe
    {
        let applier = Rc::clone(&apply_ui);
        coord.spawn_scoped(
            runtime,
            async move {
                tokio::task::spawn_blocking(probe_system_proxy_config)
                    .await
                    .unwrap_or_default()
            },
            move |cfg| applier(&cfg, true),
        );
    }

    let collect_from_entries = {
        let http_w = http_entry.clone();
        let https_w = https_entry.clone();
        let all_w = all_entry.clone();
        let no_w = no_proxy_entry.clone();
        move |enabled: bool| -> SystemProxyConfig {
            SystemProxyConfig {
                enabled,
                http_proxy: http_w.text().trim().to_string(),
                https_proxy: https_w.text().trim().to_string(),
                all_proxy: all_w.text().trim().to_string(),
                no_proxy: no_w.text().trim().to_string(),
            }
        }
    };

    let clear_entry_errors = {
        let http_w = http_entry.clone();
        let https_w = https_entry.clone();
        let all_w = all_entry.clone();
        let no_w = no_proxy_entry.clone();
        move || {
            for e in [&http_w, &https_w, &all_w, &no_w] {
                e.remove_css_class("error");
            }
        }
    };

    // Save & Apply button (always enables with validated URLs)
    {
        let rt_s = runtime.clone();
        let coord_s = coord.clone();
        let collect = collect_from_entries.clone();
        let clear_err = clear_entry_errors.clone();
        let fb_s = feedback_lbl.clone();
        let applier = Rc::clone(&apply_ui);
        let http_w = http_entry.clone();
        let https_w = https_entry.clone();
        let all_w = all_entry.clone();
        let no_w = no_proxy_entry.clone();

        save_btn.connect_clicked(move |btn| {
            if rt_s.read_only_mode {
                return;
            }
            clear_err();
            fb_s.remove_css_class("error");
            let candidate = collect(true);
            let validated = match validate_system_proxy_config(&candidate) {
                Ok(v) => v,
                Err(err) => {
                    let msg_str = err.to_string();
                    if msg_str.contains("NO_PROXY") {
                        no_w.add_css_class("error");
                    } else if candidate.http_proxy.is_empty()
                        && candidate.https_proxy.is_empty()
                        && candidate.all_proxy.is_empty()
                    {
                        http_w.add_css_class("error");
                    } else {
                        for w in [&http_w, &https_w, &all_w] {
                            let t = w.text();
                            if !t.trim().is_empty()
                                && selandia_sys::validate_proxy_url(&t).is_err()
                            {
                                w.add_css_class("error");
                            }
                        }
                    }
                    fb_s.add_css_class("error");
                    let err_msg = match loc {
                        UiLocale::ZhCn => format!("代理参数校验失败：{err}"),
                        UiLocale::EnUs => format!("Invalid proxy settings: {err}"),
                    };
                    fb_s.set_text(&err_msg);
                    coord_s.toast(&err_msg);
                    return;
                }
            };

            btn.set_sensitive(false);
            let btn_done = btn.clone();
            let fb_done = fb_s.clone();
            let coord_done = coord_s.clone();
            let applier_done = Rc::clone(&applier);
            let cfg_run = validated.clone();

            coord_s.spawn_scoped(
                &rt_s,
                async move {
                    tokio::task::spawn_blocking(move || apply_system_proxy_config(&cfg_run))
                        .await
                        .map_err(|e| SystemOpsError::CommandFailed(e.to_string()))?
                },
                move |res| {
                    btn_done.set_sensitive(true);
                    match res {
                        Ok(()) => {
                            applier_done(&validated, true);
                            let msg = tr(
                                loc,
                                "已写入 ~/.config/environment.d/60-selandia-proxy.conf 并启用系统代理。",
                                "Saved ~/.config/environment.d/60-selandia-proxy.conf and enabled proxy.",
                            );
                            fb_done.remove_css_class("error");
                            fb_done.set_text(msg);
                            coord_done.toast(msg);
                        }
                        Err(err) => {
                            fb_done.add_css_class("error");
                            let msg = match loc {
                                UiLocale::ZhCn => format!("保存代理配置失败：{err}"),
                                UiLocale::EnUs => format!("Failed saving proxy drop-in: {err}"),
                            };
                            fb_done.set_text(&msg);
                            coord_done.toast(&msg);
                        }
                    }
                },
            );
        });
    }

    // Disable & Remove button
    {
        let rt_d = runtime.clone();
        let coord_d = coord.clone();
        let collect = collect_from_entries.clone();
        let clear_err = clear_entry_errors.clone();
        let fb_d = feedback_lbl.clone();
        let applier = Rc::clone(&apply_ui);

        disable_btn.connect_clicked(move |btn| {
            if rt_d.read_only_mode {
                return;
            }
            clear_err();
            fb_d.remove_css_class("error");
            btn.set_sensitive(false);
            let snapshot = collect(false);
            let btn_done = btn.clone();
            let fb_done = fb_d.clone();
            let coord_done = coord_d.clone();
            let applier_done = Rc::clone(&applier);

            coord_d.spawn_scoped(
                &rt_d,
                async move {
                    tokio::task::spawn_blocking(move || {
                        apply_system_proxy_config(&SystemProxyConfig {
                            enabled: false,
                            ..Default::default()
                        })
                    })
                    .await
                    .map_err(|e| SystemOpsError::CommandFailed(e.to_string()))?
                },
                move |res| {
                    btn_done.set_sensitive(true);
                    match res {
                        Ok(()) => {
                            applier_done(&snapshot, false);
                            let msg = tr(
                                loc,
                                "已停用代理并清理 ~/.config/environment.d/60-selandia-proxy.conf。",
                                "Proxy disabled and 60-selandia-proxy.conf removed cleanly.",
                            );
                            fb_done.set_text(msg);
                            coord_done.toast(msg);
                        }
                        Err(err) => {
                            fb_done.add_css_class("error");
                            let msg = match loc {
                                UiLocale::ZhCn => format!("停用代理失败：{err}"),
                                UiLocale::EnUs => format!("Failed disabling proxy: {err}"),
                            };
                            fb_done.set_text(&msg);
                            coord_done.toast(&msg);
                        }
                    }
                },
            );
        });
    }

    // Header Switch quick toggle
    {
        let rt_sw = runtime.clone();
        let coord_sw = coord.clone();
        let sync_w = Rc::clone(&syncing_sw);
        let collect = collect_from_entries;
        let clear_err = clear_entry_errors;
        let fb_sw = feedback_lbl;
        let applier = Rc::clone(&apply_ui);
        let http_w = http_entry;

        enable_switch.connect_state_set(move |sw, want| {
            if sync_w.get() {
                return glib::Propagation::Proceed;
            }
            if rt_sw.read_only_mode {
                return glib::Propagation::Stop;
            }
            clear_err();
            fb_sw.remove_css_class("error");

            let candidate = collect(want);
            if want && let Err(err) = validate_system_proxy_config(&candidate) {
                http_w.add_css_class("error");
                fb_sw.add_css_class("error");
                let msg = match loc {
                    UiLocale::ZhCn => format!("无法启用代理：{err}"),
                    UiLocale::EnUs => format!("Cannot enable proxy: {err}"),
                };
                fb_sw.set_text(&msg);
                coord_sw.toast(&msg);
                sync_w.set(true);
                sw.set_active(false);
                sw.set_state(false);
                sync_w.set(false);
                return glib::Propagation::Stop;
            }

            sw.set_sensitive(false);
            let sw_done = sw.clone();
            let sync_done = Rc::clone(&sync_w);
            let fb_done = fb_sw.clone();
            let coord_done = coord_sw.clone();
            let applier_done = Rc::clone(&applier);
            let cfg_run = candidate.clone();

            coord_sw.spawn_scoped(
                &rt_sw,
                async move {
                    tokio::task::spawn_blocking(move || apply_system_proxy_config(&cfg_run))
                        .await
                        .map_err(|e| SystemOpsError::CommandFailed(e.to_string()))?
                },
                move |res| {
                    sw_done.set_sensitive(true);
                    match res {
                        Ok(()) => {
                            applier_done(&candidate, false);
                            let msg = if want {
                                tr(
                                    loc,
                                    "已启用并写入代理环境配置。",
                                    "System proxy drop-in enabled.",
                                )
                            } else {
                                tr(
                                    loc,
                                    "已停用代理并清理独立配置片段。",
                                    "System proxy drop-in disabled and removed.",
                                )
                            };
                            fb_done.set_text(msg);
                            coord_done.toast(msg);
                        }
                        Err(err) => {
                            sync_done.set(true);
                            sw_done.set_active(!want);
                            sw_done.set_state(!want);
                            sync_done.set(false);
                            fb_done.add_css_class("error");
                            let msg = match loc {
                                UiLocale::ZhCn => format!("切换代理状态失败：{err}"),
                                UiLocale::EnUs => format!("Failed toggling proxy: {err}"),
                            };
                            fb_done.set_text(&msg);
                            coord_done.toast(&msg);
                        }
                    }
                },
            );
            glib::Propagation::Stop
        });
    }

    card
}

// ============================================================================
// Card 3: `/etc/hosts` Visual Custom Entries (`"net-hosts"`)
// ============================================================================

/// Build Card `"net-hosts"` for visual custom `/etc/hosts` entries via Polkit.
pub(super) fn build_hosts_card(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    loc: UiLocale,
) -> gtk4::Box {
    let (card, actions, body) = build_section_card(
        tr(loc, "/etc/hosts 自定义映射", "/etc/hosts Custom Entries"),
        Some(tr(
            loc,
            "仅管理 /etc/hosts 中由 Studio 托管的独立隔离区块，绝不改动系统默认及手动条目，写入前自动备份并请求 Polkit 授权。",
            "Manage only the isolated # BEGIN SELANDIA HOSTS .. # END SELANDIA HOSTS block inside /etc/hosts; system and manual lines stay untouched.",
        )),
    );

    let custom_badge = gtk4::Label::new(Some(tr(loc, "探测中…", "Probing…")));
    custom_badge.add_css_class("nyx-badge");
    custom_badge.add_css_class("nyx-tabular");

    let preserved_badge = gtk4::Label::new(Some(tr(loc, "系统条目 0 条", "0 System")));
    preserved_badge.add_css_class("nyx-badge");
    preserved_badge.add_css_class("nyx-tabular");

    let dirty_badge = gtk4::Label::new(Some(tr(loc, "有未保存修改", "Unsaved")));
    dirty_badge.add_css_class("nyx-badge");
    dirty_badge.add_css_class("nyx-badge-warn");
    dirty_badge.set_visible(false);

    let refresh_btn = gtk4::Button::with_label(tr(loc, "刷新", "Refresh"));
    refresh_btn.add_css_class("nyx-pill-btn");
    set_pointer(&refresh_btn);

    actions.append(&custom_badge);
    actions.append(&preserved_badge);
    actions.append(&dirty_badge);
    actions.append(&refresh_btn);

    let hosts_list_box = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    {
        let probe_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
        probe_row.add_css_class("nyx-subcard");
        let lbl = gtk4::Label::new(Some(tr(
            loc,
            "正在读取 /etc/hosts 自定义映射区块…",
            "Reading /etc/hosts custom entries...",
        )));
        lbl.add_css_class("nyx-caption");
        probe_row.append(&lbl);
        hosts_list_box.append(&probe_row);
    }
    body.append(&hosts_list_box);

    // Inline builder row for adding a new host mapping
    let builder_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    builder_row.add_css_class("nyx-subcard");

    let ip_entry = gtk4::Entry::builder()
        .placeholder_text(tr(loc, "输入 IPv4 或 IPv6 地址", "IP (e.g. 127.0.0.1)"))
        .width_chars(16)
        .build();
    let hosts_entry = gtk4::Entry::builder()
        .placeholder_text(tr(
            loc,
            "输入空格分隔的主机名",
            "Hostnames (e.g. api.local web.local)",
        ))
        .hexpand(true)
        .build();
    let comment_entry = gtk4::Entry::builder()
        .placeholder_text(tr(loc, "备注（可选）", "Comment (optional)"))
        .width_chars(16)
        .build();
    let add_entry_btn = gtk4::Button::with_label(tr(loc, "添加映射", "Add Entry"));
    add_entry_btn.add_css_class("nyx-pill-btn");
    set_pointer(&add_entry_btn);

    for w in [
        ip_entry.upcast_ref::<gtk4::Widget>(),
        hosts_entry.upcast_ref::<gtk4::Widget>(),
        comment_entry.upcast_ref::<gtk4::Widget>(),
        add_entry_btn.upcast_ref::<gtk4::Widget>(),
    ] {
        w.set_sensitive(!runtime.read_only_mode);
        if runtime.read_only_mode {
            w.set_tooltip_text(Some(tr(loc, "只读预览模式", "Read-only preview")));
        }
    }

    builder_row.append(&ip_entry);
    builder_row.append(&hosts_entry);
    builder_row.append(&comment_entry);
    builder_row.append(&add_entry_btn);
    body.append(&builder_row);

    let footer_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let feedback_lbl = gtk4::Label::new(Some(tr(
        loc,
        "修改会在点击右侧写入按钮后统一通过 Polkit 鉴权保存至 /etc/hosts。",
        "Stage multiple entries above, then click Apply to write /etc/hosts atomically via Polkit.",
    )));
    feedback_lbl.add_css_class("nyx-caption");
    feedback_lbl.set_hexpand(true);
    feedback_lbl.set_halign(gtk4::Align::Start);
    feedback_lbl.set_xalign(0.0);
    feedback_lbl.set_wrap(true);

    let discard_btn = gtk4::Button::with_label(tr(loc, "撤销更改", "Discard"));
    discard_btn.add_css_class("nyx-pill-btn");
    discard_btn.set_sensitive(false);
    set_pointer(&discard_btn);

    let apply_btn = gtk4::Button::with_label(tr(loc, "写入 /etc/hosts", "Apply to /etc/hosts"));
    apply_btn.add_css_class("nyx-action-primary");
    apply_btn.set_sensitive(!runtime.read_only_mode);
    set_pointer(&apply_btn);

    footer_row.append(&feedback_lbl);
    footer_row.append(&discard_btn);
    footer_row.append(&apply_btn);
    body.append(&footer_row);

    let saved_entries: Rc<RefCell<Vec<CustomHostEntry>>> = Rc::new(RefCell::new(Vec::new()));
    let draft_entries: Rc<RefCell<Vec<CustomHostEntry>>> = Rc::new(RefCell::new(Vec::new()));
    let preserved_count = Rc::new(Cell::new(0_usize));

    type HostsRenderSlot = Rc<RefCell<Option<Rc<dyn Fn()>>>>;
    let render_slot: HostsRenderSlot = Rc::new(RefCell::new(None));

    let render_hosts: Rc<dyn Fn()> = {
        let list_w = hosts_list_box;
        let c_badge = custom_badge;
        let p_badge = preserved_badge;
        let d_badge = dirty_badge;
        let disc_b = discard_btn.clone();
        let app_b = apply_btn.clone();
        let saved_rc = Rc::clone(&saved_entries);
        let draft_rc = Rc::clone(&draft_entries);
        let pres_cnt = Rc::clone(&preserved_count);
        let slot_c = Rc::clone(&render_slot);
        let ro = runtime.read_only_mode;

        Rc::new(move || {
            let draft = draft_rc.borrow().clone();
            let saved = saved_rc.borrow().clone();
            let dirty = draft != saved;

            let (c_txt, p_txt) = format_hosts_count_badges(draft.len(), pres_cnt.get(), loc);
            set_badge_state(
                &c_badge,
                if draft.is_empty() {
                    BadgeKind::Neutral
                } else {
                    BadgeKind::Accent
                },
                &c_txt,
            );
            p_badge.set_text(&p_txt);
            d_badge.set_visible(dirty);
            disc_b.set_sensitive(!ro && dirty);
            app_b.set_sensitive(!ro);

            clear_box_children(&list_w);
            if draft.is_empty() {
                let empty = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
                empty.add_css_class("nyx-subcard");
                let lbl = gtk4::Label::new(Some(tr(
                    loc,
                    "当前未配置自定义 Hosts 映射。请在下方填写地址与主机名后添加。",
                    "No custom Hosts entries configured yet. Add an IP and hostname below.",
                )));
                lbl.add_css_class("nyx-caption");
                lbl.set_xalign(0.0);
                lbl.set_wrap(true);
                empty.append(&lbl);
                list_w.append(&empty);
                return;
            }

            for (idx, entry) in draft.iter().enumerate() {
                let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
                row.add_css_class("nyx-subcard");

                let ip_pill = gtk4::Label::new(Some(&entry.ip));
                ip_pill.add_css_class("nyx-badge");
                ip_pill.add_css_class("nyx-badge-accent");
                ip_pill.add_css_class("nyx-tabular");
                ip_pill.add_css_class("nyx-user-content");
                row.append(&ip_pill);

                let hosts_lbl = gtk4::Label::new(Some(&entry.hostnames.join("  ")));
                hosts_lbl.add_css_class("nyx-nav-title");
                hosts_lbl.add_css_class("nyx-user-content");
                hosts_lbl.set_halign(gtk4::Align::Start);
                hosts_lbl.set_hexpand(true);
                configure_ellipsize(&hosts_lbl, 42);
                row.append(&hosts_lbl);

                if let Some(ref c) = entry.comment {
                    let c_txt = format!("# {c}");
                    let c_lbl = gtk4::Label::new(Some(&c_txt));
                    c_lbl.add_css_class("nyx-caption");
                    c_lbl.add_css_class("nyx-user-content");
                    configure_ellipsize(&c_lbl, 24);
                    row.append(&c_lbl);
                }

                let rem_btn = gtk4::Button::with_label(tr(loc, "移除", "Remove"));
                rem_btn.add_css_class("nyx-action-danger");
                rem_btn.set_valign(gtk4::Align::Center);
                rem_btn.set_sensitive(!ro);
                set_pointer(&rem_btn);
                {
                    let draft_rem = Rc::clone(&draft_rc);
                    let slot_rem = Rc::clone(&slot_c);
                    rem_btn.connect_clicked(move |_| {
                        if ro {
                            return;
                        }
                        {
                            let mut list = draft_rem.borrow_mut();
                            if idx < list.len() {
                                list.remove(idx);
                            }
                        }
                        if let Some(ref f) = *slot_rem.borrow() {
                            f();
                        }
                    });
                }
                row.append(&rem_btn);

                list_w.append(&row);
            }
        })
    };
    *render_slot.borrow_mut() = Some(Rc::clone(&render_hosts));

    let refresh_hosts: Rc<dyn Fn(bool)> = {
        let rt_r = runtime.clone();
        let coord_r = coord.clone();
        let btn_r = refresh_btn.clone();
        let saved_r = Rc::clone(&saved_entries);
        let draft_r = Rc::clone(&draft_entries);
        let pres_r = Rc::clone(&preserved_count);
        let render_r = Rc::clone(&render_hosts);
        let fb_r = feedback_lbl.clone();

        Rc::new(move |show_toast: bool| {
            btn_r.set_sensitive(false);
            let btn_done = btn_r.clone();
            let saved_done = Rc::clone(&saved_r);
            let draft_done = Rc::clone(&draft_r);
            let pres_done = Rc::clone(&pres_r);
            let render_done = Rc::clone(&render_r);
            let fb_done = fb_r.clone();
            let coord_done = coord_r.clone();

            coord_r.spawn_scoped(
                &rt_r,
                async move {
                    tokio::task::spawn_blocking(probe_etc_hosts_entries)
                        .await
                        .map_err(|e| SystemOpsError::CommandFailed(e.to_string()))?
                },
                move |res| {
                    btn_done.set_sensitive(true);
                    match res {
                        Ok(HostsEntriesSnapshot {
                            custom_entries,
                            system_entries_count,
                            ..
                        }) => {
                            *saved_done.borrow_mut() = custom_entries.clone();
                            *draft_done.borrow_mut() = custom_entries;
                            pres_done.set(system_entries_count);
                            render_done();
                            fb_done.remove_css_class("error");
                            if show_toast {
                                coord_done.toast(tr(
                                    loc,
                                    "已刷新 /etc/hosts 自定义映射。",
                                    "Refreshed /etc/hosts custom entries.",
                                ));
                            }
                        }
                        Err(err) => {
                            fb_done.add_css_class("error");
                            let msg = match loc {
                                UiLocale::ZhCn => format!("读取 /etc/hosts 失败：{err}"),
                                UiLocale::EnUs => format!("Failed reading /etc/hosts: {err}"),
                            };
                            fb_done.set_text(&msg);
                            render_done();
                        }
                    }
                },
            );
        })
    };

    refresh_hosts(false);
    {
        let rf = Rc::clone(&refresh_hosts);
        refresh_btn.connect_clicked(move |_| rf(true));
    }

    // Add Entry handler
    {
        let rt_a = runtime.clone();
        let coord_a = coord.clone();
        let ip_w = ip_entry.clone();
        let hosts_w = hosts_entry.clone();
        let comment_w = comment_entry.clone();
        let draft_a = Rc::clone(&draft_entries);
        let render_a = Rc::clone(&render_hosts);
        let fb_a = feedback_lbl.clone();

        add_entry_btn.connect_clicked(move |_| {
            if rt_a.read_only_mode {
                return;
            }
            ip_w.remove_css_class("error");
            hosts_w.remove_css_class("error");
            comment_w.remove_css_class("error");
            fb_a.remove_css_class("error");

            let ip = match validate_hosts_ip(&ip_w.text()) {
                Ok(v) => v,
                Err(err) => {
                    ip_w.add_css_class("error");
                    ip_w.grab_focus();
                    fb_a.add_css_class("error");
                    let msg = match loc {
                        UiLocale::ZhCn => format!("IP 地址格式无效：{err}"),
                        UiLocale::EnUs => format!("Invalid IP address: {err}"),
                    };
                    fb_a.set_text(&msg);
                    coord_a.toast(&msg);
                    return;
                }
            };
            let hostnames = match parse_hostnames_input(&hosts_w.text()) {
                Ok(v) => v,
                Err(err) => {
                    hosts_w.add_css_class("error");
                    hosts_w.grab_focus();
                    fb_a.add_css_class("error");
                    let msg = match loc {
                        UiLocale::ZhCn => format!("主机名格式无效：{err}"),
                        UiLocale::EnUs => format!("Invalid hostnames: {err}"),
                    };
                    fb_a.set_text(&msg);
                    coord_a.toast(&msg);
                    return;
                }
            };
            let raw_comment = comment_w.text().trim().to_string();
            let comment = if raw_comment.is_empty() {
                None
            } else {
                Some(raw_comment)
            };
            let entry = match validate_custom_host_entry(&CustomHostEntry {
                ip,
                hostnames,
                comment,
            }) {
                Ok(v) => v,
                Err(err) => {
                    comment_w.add_css_class("error");
                    fb_a.add_css_class("error");
                    let msg = match loc {
                        UiLocale::ZhCn => format!("Hosts 条目无效：{err}"),
                        UiLocale::EnUs => format!("Invalid hosts entry: {err}"),
                    };
                    fb_a.set_text(&msg);
                    coord_a.toast(&msg);
                    return;
                }
            };

            draft_a.borrow_mut().push(entry);
            ip_w.set_text("");
            hosts_w.set_text("");
            comment_w.set_text("");
            render_a();
            fb_a.set_text(tr(
                loc,
                "已加入待写入列表，请点击“写入 /etc/hosts”完成应用。",
                "Added to draft list; click Apply to /etc/hosts to save.",
            ));
        });
    }

    // Discard Changes handler
    {
        let saved_d = Rc::clone(&saved_entries);
        let draft_d = Rc::clone(&draft_entries);
        let render_d = Rc::clone(&render_hosts);
        let fb_d = feedback_lbl.clone();
        discard_btn.connect_clicked(move |_| {
            *draft_d.borrow_mut() = saved_d.borrow().clone();
            render_d();
            fb_d.remove_css_class("error");
            fb_d.set_text(tr(
                loc,
                "已撤销未保存的 Hosts 改动。",
                "Discarded unsaved Hosts edits.",
            ));
        });
    }

    // Apply to /etc/hosts via Polkit
    {
        let rt_p = runtime.clone();
        let coord_p = coord.clone();
        let draft_p = Rc::clone(&draft_entries);
        let ref_p = Rc::clone(&refresh_hosts);
        let fb_p = feedback_lbl;

        apply_btn.connect_clicked(move |btn| {
            if rt_p.read_only_mode {
                return;
            }
            let payload = draft_p.borrow().clone();
            let heading = tr(loc, "保存自定义映射至 /etc/hosts？", "Write Custom Entries to /etc/hosts?");
            let body = match loc {
                UiLocale::ZhCn => format!(
                    "将备份当前 /etc/hosts 并通过 Polkit 授权更新其中的 {} 条自定义映射；所有系统默认与手动条目将原样保留。是否继续？",
                    payload.len()
                ),
                UiLocale::EnUs => format!(
                    "Backs up /etc/hosts and requests Polkit authorization to apply {} custom entry(ies) inside the isolated Selandia block without modifying system entries. Continue?",
                    payload.len()
                ),
            };
            let accept = tr(loc, "授权写入", "Authorize & Write");

            let btn_run = btn.clone();
            let rt_bg = rt_p.clone();
            let coord_bg = coord_p.clone();
            let ref_bg = Rc::clone(&ref_p);
            let fb_bg = fb_p.clone();

            confirm_destructive(Some(btn), heading, &body, accept, move || {
                btn_run.set_sensitive(false);
                fb_bg.remove_css_class("error");
                fb_bg.set_text(tr(
                    loc,
                    "正在备份 /etc/hosts 并请求 Polkit 授权写入…",
                    "Backing up /etc/hosts and requesting Polkit authorization...",
                ));

                let btn_done = btn_run.clone();
                let coord_done = coord_bg.clone();
                let ref_done = Rc::clone(&ref_bg);
                let fb_done = fb_bg.clone();

                coord_bg.spawn_scoped(
                    &rt_bg,
                    async move { apply_etc_hosts_entries_via_polkit(&payload).await },
                    move |res| {
                        btn_done.set_sensitive(true);
                        match res {
                            Ok(()) => {
                                let msg = tr(
                                    loc,
                                    "已成功更新 /etc/hosts 并保留原文件备份。",
                                    "Updated /etc/hosts successfully with pre-write backup.",
                                );
                                fb_done.set_text(msg);
                                coord_done.toast(msg);
                                ref_done(false);
                            }
                            Err(SystemOpsError::PermissionDenied(_)) => {
                                let msg = tr(
                                    loc,
                                    "已取消 Polkit 授权，/etc/hosts 未变更。",
                                    "Polkit authorization cancelled; /etc/hosts unchanged.",
                                );
                                fb_done.set_text(msg);
                                coord_done.toast(msg);
                            }
                            Err(err) => {
                                fb_done.add_css_class("error");
                                let msg = match loc {
                                    UiLocale::ZhCn => format!("写入 /etc/hosts 失败：{err}"),
                                    UiLocale::EnUs => format!("Failed updating /etc/hosts: {err}"),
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

    card
}

pub(super) fn format_vpn_active_badge(active_count: usize, locale: UiLocale) -> String {
    match locale {
        UiLocale::ZhCn => format!("活跃隧道 {active_count}"),
        UiLocale::EnUs => format!("{active_count} Active"),
    }
}

pub(super) fn format_hosts_count_badges(
    custom_count: usize,
    system_count: usize,
    locale: UiLocale,
) -> (String, String) {
    let custom = match locale {
        UiLocale::ZhCn => format!("自定义 {custom_count} 条"),
        UiLocale::EnUs => format!("{custom_count} Custom"),
    };
    let system = match locale {
        UiLocale::ZhCn => format!("系统条目 {system_count} 条"),
        UiLocale::EnUs => format!("{system_count} System"),
    };
    (custom, system)
}
