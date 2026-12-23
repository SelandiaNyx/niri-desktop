//! Card `"net-vpn"` (WireGuard kernel interface telemetry & NM VPN/tunnel profiles) for
//! `network_remote::vpn_proxy_hosts`.

use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    NmSavedConnection, WireGuardInterfaceInfo, probe_nm_saved_connections,
    probe_wireguard_interfaces, set_nm_connection_active, set_nm_connection_autoconnect,
};

use super::super::wifi_interfaces::connection_type_label;
use super::super::NetSyncHooks;
use crate::domains::{
    BadgeKind, DomainCoordinator, build_group_label, build_list, build_section_card,
    clear_box_children, configure_ellipsize, confirm_destructive, safe_icon, set_badge_state,
    set_pointer,
};
use crate::i18n_helpers::format_bytes_compact;
use crate::runtime::StudioRuntime;

/// Build Card `"net-vpn"` for WireGuard kernel telemetry & VPN NetworkManager profiles.
pub(in crate::domains::network_remote) fn build_vpn_wireguard_card(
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


/// Deduplicated union of active kernel WireGuard interfaces and active NM VPN/tunnel profiles.
/// Avoids under-counting when e.g. one kernel WireGuard interface and one OpenVPN profile run
/// simultaneously, while avoiding double-counting a single NM-managed WireGuard tunnel.
pub(in crate::domains::network_remote) fn count_active_vpn_tunnels(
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

pub(in crate::domains::network_remote) fn format_vpn_active_badge(active_count: usize, locale: UiLocale) -> String {
    match locale {
        UiLocale::ZhCn => format!("活跃隧道 {active_count}"),
        UiLocale::EnUs => format!("{active_count} Active"),
    }
}
