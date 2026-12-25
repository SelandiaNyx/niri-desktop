//! Card `"net-vpn"` (WireGuard kernel interface telemetry & NM VPN/tunnel profiles) for
//! `network_remote::vpn_proxy_hosts`.
//!
//! - **Submodules**:
//!   - `mod.rs`: Card shell, weak widget handles, monotonic `refresh_gen` probe guard,
//!     `connect_destroy` cleanup, and re-exports matching the pre-split API.
//!   - `helpers.rs`: Bidi/control display sanitization, deduplicated active-tunnel counting, and
//!     pure single-language copy formatters.
//!   - `wg_section.rs`: Kernel WireGuard interface & peer row renderer.
//!   - `nm_profiles_section.rs`: Saved NetworkManager VPN/tunnel rows with weak-ref async guards
//!     and raw-UUID D-Bus mutations.
//!   - `tests.rs`: Focused unit tests for sanitization, deduplication, and single-language copy.
//! - **UI Design Freeze**: Preserves exact widget tree, CSS classes (incl. `.nd-user-content`),
//!   tooltips, accessible relations, and pure `zh_CN`/`en_US` copy.

mod helpers;
mod nm_profiles_section;
mod wg_section;

#[cfg(test)]
mod tests;

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk4::glib;
use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    NmSavedConnection, WireGuardInterfaceInfo, probe_nm_saved_connections,
    probe_wireguard_interfaces,
};

pub(in crate::domains::network_remote) use self::helpers::{
    count_active_vpn_tunnels, format_vpn_active_badge,
};
use self::nm_profiles_section::render_nm_vpn_profiles;
use self::wg_section::render_wireguard_interfaces;
use super::super::NetSyncHooks;
use crate::domains::{BadgeKind, DomainCoordinator, build_group_label, build_list, build_section_card, set_badge_state, set_pointer};
use crate::runtime::StudioRuntime;

/// Weak widget handles captured by the long-lived VPN renderer and refresh closures so destroying
/// the card never leaks widgets through strong `Rc` closure cycles.
struct WeakVpnWidgets {
    wg_box: glib::WeakRef<gtk4::Box>,
    nm_box: glib::WeakRef<gtk4::Box>,
    status_badge: glib::WeakRef<gtk4::Label>,
}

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
    // Monotonic probe generation prevents older overlapping probes from clobbering newer state.
    let refresh_gen = Rc::new(Cell::new(0_u64));

    let refresh_vpn: Rc<dyn Fn()> = {
        let rt_r = runtime.clone();
        let coord_r = coord.clone();
        let btn_weak = refresh_btn.downgrade();
        let slot_r = render_slot_weak;
        let gen_r = Rc::clone(&refresh_gen);
        Rc::new(move || {
            let my_gen = gen_r.get().wrapping_add(1);
            gen_r.set(my_gen);
            if let Some(btn_live) = btn_weak.upgrade() {
                btn_live.set_sensitive(false);
            }
            let btn_done_weak = btn_weak.clone();
            let slot_done = slot_r.clone();
            let gen_done = Rc::clone(&gen_r);
            coord_r.spawn_scoped(
                &rt_r,
                async move {
                    tokio::join!(probe_wireguard_interfaces(), probe_nm_saved_connections())
                },
                move |(wg_ifaces, nm_conns)| {
                    if gen_done.get() != my_gen {
                        return;
                    }
                    if let Some(btn_done) = btn_done_weak.upgrade() {
                        btn_done.set_sensitive(true);
                    }
                    let f = slot_done.upgrade().and_then(|s| s.borrow().clone());
                    if let Some(f) = f {
                        f(&wg_ifaces, &nm_conns);
                    }
                },
            );
        })
    };
    *sync_hooks.refresh_vpn.borrow_mut() = Some(Rc::downgrade(&refresh_vpn));
    let refresh_vpn_weak = Rc::downgrade(&refresh_vpn);

    let weak_widgets = WeakVpnWidgets {
        wg_box: wg_box.downgrade(),
        nm_box: nm_vpn_box.downgrade(),
        status_badge: status_badge.downgrade(),
    };

    let render_vpn: VpnRenderer = {
        let rt_c = runtime.clone();
        let coord_c = coord.clone();
        let hooks_c = sync_hooks.clone();
        let ref_self = refresh_vpn_weak;

        Rc::new(move |wg_ifaces, nm_conns| {
            let (Some(wg_w), Some(nm_w), Some(badge_w)) = (
                weak_widgets.wg_box.upgrade(),
                weak_widgets.nm_box.upgrade(),
                weak_widgets.status_badge.upgrade(),
            ) else {
                return;
            };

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

            render_wireguard_interfaces(&wg_w, wg_ifaces, loc);
            render_nm_vpn_profiles(
                &nm_w,
                &vpn_profiles,
                &rt_c,
                &coord_c,
                &hooks_c,
                &ref_self,
                loc,
            );
        })
    };

    *render_slot.borrow_mut() = Some(render_vpn);
    {
        let slot_clear = Rc::clone(&render_slot);
        type LocalVoidSlot = Rc<RefCell<Option<Rc<dyn Fn()>>>>;
        let holder: LocalVoidSlot = Rc::new(RefCell::new(Some(Rc::clone(&refresh_vpn))));
        let hook_slot = Rc::clone(&sync_hooks.refresh_vpn);
        let gen_invalidate = Rc::clone(&refresh_gen);
        card.connect_destroy(move |_| {
            gen_invalidate.set(gen_invalidate.get().wrapping_add(1));
            if let Ok(mut s) = slot_clear.try_borrow_mut() {
                *s = None;
            }
            if let Ok(mut h) = holder.try_borrow_mut() {
                *h = None;
            }
            if let Ok(mut hk) = hook_slot.try_borrow_mut() {
                *hk = None;
            }
        });
    }
    refresh_vpn();
    {
        let rf_weak = Rc::downgrade(&refresh_vpn);
        refresh_btn.connect_clicked(move |_| {
            if let Some(rf) = rf_weak.upgrade() {
                rf();
            }
        });
    }

    card
}
