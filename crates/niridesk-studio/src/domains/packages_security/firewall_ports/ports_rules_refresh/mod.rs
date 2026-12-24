//! Async ports/rules refresh closure and active firewall rules renderer (with Polkit rule delete)
//! for `packages_security::firewall_ports`.
//!
//! - **Submodules**:
//!   - `mod.rs`: `RulesRenderSlot`, `PortsRulesUi`, `WeakPortsRulesWidgets`, monotonic
//!     `refresh_gen` probe guard, and `build_rules_refresh_fn`.
//!   - `empty_and_install.rs`: Pure badge/empty-message/Bidi-sanitizer helpers, missing-backend
//!     `ufw` install flow, and empty rules inset.
//!   - `rule_rows.rs`: Rule row renderer with Bidi-sanitized display text and Polkit UFW/firewalld
//!     delete handlers.
//!   - `tests.rs`: Focused unit tests for single-language badges/messages and rule text sanitizer.
//! - **UI Design Freeze**: Preserves 100% identical widget tree, CSS classes, tooltips, accessible
//!   labels, and `zh_CN`/`en_US` single-language copy.

mod empty_and_install;
mod rule_rows;

#[cfg(test)]
mod tests;

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk4::glib;
use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    FirewallBackendKind, FirewallRulesSnapshot, ListeningPortInfo, probe_firewall_rules,
    probe_listening_ports,
};

use self::empty_and_install::{
    append_empty_rules_section, append_missing_backend_section, firewall_state_badge_spec,
};
use self::rule_rows::append_active_rule_rows;
use super::super::shared::{AppControlShared, DomainSyncHooks};
use super::helpers::firewall_backend_badge_text;
use crate::domains::{DomainCoordinator, clear_box_children};
use crate::runtime::StudioRuntime;

pub(super) type RulesRenderSlot = Rc<RefCell<Option<Rc<dyn Fn(FirewallRulesSnapshot)>>>>;

pub(super) struct PortsRulesUi<'a> {
    pub(super) shared: &'a AppControlShared,
    pub(super) hooks: &'a DomainSyncHooks,
    pub(super) refresh_btn: &'a gtk4::Button,
    pub(super) fw_backend_badge: &'a gtk4::Label,
    pub(super) fw_state_badge: &'a gtk4::Label,
    pub(super) port_entry: &'a gtk4::Entry,
    pub(super) proto_dd: &'a gtk4::DropDown,
    pub(super) action_dd: &'a gtk4::DropDown,
    pub(super) add_rule_btn: &'a gtk4::Button,
    pub(super) rules_list_box: &'a gtk4::Box,
    pub(super) current_backend: &'a Rc<RefCell<FirewallBackendKind>>,
    pub(super) rules_busy: &'a Rc<Cell<bool>>,
    pub(super) render_ports: &'a Rc<dyn Fn(Vec<ListeningPortInfo>)>,
}

#[derive(Clone)]
pub(super) struct WeakPortsRulesWidgets {
    pub(super) refresh_btn: glib::WeakRef<gtk4::Button>,
    pub(super) fw_backend_badge: glib::WeakRef<gtk4::Label>,
    pub(super) fw_state_badge: glib::WeakRef<gtk4::Label>,
    pub(super) port_entry: glib::WeakRef<gtk4::Entry>,
    pub(super) proto_dd: glib::WeakRef<gtk4::DropDown>,
    pub(super) action_dd: glib::WeakRef<gtk4::DropDown>,
    pub(super) add_rule_btn: glib::WeakRef<gtk4::Button>,
    pub(super) rules_list_box: glib::WeakRef<gtk4::Box>,
}

pub(super) fn build_rules_refresh_fn(
    ui: PortsRulesUi<'_>,
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    loc: UiLocale,
) -> (RulesRenderSlot, Rc<dyn Fn(bool)>) {
    let weak = WeakPortsRulesWidgets {
        refresh_btn: ui.refresh_btn.downgrade(),
        fw_backend_badge: ui.fw_backend_badge.downgrade(),
        fw_state_badge: ui.fw_state_badge.downgrade(),
        port_entry: ui.port_entry.downgrade(),
        proto_dd: ui.proto_dd.downgrade(),
        action_dd: ui.action_dd.downgrade(),
        add_rule_btn: ui.add_rule_btn.downgrade(),
        rules_list_box: ui.rules_list_box.downgrade(),
    };

    let render_rules_slot: RulesRenderSlot = Rc::new(RefCell::new(None));
    let refresh_gen = Rc::new(Cell::new(0_u64));

    let refresh_all_fn: Rc<dyn Fn(bool)> = {
        let rt_c = runtime.clone();
        let coord_c = coord.clone();
        let btn_w = weak.refresh_btn.clone();
        let rp = Rc::clone(ui.render_ports);
        let rr_weak = Rc::downgrade(&render_rules_slot);
        let busy_c = Rc::clone(ui.rules_busy);
        let gen_c = Rc::clone(&refresh_gen);

        Rc::new(move |show_toast: bool| {
            if busy_c.get() {
                return;
            }
            let next_gen = gen_c.get().wrapping_add(1);
            gen_c.set(next_gen);
            if let Some(b) = btn_w.upgrade() {
                b.set_sensitive(false);
            }
            let btn_done = btn_w.clone();
            let rp_done = Rc::clone(&rp);
            let rr_done = rr_weak.clone();
            let coord_done = coord_c.clone();
            let busy_done = Rc::clone(&busy_c);
            let gen_done = Rc::clone(&gen_c);

            coord_c.spawn_scoped(
                &rt_c,
                async move { tokio::join!(probe_listening_ports(), probe_firewall_rules()) },
                move |(ports, rules_snap)| {
                    if gen_done.get() != next_gen {
                        return;
                    }
                    if !busy_done.get()
                        && let Some(b) = btn_done.upgrade()
                    {
                        b.set_sensitive(true);
                    }
                    rp_done(ports);
                    if let Some(rr_slot) = rr_done.upgrade()
                        && let Some(ref rr) = *rr_slot.borrow()
                    {
                        rr(rules_snap);
                    }
                    if show_toast {
                        coord_done.toast(tr(
                            loc,
                            "已刷新监听端口与防火墙规则列表。",
                            "Refreshed listening ports and firewall rules.",
                        ));
                    }
                },
            );
        })
    };

    {
        let w = weak.clone();
        let bk_slot = Rc::clone(ui.current_backend);
        let busy_slot = Rc::clone(ui.rules_busy);
        let gen_slot = Rc::clone(&refresh_gen);
        let rt_c = runtime.clone();
        let coord_c = coord.clone();
        let shared_c = ui.shared.clone();
        let hooks_c = ui.hooks.clone();
        let ref_all = Rc::clone(&refresh_all_fn);

        *render_rules_slot.borrow_mut() = Some(Rc::new(move |snap: FirewallRulesSnapshot| {
            let (
                Some(rules_w),
                Some(bk_badge),
                Some(st_badge),
                Some(p_entry),
                Some(pr_dd),
                Some(ac_dd),
                Some(add_b),
            ) = (
                w.rules_list_box.upgrade(),
                w.fw_backend_badge.upgrade(),
                w.fw_state_badge.upgrade(),
                w.port_entry.upgrade(),
                w.proto_dd.upgrade(),
                w.action_dd.upgrade(),
                w.add_rule_btn.upgrade(),
            )
            else {
                return;
            };
            *bk_slot.borrow_mut() = snap.backend;
            bk_badge.set_text(firewall_backend_badge_text(snap.backend, loc));

            st_badge.remove_css_class("nd-badge-ok");
            st_badge.remove_css_class("nd-badge-warn");
            let (state_lbl, state_cls) = firewall_state_badge_spec(snap.backend, snap.active, loc);
            st_badge.set_text(state_lbl);
            if let Some(cls) = state_cls {
                st_badge.add_css_class(cls);
            }

            let controls_ok = !rt_c.read_only_mode
                && snap.backend != FirewallBackendKind::None
                && !busy_slot.get();
            p_entry.set_sensitive(controls_ok);
            pr_dd.set_sensitive(controls_ok);
            ac_dd.set_sensitive(controls_ok);
            add_b.set_sensitive(controls_ok);

            clear_box_children(&rules_w);

            if snap.backend == FirewallBackendKind::None {
                append_missing_backend_section(
                    &rules_w,
                    &w.refresh_btn,
                    &rt_c,
                    &coord_c,
                    &shared_c,
                    &hooks_c,
                    &busy_slot,
                    &gen_slot,
                    &ref_all,
                    loc,
                );
                return;
            }

            if snap.rules.is_empty() {
                append_empty_rules_section(&rules_w, snap.backend, snap.active, loc);
                return;
            }

            append_active_rule_rows(
                &rules_w,
                &w.refresh_btn,
                snap.backend,
                snap.rules,
                &rt_c,
                &coord_c,
                &busy_slot,
                &gen_slot,
                &ref_all,
                loc,
            );
        }));
    }

    (render_rules_slot, refresh_all_fn)
}
