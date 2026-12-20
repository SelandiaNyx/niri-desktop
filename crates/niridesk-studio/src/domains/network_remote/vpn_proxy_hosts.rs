//! Domain 5 Sub-tab 2 (`"vpn-proxy-hosts"`) — WireGuard/VPN Tunnels (`"net-vpn"`),
//! Isolated System Proxy (`"net-proxy"`), and Visual `/etc/hosts` Custom Entries (`"net-hosts"`).
//!
//! - **Owns**:
//!   1. Card `"net-vpn"`: Live WireGuard kernel interface & peer telemetry
//!      (`probe_wireguard_interfaces`, graceful `/sys/class/net` fallback without root) plus
//!      NetworkManager `wireguard` / `vpn` / `tun` profile connect, disconnect, and autoconnect
//!      controls.
//!   2. Card `"net-proxy"`: Isolated `~/.config/environment.d/60-niridesk-proxy.conf` manager
//!      (`probe_system_proxy_config` / `apply_system_proxy_config`) with strict URL/host/port &
//!      `NO_PROXY` validation and clean drop-in removal when disabled.
//!   3. Card `"net-hosts"`: Lossless visual manager for `# BEGIN NIRIDESK HOSTS` ..
//!      `# END NIRIDESK HOSTS` inside `/etc/hosts` (`probe_etc_hosts_entries`,
//!      `apply_etc_hosts_entries_via_polkit` with pre-write backup & confirmation).
//! - **Does NOT own**: Wi-Fi / DNS presets (`wifi_interfaces.rs`), Bluetooth (`bluetooth_devices.rs`),
//!   or SSH/Tailscale/Portal (`remote_services.rs`).
//! - **Fault-isolation & safety boundaries**: Never mutates sibling `environment.d` files or
//!   non-marker `/etc/hosts` lines; never triggers `pkexec` or writes configs in `read_only_mode`.

use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    CustomHostEntry, HostsEntriesSnapshot, NmSavedConnection, StoredConfigBackupItem,
    SystemOpsError, SystemProxyConfig, WireGuardInterfaceInfo, apply_etc_hosts_entries_via_polkit,
    apply_system_proxy_config, list_all_config_backups, parse_hostnames_input,
    parse_niridesk_hosts_block, probe_etc_hosts_entries, probe_nm_saved_connections,
    probe_system_proxy_config, probe_wireguard_interfaces, read_stored_config_backup,
    set_nm_connection_active, set_nm_connection_autoconnect, validate_custom_host_entry,
    validate_hosts_ip, validate_no_proxy_list, validate_proxy_url, validate_system_proxy_config,
};

use super::wifi_interfaces::connection_type_label;
use super::{NetSyncHooks, confirm_destructive_with_cancel, confirm_suggested};
use crate::domains::{
    BadgeKind, DomainCoordinator, build_disclosure, build_form_grid, build_group_label, build_list,
    build_section_card, clear_box_children, configure_ellipsize, confirm_destructive,
    labeled_field, safe_icon, set_badge_state, set_disclosure_expanded, set_pointer,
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
    status_badge.add_css_class("nd-badge");
    status_badge.add_css_class("nd-tabular");

    let refresh_btn = gtk4::Button::with_label(tr(loc, "刷新状态", "Refresh"));
    refresh_btn.add_css_class("nd-pill-btn");
    refresh_btn.set_tooltip_text(Some(tr(
        loc,
        "重新探测 WireGuard 内核接口与已保存 VPN 隧道",
        "Reload WireGuard kernel interfaces and saved VPN profiles",
    )));
    set_pointer(&refresh_btn);

    actions.append(&status_badge);
    actions.append(&refresh_btn);

    body.append(&build_group_label(tr(
        loc,
        "内核 WireGuard 接口与对端节点",
        "WireGuard Kernel Interfaces & Peers",
    )));

    let wg_box = build_list();
    {
        let loading = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
        loading.add_css_class("nd-row");
        let lbl = gtk4::Label::new(Some(tr(
            loc,
            "正在探测 WireGuard 内核接口与隧道状态…",
            "Probing WireGuard interfaces and peers...",
        )));
        lbl.add_css_class("nd-caption");
        loading.append(&lbl);
        wg_box.append(&loading);
    }
    body.append(&wg_box);

    body.append(&build_group_label(tr(
        loc,
        "NetworkManager VPN 与隧道配置",
        "Saved VPN & Tunnel Profiles",
    )));

    let nm_vpn_box = build_list();
    body.append(&nm_vpn_box);

    type VpnRenderer = Rc<dyn Fn(&[WireGuardInterfaceInfo], &[NmSavedConnection])>;
    type VpnRenderSlot = Rc<RefCell<Option<VpnRenderer>>>;
    let render_slot: VpnRenderSlot = Rc::new(RefCell::new(None));
    let render_slot_weak = Rc::downgrade(&render_slot);

    let refresh_vpn: Rc<dyn Fn()> = {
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
                async move {
                    tokio::join!(probe_wireguard_interfaces(), probe_nm_saved_connections())
                },
                move |(wg_ifaces, nm_conns)| {
                    btn_done.set_sensitive(true);
                    if let Some(slot) = slot_done.upgrade()
                        && let Some(ref f) = *slot.borrow()
                    {
                        f(&wg_ifaces, &nm_conns);
                    }
                },
            );
        })
    };
    *sync_hooks.refresh_vpn.borrow_mut() = Some(Rc::downgrade(&refresh_vpn));
    let refresh_vpn_weak = Rc::downgrade(&refresh_vpn);

    let render_vpn: VpnRenderer = {
        let wg_w = wg_box;
        let nm_w = nm_vpn_box;
        let badge_w = status_badge;
        let rt_c = runtime.clone();
        let coord_c = coord.clone();
        let hooks_c = sync_hooks.clone();
        let ref_self = refresh_vpn_weak;

        Rc::new(move |wg_ifaces, nm_conns| {
            let vpn_profiles: Vec<&NmSavedConnection> = nm_conns
                .iter()
                .filter(|c| c.is_vpn_or_tunnel)
                .collect();
            let active_count = count_active_vpn_tunnels(wg_ifaces, nm_conns);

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
                empty.add_css_class("nd-row");
                let lbl = gtk4::Label::new(Some(tr(
                    loc,
                    "当前未检测到活跃的 WireGuard 内核接口。",
                    "No active WireGuard kernel interfaces detected.",
                )));
                lbl.add_css_class("nd-caption");
                lbl.set_wrap(true);
                lbl.set_xalign(0.0);
                empty.append(&lbl);
                wg_w.append(&empty);
            } else {
                for iface in wg_ifaces {
                    let iface_card = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
                    iface_card.add_css_class("nd-row");
                    let is_up = iface.operstate.eq_ignore_ascii_case("up");
                    if is_up {
                        iface_card.add_css_class("selected");
                    }

                    let top = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
                    let icon = safe_icon(Some("network-vpn-symbolic"), "network-wired-symbolic");
                    icon.set_pixel_size(16);
                    icon.add_css_class("nd-nav-icon");
                    let dev_lbl = gtk4::Label::new(Some(&iface.interface));
                    dev_lbl.add_css_class("nd-row-title");
                    dev_lbl.add_css_class("nd-tabular");
                    dev_lbl.add_css_class("nd-user-content");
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
                        port_badge.add_css_class("nd-badge");
                        port_badge.add_css_class("nd-tabular");
                        top.append(&port_badge);
                    }

                    if let Some(ref pk) = iface.public_key {
                        let pk_lbl = gtk4::Label::new(Some(pk));
                        pk_lbl.add_css_class("nd-caption");
                        pk_lbl.add_css_class("nd-tabular");
                        pk_lbl.add_css_class("nd-user-content");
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
                        lim_lbl.add_css_class("nd-caption");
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
                        no_peer.add_css_class("nd-caption");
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
                            peer_lbl.add_css_class("nd-caption");
                            peer_lbl.add_css_class("nd-tabular");
                            peer_lbl.add_css_class("nd-user-content");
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
                empty.add_css_class("nd-row");
                let lbl = gtk4::Label::new(Some(tr(
                    loc,
                    "暂未检测到已保存的 VPN 或 WireGuard 隧道配置；导入配置后可在此一键启停。",
                    "No saved VPN or WireGuard NetworkManager profiles found yet.",
                )));
                lbl.add_css_class("nd-caption");
                lbl.set_xalign(0.0);
                lbl.set_wrap(true);
                empty.append(&lbl);
                nm_w.append(&empty);
                return;
            }

            for conn in vpn_profiles {
                let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
                row.add_css_class("nd-row");
                if conn.is_active {
                    row.add_css_class("selected");
                }

                let icon = safe_icon(Some("network-vpn-symbolic"), "network-wired-symbolic");
                icon.set_pixel_size(16);
                icon.add_css_class("nd-nav-icon");
                let col = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
                col.set_hexpand(true);

                let top = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
                let name_lbl = gtk4::Label::new(Some(&conn.name));
                name_lbl.add_css_class("nd-row-title");
                name_lbl.add_css_class("nd-user-content");
                name_lbl.set_halign(gtk4::Align::Start);
                name_lbl.set_tooltip_text(Some(&conn.uuid));
                configure_ellipsize(&name_lbl, 34);

                let type_badge = gtk4::Label::new(Some(connection_type_label(&conn.conn_type, loc)));
                type_badge.add_css_class("nd-badge");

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
                    dev_prefix.add_css_class("nd-caption");
                    let dev_val = gtk4::Label::new(Some(dev));
                    dev_val.add_css_class("nd-caption");
                    dev_val.add_css_class("nd-tabular");
                    dev_val.add_css_class("nd-user-content");
                    dev_row.append(&dev_prefix);
                    dev_row.append(&dev_val);
                    col.append(&dev_row);
                }

                row.append(&icon);
                row.append(&col);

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
                                sync_done.set(true);
                                match res {
                                    Ok(()) => {
                                        sw_done.set_active(want);
                                        sw_done.set_state(want);
                                        coord_done.toast(&match (want, loc) {
                                            (true, UiLocale::ZhCn) => {
                                                format!("已为隧道“{name_disp}”开启自动连接。")
                                            }
                                            (false, UiLocale::ZhCn) => {
                                                format!("已关闭隧道“{name_disp}”的自动连接。")
                                            }
                                            (true, UiLocale::EnUs) => {
                                                format!("Enabled autoconnect for tunnel \"{name_disp}\".")
                                            }
                                            (false, UiLocale::EnUs) => {
                                                format!("Disabled autoconnect for tunnel \"{name_disp}\".")
                                            }
                                        });
                                        if let Some(rf) = ref_done.upgrade() {
                                            rf();
                                        }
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
                    btn.add_css_class("nd-action-danger");
                } else {
                    btn.add_css_class("nd-pill-btn");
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
                    let ref_tg = ref_self.clone();

                    btn.connect_clicked(move |b| {
                        if rt_tg.read_only_mode {
                            return;
                        }
                        let b_run = b.clone();
                        let rt_run = rt_tg.clone();
                        let coord_run = coord_tg.clone();
                        let hooks_run = hooks_tg.clone();
                        let ref_run = ref_tg.clone();
                        let uuid_run = uuid_tg.clone();
                        let name_disp = name_tg.clone();
                        let do_toggle = move || {
                            b_run.set_sensitive(false);
                            let b_done = b_run.clone();
                            let coord_done = coord_run.clone();
                            let hooks_done = hooks_run.clone();
                            let ref_done = ref_run.clone();
                            let name_toast = name_disp.clone();
                            coord_run.spawn_scoped(
                                &rt_run,
                                async move { set_nm_connection_active(&uuid_run, want_up).await },
                                move |res| {
                                    b_done.set_sensitive(true);
                                    match res {
                                        Ok(()) => {
                                            coord_done.toast(&match (want_up, loc) {
                                                (true, UiLocale::ZhCn) => {
                                                    format!("已启动隧道“{name_toast}”。")
                                                }
                                                (false, UiLocale::ZhCn) => {
                                                    format!("已断开隧道“{name_toast}”。")
                                                }
                                                (true, UiLocale::EnUs) => {
                                                    format!("Connected tunnel \"{name_toast}\".")
                                                }
                                                (false, UiLocale::EnUs) => {
                                                    format!("Disconnected tunnel \"{name_toast}\".")
                                                }
                                            });
                                            if let Some(rf) = ref_done.upgrade() {
                                                rf();
                                            }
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
                        };
                        if want_up {
                            do_toggle();
                        } else {
                            let heading = match loc {
                                UiLocale::ZhCn => format!("断开 VPN 隧道“{name_tg}”？"),
                                UiLocale::EnUs => format!("Disconnect VPN Tunnel \"{name_tg}\"?"),
                            };
                            confirm_destructive(
                                Some(b),
                                &heading,
                                tr(
                                    loc,
                                    "断开活跃隧道可能会中断内网资源访问或远程连接。是否继续？",
                                    "Disconnecting an active tunnel may interrupt internal network access or remote sessions. Continue?",
                                ),
                                tr(loc, "断开隧道", "Disconnect"),
                                do_toggle,
                            );
                        }
                    });
                }
                row.append(&btn);
                nm_w.append(&row);
            }
        })
    };

    *render_slot.borrow_mut() = Some(render_vpn);
    {
        let slot_clear = Rc::clone(&render_slot);
        type LocalVoidSlot = Rc<RefCell<Option<Rc<dyn Fn()>>>>;
        let holder: LocalVoidSlot =
            Rc::new(RefCell::new(Some(Rc::clone(&refresh_vpn))));
        let hook_slot = Rc::clone(&sync_hooks.refresh_vpn);
        card.connect_destroy(move |_| {
            *slot_clear.borrow_mut() = None;
            *holder.borrow_mut() = None;
            *hook_slot.borrow_mut() = None;
        });
    }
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

/// Build Card `"net-proxy"` managing `~/.config/environment.d/60-niridesk-proxy.conf`.
pub(super) fn build_proxy_card(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    loc: UiLocale,
) -> gtk4::Box {
    let (card, actions, body) = build_section_card(
        tr(loc, "系统代理配置", "Isolated System Proxy"),
        Some(tr(
            loc,
            "通过独立配置文件 ~/.config/environment.d/60-niridesk-proxy.conf 管理代理环境变量，停用时自动清理且零影响其他配置。",
            "Manage session HTTP/HTTPS/SOCKS5/NO_PROXY via isolated ~/.config/environment.d/60-niridesk-proxy.conf (removed cleanly when disabled).",
        )),
    );

    let state_badge = gtk4::Label::new(Some(tr(loc, "探测中…", "Probing…")));
    state_badge.add_css_class("nd-badge");

    let sw_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    let sw_lbl = gtk4::Label::new(Some(tr(loc, "启用代理", "Proxy Active")));
    sw_lbl.add_css_class("nd-caption");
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

    let grid = build_form_grid();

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

    for (e, a11y_lbl) in [
        (&http_entry, tr(loc, "HTTP 代理地址", "HTTP proxy address")),
        (&https_entry, tr(loc, "HTTPS 代理地址", "HTTPS proxy address")),
        (&all_entry, tr(loc, "SOCKS5 全局代理地址", "SOCKS5 or ALL proxy address")),
        (&no_proxy_entry, tr(loc, "免代理直连列表", "Proxy bypass list")),
    ] {
        e.update_property(&[gtk4::accessible::Property::Label(a11y_lbl)]);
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
    let proxy_form_box = gtk4::Box::new(gtk4::Orientation::Vertical, 10);
    proxy_form_box.append(&grid);

    let action_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let feedback_lbl = gtk4::Label::new(Some(tr(
        loc,
        "修改仅作用于独立代理配置片段，新启动应用或重新登录会话后全面生效。",
        "Changes apply solely to the isolated environment.d drop-in for newly launched apps and future logins.",
    )));
    feedback_lbl.add_css_class("nd-caption");
    feedback_lbl.set_hexpand(true);
    feedback_lbl.set_halign(gtk4::Align::Start);
    feedback_lbl.set_xalign(0.0);
    feedback_lbl.set_wrap(true);

    let disable_btn = gtk4::Button::with_label(tr(loc, "停用并移除配置", "Disable & Remove"));
    disable_btn.add_css_class("nd-action-danger");
    disable_btn.set_sensitive(!runtime.read_only_mode);
    set_pointer(&disable_btn);

    let save_btn = gtk4::Button::with_label(tr(loc, "保存并应用", "Save & Apply"));
    save_btn.add_css_class("nd-action-primary");
    save_btn.set_sensitive(!runtime.read_only_mode);
    set_pointer(&save_btn);

    action_row.append(&feedback_lbl);
    action_row.append(&disable_btn);
    action_row.append(&save_btn);
    proxy_form_box.append(&action_row);

    let proxy_disclosure = build_disclosure(
        tr(loc, "手动代理服务器与免代理列表", "Manual Proxy Server & Bypass List"),
        None,
        false,
        &proxy_form_box,
    );
    body.append(&proxy_disclosure);

    let syncing_sw = Rc::new(Cell::new(false));

    type ProxyUiApplier = Rc<dyn Fn(&SystemProxyConfig, bool)>;
    let apply_ui: ProxyUiApplier = {
        let badge_w = state_badge.clone();
        let sw_w = enable_switch.clone();
        let sync_w = Rc::clone(&syncing_sw);
        let http_w = http_entry.clone();
        let https_w = https_entry.clone();
        let all_w = all_entry.clone();
        let no_w = no_proxy_entry.clone();
        let dis_w = disable_btn.clone();
        let disc_w = proxy_disclosure.clone();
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
                set_disclosure_expanded(&disc_w, true);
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

    // Initial async probe (surface JoinError instead of masking it as "Disabled")
    {
        let applier = Rc::clone(&apply_ui);
        let badge_err = state_badge;
        let fb_err = feedback_lbl.clone();
        coord.spawn_scoped(
            runtime,
            async move {
                tokio::task::spawn_blocking(probe_system_proxy_config)
                    .await
                    .map_err(|e| e.to_string())
            },
            move |res| match res {
                Ok(cfg) => applier(&cfg, true),
                Err(err) => {
                    set_badge_state(
                        &badge_err,
                        BadgeKind::Warn,
                        tr(loc, "探测失败", "Probe Failed"),
                    );
                    fb_err.add_css_class("error");
                    fb_err.set_text(&match loc {
                        UiLocale::ZhCn => format!("读取系统代理配置失败：{err}"),
                        UiLocale::EnUs => format!("Failed reading system proxy config: {err}"),
                    });
                }
            },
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

    let mark_invalid_proxy_fields = {
        let http_w = http_entry.clone();
        let https_w = https_entry.clone();
        let all_w = all_entry.clone();
        let no_w = no_proxy_entry.clone();
        move |candidate: &SystemProxyConfig| {
            let mut marked = false;
            if validate_no_proxy_list(&candidate.no_proxy).is_err() {
                no_w.add_css_class("error");
                marked = true;
            }
            for w in [&http_w, &https_w, &all_w] {
                let t = w.text();
                if !t.trim().is_empty() && validate_proxy_url(&t).is_err() {
                    w.add_css_class("error");
                    marked = true;
                }
            }
            if !marked {
                http_w.add_css_class("error");
            }
        }
    };

    // Save & Apply button (always enables with validated URLs)
    {
        let rt_s = runtime.clone();
        let coord_s = coord.clone();
        let collect = collect_from_entries.clone();
        let clear_err = clear_entry_errors.clone();
        let mark_invalid = mark_invalid_proxy_fields.clone();
        let fb_s = feedback_lbl.clone();
        let applier = Rc::clone(&apply_ui);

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
                    mark_invalid(&candidate);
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
                                "已写入 ~/.config/environment.d/60-niridesk-proxy.conf 并启用系统代理。",
                                "Saved ~/.config/environment.d/60-niridesk-proxy.conf and enabled proxy.",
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
            let btn_run = btn.clone();
            let rt_run = rt_d.clone();
            let coord_run = coord_d.clone();
            let collect_run = collect.clone();
            let clear_run = clear_err.clone();
            let fb_run = fb_d.clone();
            let applier_run = Rc::clone(&applier);
            confirm_destructive(
                Some(btn),
                tr(loc, "停用并移除系统代理配置？", "Disable & Remove System Proxy?"),
                tr(
                    loc,
                    "将删除 ~/.config/environment.d/60-niridesk-proxy.conf，新启动的应用将不再通过该代理联网。是否继续？",
                    "Removes ~/.config/environment.d/60-niridesk-proxy.conf so newly launched apps connect directly. Continue?",
                ),
                tr(loc, "停用并移除", "Disable & Remove"),
                move || {
                    clear_run();
                    fb_run.remove_css_class("error");
                    btn_run.set_sensitive(false);
                    let snapshot = collect_run(false);
                    let btn_done = btn_run.clone();
                    let fb_done = fb_run.clone();
                    let coord_done = coord_run.clone();
                    let applier_done = Rc::clone(&applier_run);

                    coord_run.spawn_scoped(
                        &rt_run,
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
                                        "已停用代理并清理 ~/.config/environment.d/60-niridesk-proxy.conf。",
                                        "Proxy disabled and 60-niridesk-proxy.conf removed cleanly.",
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
        let mark_invalid = mark_invalid_proxy_fields;
        let fb_sw = feedback_lbl;
        let applier = Rc::clone(&apply_ui);
        let disc_sw = proxy_disclosure;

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
                set_disclosure_expanded(&disc_sw, true);
                mark_invalid(&candidate);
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

            let sw_run = sw.clone();
            let sync_run = Rc::clone(&sync_w);
            let rt_run = rt_sw.clone();
            let coord_run = coord_sw.clone();
            let fb_run = fb_sw.clone();
            let applier_run = Rc::clone(&applier);
            let cand_run = candidate.clone();

            let run_toggle = move || {
                sw_run.set_sensitive(false);
                let sw_done = sw_run.clone();
                let sync_done = Rc::clone(&sync_run);
                let fb_done = fb_run.clone();
                let coord_done = coord_run.clone();
                let applier_done = Rc::clone(&applier_run);
                let cfg_done = cand_run.clone();
                let cfg_run = cand_run.clone();

                coord_run.spawn_scoped(
                    &rt_run,
                    async move {
                        tokio::task::spawn_blocking(move || apply_system_proxy_config(&cfg_run))
                            .await
                            .map_err(|e| SystemOpsError::CommandFailed(e.to_string()))?
                    },
                    move |res| {
                        sw_done.set_sensitive(true);
                        match res {
                            Ok(()) => {
                                applier_done(&cfg_done, false);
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
            };
            if want {
                run_toggle();
            } else {
                let sw_cancel = sw.clone();
                let sync_cancel = Rc::clone(&sync_w);
                confirm_destructive_with_cancel(
                    Some(sw),
                    tr(loc, "停用并移除系统代理配置？", "Disable & Remove System Proxy?"),
                    tr(
                        loc,
                        "关闭后将移除 ~/.config/environment.d/60-niridesk-proxy.conf。是否继续？",
                        "Disabling removes ~/.config/environment.d/60-niridesk-proxy.conf. Continue?",
                    ),
                    tr(loc, "停用代理", "Disable Proxy"),
                    loc,
                    run_toggle,
                    move || {
                        sync_cancel.set(true);
                        sw_cancel.set_active(true);
                        sw_cancel.set_state(true);
                        sync_cancel.set(false);
                    },
                );
            }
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
            "Manage only the isolated # BEGIN NIRIDESK HOSTS .. # END NIRIDESK HOSTS block inside /etc/hosts; system and manual lines stay untouched.",
        )),
    );

    let custom_badge = gtk4::Label::new(Some(tr(loc, "探测中…", "Probing…")));
    custom_badge.add_css_class("nd-badge");
    custom_badge.add_css_class("nd-tabular");

    let preserved_badge = gtk4::Label::new(Some(tr(loc, "系统条目 0 条", "0 System")));
    preserved_badge.add_css_class("nd-badge");
    preserved_badge.add_css_class("nd-tabular");

    let dirty_badge = gtk4::Label::new(Some(tr(loc, "有未保存修改", "Unsaved")));
    dirty_badge.add_css_class("nd-badge");
    dirty_badge.add_css_class("nd-badge-warn");
    dirty_badge.set_visible(false);

    let refresh_btn = gtk4::Button::with_label(tr(loc, "刷新", "Refresh"));
    refresh_btn.add_css_class("nd-pill-btn");
    refresh_btn.set_tooltip_text(Some(tr(
        loc,
        "重新读取 /etc/hosts 自定义区块与备份记录",
        "Reload /etc/hosts custom entries and available backup",
    )));
    set_pointer(&refresh_btn);

    actions.append(&custom_badge);
    actions.append(&preserved_badge);
    actions.append(&dirty_badge);
    actions.append(&refresh_btn);

    let hosts_list_box = build_list();
    {
        let probe_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
        probe_row.add_css_class("nd-row");
        let lbl = gtk4::Label::new(Some(tr(
            loc,
            "正在读取 /etc/hosts 自定义映射区块…",
            "Reading /etc/hosts custom entries...",
        )));
        lbl.add_css_class("nd-caption");
        probe_row.append(&lbl);
        hosts_list_box.append(&probe_row);
    }
    body.append(&hosts_list_box);

    // Two-line responsive builder folded in a disclosure prevents overflow and keeps Hosts concise.
    let builder_box = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    let builder_row1 = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let builder_row2 = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);

    let ip_entry = gtk4::Entry::builder()
        .placeholder_text(tr(loc, "输入 IPv4 或 IPv6 地址", "IP (e.g. 127.0.0.1)"))
        .width_chars(16)
        .build();
    ip_entry.update_property(&[gtk4::accessible::Property::Label(tr(
        loc,
        "IPv4 或 IPv6 地址",
        "IPv4 or IPv6 address",
    ))]);
    let hosts_entry = gtk4::Entry::builder()
        .placeholder_text(tr(
            loc,
            "输入空格分隔的主机名",
            "Hostnames (e.g. api.local web.local)",
        ))
        .hexpand(true)
        .build();
    hosts_entry.update_property(&[gtk4::accessible::Property::Label(tr(
        loc,
        "主机名列表",
        "Hostnames",
    ))]);
    let comment_entry = gtk4::Entry::builder()
        .placeholder_text(tr(loc, "备注（可选）", "Comment (optional)"))
        .hexpand(true)
        .build();
    comment_entry.update_property(&[gtk4::accessible::Property::Label(tr(
        loc,
        "条目备注",
        "Entry comment",
    ))]);
    let add_entry_btn = gtk4::Button::with_label(tr(loc, "添加映射", "Add Entry"));
    add_entry_btn.add_css_class("nd-pill-btn");
    add_entry_btn.set_tooltip_text(Some(tr(
        loc,
        "将此映射加入待写入列表",
        "Stage this entry in the draft list",
    )));
    set_pointer(&add_entry_btn);

    for e in [&ip_entry, &hosts_entry, &comment_entry] {
        let btn_enter = add_entry_btn.clone();
        e.connect_activate(move |_| {
            if btn_enter.is_sensitive() {
                btn_enter.emit_clicked();
            }
        });
    }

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

    builder_row1.append(&ip_entry);
    builder_row1.append(&hosts_entry);
    builder_row2.append(&comment_entry);
    builder_row2.append(&add_entry_btn);
    builder_box.append(&builder_row1);
    builder_box.append(&builder_row2);
    let hosts_builder_disc = build_disclosure(
        tr(loc, "添加自定义 Hosts 映射", "Add Custom Hosts Entry"),
        None,
        false,
        &builder_box,
    );
    body.append(&hosts_builder_disc);

    let footer_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let feedback_lbl = gtk4::Label::new(Some(tr(
        loc,
        "修改会在点击右侧写入按钮后统一通过 Polkit 鉴权保存至 /etc/hosts。",
        "Stage multiple entries above, then click Apply to write /etc/hosts atomically via Polkit.",
    )));
    feedback_lbl.add_css_class("nd-caption");
    feedback_lbl.set_hexpand(true);
    feedback_lbl.set_halign(gtk4::Align::Start);
    feedback_lbl.set_xalign(0.0);
    feedback_lbl.set_wrap(true);

    let restore_backup_btn = gtk4::Button::with_label(tr(loc, "恢复备份", "Restore Backup"));
    restore_backup_btn.add_css_class("nd-pill-btn");
    restore_backup_btn.set_sensitive(false);
    restore_backup_btn.set_tooltip_text(Some(tr(
        loc,
        "尚未检测到可恢复的 /etc/hosts 历史备份",
        "No stored /etc/hosts backup available yet",
    )));
    set_pointer(&restore_backup_btn);

    let discard_btn = gtk4::Button::with_label(tr(loc, "撤销更改", "Discard"));
    discard_btn.add_css_class("nd-pill-btn");
    discard_btn.set_sensitive(false);
    discard_btn.set_tooltip_text(Some(tr(
        loc,
        "放弃尚未写入 /etc/hosts 的草稿改动",
        "Discard staged draft changes not yet applied to /etc/hosts",
    )));
    set_pointer(&discard_btn);

    let apply_btn = gtk4::Button::with_label(tr(loc, "写入 /etc/hosts", "Apply to /etc/hosts"));
    apply_btn.add_css_class("nd-action-primary");
    apply_btn.set_sensitive(false);
    apply_btn.set_tooltip_text(Some(tr(
        loc,
        "通过 Polkit 鉴权并自动备份后原子写入自定义区块",
        "Back up /etc/hosts and apply staged entries via Polkit",
    )));
    set_pointer(&apply_btn);

    let footer_actions = gtk4::FlowBox::builder()
        .selection_mode(gtk4::SelectionMode::None)
        .homogeneous(false)
        .row_spacing(6)
        .column_spacing(6)
        .max_children_per_line(3)
        .min_children_per_line(1)
        .halign(gtk4::Align::End)
        .build();
    for b in [&restore_backup_btn, &discard_btn, &apply_btn] {
        footer_actions.insert(b, -1);
        if let Some(child) = footer_actions.last_child() {
            child.set_focusable(false);
        }
    }

    footer_row.append(&feedback_lbl);
    footer_row.append(&footer_actions);
    body.append(&footer_row);

    let saved_entries: Rc<RefCell<Vec<CustomHostEntry>>> = Rc::new(RefCell::new(Vec::new()));
    let draft_entries: Rc<RefCell<Vec<CustomHostEntry>>> = Rc::new(RefCell::new(Vec::new()));
    let latest_backup: Rc<RefCell<Option<StoredConfigBackupItem>>> = Rc::new(RefCell::new(None));
    let preserved_count = Rc::new(Cell::new(0_usize));

    type HostsRenderSlot = Rc<RefCell<Option<Rc<dyn Fn()>>>>;
    let render_slot: HostsRenderSlot = Rc::new(RefCell::new(None));
    let render_slot_weak = Rc::downgrade(&render_slot);

    let render_hosts: Rc<dyn Fn()> = {
        let list_w = hosts_list_box;
        let c_badge = custom_badge;
        let p_badge = preserved_badge;
        let d_badge = dirty_badge;
        let rest_b = restore_backup_btn.clone();
        let disc_b = discard_btn.clone();
        let app_b = apply_btn.clone();
        let saved_rc = Rc::clone(&saved_entries);
        let draft_rc = Rc::clone(&draft_entries);
        let bak_rc = Rc::clone(&latest_backup);
        let pres_cnt = Rc::clone(&preserved_count);
        let slot_w = render_slot_weak;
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
            app_b.set_sensitive(!ro && dirty);

            if let Some(ref bak) = *bak_rc.borrow() {
                rest_b.set_sensitive(!ro);
                rest_b.set_tooltip_text(Some(&match loc {
                    UiLocale::ZhCn => format!("从历史备份恢复托管区块：{}", bak.backup_id),
                    UiLocale::EnUs => format!("Restore managed block from backup: {}", bak.backup_id),
                }));
            } else {
                rest_b.set_sensitive(false);
                rest_b.set_tooltip_text(Some(tr(
                    loc,
                    "尚未检测到可恢复的 /etc/hosts 历史备份",
                    "No stored /etc/hosts backup available yet",
                )));
            }

            clear_box_children(&list_w);
            if draft.is_empty() {
                let empty = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
                empty.add_css_class("nd-row");
                let lbl = gtk4::Label::new(Some(tr(
                    loc,
                    "当前未配置自定义 Hosts 映射。展开下方添加栏即可新增条目。",
                    "No custom Hosts entries configured yet. Expand the editor below to add entries.",
                )));
                lbl.add_css_class("nd-caption");
                lbl.set_xalign(0.0);
                lbl.set_wrap(true);
                empty.append(&lbl);
                list_w.append(&empty);
                return;
            }

            for (idx, entry) in draft.iter().enumerate() {
                let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
                row.add_css_class("nd-row");

                let ip_pill = gtk4::Label::new(Some(&entry.ip));
                ip_pill.add_css_class("nd-badge");
                ip_pill.add_css_class("nd-badge-accent");
                ip_pill.add_css_class("nd-tabular");
                ip_pill.add_css_class("nd-user-content");
                row.append(&ip_pill);

                let hosts_lbl = gtk4::Label::new(Some(&entry.hostnames.join("  ")));
                hosts_lbl.add_css_class("nd-row-title");
                hosts_lbl.add_css_class("nd-user-content");
                hosts_lbl.set_halign(gtk4::Align::Start);
                hosts_lbl.set_hexpand(true);
                configure_ellipsize(&hosts_lbl, 42);
                row.append(&hosts_lbl);

                if let Some(ref c) = entry.comment {
                    let c_txt = format!("# {c}");
                    let c_lbl = gtk4::Label::new(Some(&c_txt));
                    c_lbl.add_css_class("nd-caption");
                    c_lbl.add_css_class("nd-user-content");
                    configure_ellipsize(&c_lbl, 24);
                    row.append(&c_lbl);
                }

                let rem_btn = gtk4::Button::with_label(tr(loc, "移除", "Remove"));
                rem_btn.add_css_class("nd-action-danger");
                rem_btn.set_valign(gtk4::Align::Center);
                rem_btn.set_sensitive(!ro);
                rem_btn.set_tooltip_text(Some(tr(
                    loc,
                    "从待写入列表中移除该自定义条目（点击写入后生效）",
                    "Remove this entry from the draft list (click Apply to save)",
                )));
                set_pointer(&rem_btn);
                {
                    let draft_rem = Rc::clone(&draft_rc);
                    let slot_rem = slot_w.clone();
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
                        if let Some(slot) = slot_rem.upgrade()
                            && let Some(ref f) = *slot.borrow()
                        {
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
    {
        let slot_clear = Rc::clone(&render_slot);
        card.connect_destroy(move |_| {
            *slot_clear.borrow_mut() = None;
        });
    }

    let refresh_hosts: Rc<dyn Fn(bool)> = {
        let rt_r = runtime.clone();
        let coord_r = coord.clone();
        let btn_r = refresh_btn.clone();
        let saved_r = Rc::clone(&saved_entries);
        let draft_r = Rc::clone(&draft_entries);
        let bak_r = Rc::clone(&latest_backup);
        let pres_r = Rc::clone(&preserved_count);
        let render_r = Rc::clone(&render_hosts);
        let fb_r = feedback_lbl.clone();

        Rc::new(move |show_toast: bool| {
            btn_r.set_sensitive(false);
            let btn_done = btn_r.clone();
            let saved_done = Rc::clone(&saved_r);
            let draft_done = Rc::clone(&draft_r);
            let bak_done = Rc::clone(&bak_r);
            let pres_done = Rc::clone(&pres_r);
            let render_done = Rc::clone(&render_r);
            let fb_done = fb_r.clone();
            let coord_done = coord_r.clone();

            coord_r.spawn_scoped(
                &rt_r,
                async move {
                    tokio::task::spawn_blocking(|| {
                        let snap = probe_etc_hosts_entries()?;
                        let backup = list_all_config_backups(120)
                            .into_iter()
                            .find(|item| item.spec_id == "etc.hosts");
                        Ok::<_, SystemOpsError>((snap, backup))
                    })
                    .await
                    .map_err(|e| SystemOpsError::CommandFailed(e.to_string()))?
                },
                move |res| {
                    btn_done.set_sensitive(true);
                    match res {
                        Ok((
                            HostsEntriesSnapshot {
                                custom_entries,
                                system_entries_count,
                                ..
                            },
                            backup,
                        )) => {
                            *saved_done.borrow_mut() = custom_entries.clone();
                            *draft_done.borrow_mut() = custom_entries;
                            *bak_done.borrow_mut() = backup;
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
                    let msg_raw = err.to_string().to_ascii_lowercase();
                    if msg_raw.contains("comment") {
                        comment_w.add_css_class("error");
                        comment_w.grab_focus();
                    } else if msg_raw.contains("ip") {
                        ip_w.add_css_class("error");
                        ip_w.grab_focus();
                    } else if msg_raw.contains("host") {
                        hosts_w.add_css_class("error");
                        hosts_w.grab_focus();
                    } else {
                        comment_w.add_css_class("error");
                    }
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

    // Restore Backup handler (reads latest `etc.hosts` backup and restores only the managed block)
    {
        let rt_rb = runtime.clone();
        let coord_rb = coord.clone();
        let bak_rb = Rc::clone(&latest_backup);
        let ref_rb = Rc::clone(&refresh_hosts);
        let fb_rb = feedback_lbl.clone();
        restore_backup_btn.connect_clicked(move |btn| {
            if rt_rb.read_only_mode {
                return;
            }
            let Some(bak) = bak_rb.borrow().clone() else {
                return;
            };
            let bak_path = bak.backup_path.clone();
            let bak_id = bak.backup_id.clone();
            let btn_w = btn.clone();
            let rt_bg = rt_rb.clone();
            let coord_bg = coord_rb.clone();
            let ref_bg = Rc::clone(&ref_rb);
            let fb_bg = fb_rb.clone();
            btn.set_sensitive(false);
            coord_rb.spawn_scoped(
                &rt_rb,
                async move {
                    tokio::task::spawn_blocking(move || {
                        let raw = read_stored_config_backup(&bak_path)?;
                        parse_niridesk_hosts_block(&raw)
                    })
                    .await
                    .map_err(|e| SystemOpsError::CommandFailed(e.to_string()))?
                },
                move |res| {
                    btn_w.set_sensitive(!rt_bg.read_only_mode);
                    let entries = match res {
                        Ok(v) => v,
                        Err(err) => {
                            fb_bg.add_css_class("error");
                            let msg = match loc {
                                UiLocale::ZhCn => format!("读取 /etc/hosts 备份失败：{err}"),
                                UiLocale::EnUs => format!("Failed reading /etc/hosts backup: {err}"),
                            };
                            fb_bg.set_text(&msg);
                            coord_bg.toast(&msg);
                            return;
                        }
                    };
                    let heading = tr(
                        loc,
                        "从历史备份恢复托管 Hosts 区块？",
                        "Restore Managed /etc/hosts Block?",
                    );
                    let body = match loc {
                        UiLocale::ZhCn => format!(
                            "将从备份“{bak_id}”读取并恢复 {} 条托管自定义映射（系统与手动条目仍保持不变），并请求 Polkit 授权写入。是否继续？",
                            entries.len()
                        ),
                        UiLocale::EnUs => format!(
                            "Restores {} managed entry(ies) from backup \"{bak_id}\" inside the isolated NiriDesk block via Polkit. System and manual lines remain untouched. Continue?",
                            entries.len()
                        ),
                    };
                    let btn_run = btn_w.clone();
                    let rt_apply = rt_bg.clone();
                    let coord_apply = coord_bg.clone();
                    let ref_apply = Rc::clone(&ref_bg);
                    let fb_apply = fb_bg.clone();
                    confirm_suggested(
                        Some(&btn_w),
                        heading,
                        &body,
                        tr(loc, "授权恢复", "Restore Backup"),
                        loc,
                        move || {
                            btn_run.set_sensitive(false);
                            let btn_done = btn_run.clone();
                            let coord_done = coord_apply.clone();
                            let ref_done = Rc::clone(&ref_apply);
                            let fb_done = fb_apply.clone();
                            coord_apply.spawn_scoped(
                                &rt_apply,
                                async move { apply_etc_hosts_entries_via_polkit(&entries).await },
                                move |apply_res| {
                                    btn_done.set_sensitive(true);
                                    match apply_res {
                                        Ok(()) => {
                                            fb_done.remove_css_class("error");
                                            let msg = tr(
                                                loc,
                                                "已从历史备份恢复 /etc/hosts 托管区块。",
                                                "Restored managed /etc/hosts block from backup.",
                                            );
                                            fb_done.set_text(msg);
                                            coord_done.toast(msg);
                                            ref_done(false);
                                        }
                                        Err(SystemOpsError::PermissionDenied(_)) => {
                                            let msg = tr(
                                                loc,
                                                "已取消 Polkit 授权，未恢复备份。",
                                                "Polkit authorization cancelled; backup not restored.",
                                            );
                                            fb_done.set_text(msg);
                                            coord_done.toast(msg);
                                        }
                                        Err(err) => {
                                            fb_done.add_css_class("error");
                                            let msg = match loc {
                                                UiLocale::ZhCn => {
                                                    format!("恢复 /etc/hosts 备份失败：{err}")
                                                }
                                                UiLocale::EnUs => {
                                                    format!("Failed restoring /etc/hosts backup: {err}")
                                                }
                                            };
                                            fb_done.set_text(&msg);
                                            coord_done.toast(&msg);
                                        }
                                    }
                                },
                            );
                        },
                        || {},
                    );
                },
            );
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
                    "Backs up /etc/hosts and requests Polkit authorization to apply {} custom entry(ies) inside the isolated NiriDesk block without modifying system entries. Continue?",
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

/// Deduplicated union of active kernel WireGuard interfaces and active NM VPN/tunnel profiles.
/// Avoids under-counting when e.g. one kernel WireGuard interface and one OpenVPN profile run
/// simultaneously, while avoiding double-counting a single NM-managed WireGuard tunnel.
pub(super) fn count_active_vpn_tunnels(
    wg_ifaces: &[WireGuardInterfaceInfo],
    nm_conns: &[NmSavedConnection],
) -> usize {
    let mut keys: HashSet<String> = HashSet::new();
    for iface in wg_ifaces {
        if iface.operstate.eq_ignore_ascii_case("up") {
            let name = iface.interface.trim().to_ascii_lowercase();
            if !name.is_empty() {
                keys.insert(format!("if:{name}"));
            }
        }
    }
    for conn in nm_conns {
        if conn.is_vpn_or_tunnel && conn.is_active {
            if let Some(ref dev) = conn.device
                && !dev.trim().is_empty()
            {
                keys.insert(format!("if:{}", dev.trim().to_ascii_lowercase()));
            } else {
                keys.insert(format!("uuid:{}", conn.uuid.trim().to_ascii_lowercase()));
            }
        }
    }
    keys.len()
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
