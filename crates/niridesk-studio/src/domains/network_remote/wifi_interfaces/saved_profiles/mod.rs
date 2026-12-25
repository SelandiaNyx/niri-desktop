//! Card `"net-profiles"` (saved NetworkManager profiles: connect/disconnect, autoconnect, and
//! guarded deletion) for `network_remote::wifi_interfaces`.
//!
//! - **Owns**: Section card shell, weak renderer slot wiring (`mod.rs`), pure Bidi-safe copy
//!   formatters (`format.rs`), row builders (`row.rs`), and async NM actions (`actions.rs`).
//! - **Does NOT own**: Wi-Fi scanning/DNS/interfaces (`wifi_card/`, `list_builders/`),
//!   VPN/proxy/hosts (`vpn_proxy_hosts/`), or D-Bus backend queries (`niridesk_sys`).
//! - **Safety & fault isolation**: Captures only `glib::WeakRef` widget handles inside async and
//!   renderer closures, clears slots on `card.connect_destroy`, sends raw UUIDs to NM D-Bus,
//!   sanitizes display strings with `.nd-user-content`, and enforces `read_only_mode`.

mod actions;
mod format;
mod row;
#[cfg(test)]
mod tests;

use std::cell::RefCell;
use std::rc::Rc;

type RefreshFnSlot = Rc<RefCell<Option<Rc<dyn Fn()>>>>;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{NmSavedConnection, probe_nm_saved_connections};

use super::super::NetSyncHooks;
use super::helpers::format_profiles_count_badge;
use crate::domains::{
    BadgeKind, DomainCoordinator, build_list, build_section_card, clear_box_children,
    set_badge_state, set_pointer,
};
use crate::runtime::StudioRuntime;

use self::row::{
    ProfileRowContext, build_empty_profiles_row, build_probing_profiles_row, build_profile_row,
};

type ProfilesRenderer = Rc<dyn Fn(&[NmSavedConnection])>;
type ProfilesRendererSlot = Rc<RefCell<Option<ProfilesRenderer>>>;

/// Build Card `"net-profiles"` (Saved NetworkManager Profiles: connect/disconnect, autoconnect, safe delete).
pub(in crate::domains::network_remote) fn build_saved_profiles_card(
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
    list_box.append(&build_probing_profiles_row(loc));
    body.append(&list_box);

    let render_slot: ProfilesRendererSlot = Rc::new(RefCell::new(None));
    let render_slot_weak = Rc::downgrade(&render_slot);

    let refresh_profiles: Rc<dyn Fn()> = {
        let rt_r = runtime.clone();
        let coord_r = coord.clone();
        let btn_w = refresh_btn.downgrade();
        Rc::new(move || {
            if let Some(btn) = btn_w.upgrade() {
                btn.set_sensitive(false);
            }
            let btn_done_w = btn_w.clone();
            let slot_done = render_slot_weak.clone();
            coord_r.spawn_scoped(
                &rt_r,
                async move { probe_nm_saved_connections().await },
                move |profiles| {
                    if let Some(btn) = btn_done_w.upgrade() {
                        btn.set_sensitive(true);
                    }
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

    let render_profiles: ProfilesRenderer = {
        let list_w = list_box.downgrade();
        let badge_w = count_badge.downgrade();
        let row_ctx = ProfileRowContext {
            runtime: runtime.clone(),
            coord: coord.clone(),
            sync_hooks: sync_hooks.clone(),
            refresh_profiles: Rc::downgrade(&refresh_profiles),
            loc,
        };
        Rc::new(move |profiles: &[NmSavedConnection]| {
            let (Some(list_box), Some(badge)) = (list_w.upgrade(), badge_w.upgrade()) else {
                return;
            };
            clear_box_children(&list_box);
            let badge_txt = format_profiles_count_badge(profiles.len(), loc);
            let kind = if profiles.is_empty() { BadgeKind::Neutral } else { BadgeKind::Accent };
            set_badge_state(&badge, kind, &badge_txt);
            if profiles.is_empty() {
                list_box.append(&build_empty_profiles_row(loc));
                return;
            }
            for conn in profiles {
                list_box.append(&build_profile_row(conn, &row_ctx));
            }
        })
    };

    *render_slot.borrow_mut() = Some(render_profiles);
    let holder: RefreshFnSlot =
        Rc::new(RefCell::new(Some(Rc::clone(&refresh_profiles))));
    let hook_slot = Rc::clone(&sync_hooks.refresh_profiles);
    let slot_clear = Rc::clone(&render_slot);
    card.connect_destroy(move |_| {
        *slot_clear.borrow_mut() = None;
        *holder.borrow_mut() = None;
        *hook_slot.borrow_mut() = None;
    });

    refresh_profiles();
    refresh_btn.connect_clicked(move |_| refresh_profiles());
    card
}
