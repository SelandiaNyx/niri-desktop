//! Weak-ref-broken signal wiring for entry add buttons and search/sort controls
//! (`modules_card::view_build`).
//!
//! What this file owns:
//! - Connecting `btn_add_autoload <-> autoload_entry` and `btn_add_blacklist <-> blacklist_entry`
//!   with `glib::WeakRef` to break mutual strong cycles.
//! - Enforcing `read_only_mode`, `op_busy`, module-name validation, and protected-module warnings.
//! - Connecting `mod_search` and `btn_sort_name <-> btn_sort_mem` with weak refs.
//!
//! What this file does NOT own: widget layout (`widgets.rs`), Polkit execution (`polkit_exec.rs`),
//! or `/proc/modules` background probing (`probe.rs`).

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    KernelModulesSnapshot, SystemOpsError, validate_blacklist_module_name,
    validate_kernel_module_name,
};

use super::super::super::helpers::{ApplyModuleListFn, ModuleSortMode, toggle_module_in_list};
use super::copy::{
    format_autoload_confirm_body, format_blacklist_confirm_body, invalid_module_name_msg,
    protected_module_blocked_msg,
};
use crate::domains::{DomainCoordinator, set_pill_active};

pub(super) struct EntryAddCtx<'a> {
    pub(super) coord: &'a DomainCoordinator,
    pub(super) snapshot_rc: &'a Rc<RefCell<KernelModulesSnapshot>>,
    pub(super) op_busy: &'a Rc<Cell<bool>>,
    pub(super) kmod_status_lbl: &'a gtk4::Label,
    pub(super) autoload_entry: &'a gtk4::Entry,
    pub(super) btn_add_autoload: &'a gtk4::Button,
    pub(super) blacklist_entry: &'a gtk4::Entry,
    pub(super) btn_add_blacklist: &'a gtk4::Button,
    pub(super) apply_autoload_list: &'a ApplyModuleListFn,
    pub(super) apply_blacklist_list: &'a ApplyModuleListFn,
    pub(super) read_only_mode: bool,
    pub(super) loc: UiLocale,
}

fn show_validation_error(
    st_lbl_w: &glib::WeakRef<gtk4::Label>,
    coord: &DomainCoordinator,
    msg: &str,
) {
    if let Some(st_lbl) = st_lbl_w.upgrade() {
        st_lbl.add_css_class("error");
        st_lbl.set_text(msg);
    }
    coord.toast(msg);
}

fn wire_entry_activate(entry: &gtk4::Entry, btn: &gtk4::Button) {
    let btn_w = btn.downgrade();
    entry.connect_activate(move |_| {
        if let Some(btn_act) = btn_w.upgrade()
            && btn_act.is_sensitive()
        {
            btn_act.emit_clicked();
        }
    });
}

pub(super) fn wire_entry_add_buttons(ctx: EntryAddCtx<'_>) {
    let rt_ro = ctx.read_only_mode;
    let loc = ctx.loc;

    // Auto-load add button <-> entry (weak refs break mutual strong cycle).
    {
        let entry_al_w = ctx.autoload_entry.downgrade();
        let snap_r = Rc::clone(ctx.snapshot_rc);
        let st_lbl_w = ctx.kmod_status_lbl.downgrade();
        let coord_a = ctx.coord.clone();
        let busy_a = Rc::clone(ctx.op_busy);
        let exec_al = Rc::clone(ctx.apply_autoload_list);
        ctx.btn_add_autoload.connect_clicked(move |b| {
            if rt_ro || busy_a.get() {
                return;
            }
            let Some(entry_al) = entry_al_w.upgrade() else {
                return;
            };
            let raw = entry_al.text();
            match validate_kernel_module_name(&raw) {
                Ok(valid) => {
                    let cur = snap_r.borrow().autoload_configured.clone();
                    let next = toggle_module_in_list(&cur, &valid, true);
                    let body = format_autoload_confirm_body(&valid, loc);
                    exec_al(
                        b.upcast_ref::<gtk4::Widget>(),
                        next,
                        body,
                        Some(entry_al_w.clone()),
                    );
                }
                Err(_) => show_validation_error(&st_lbl_w, &coord_a, invalid_module_name_msg(loc)),
            }
        });
        wire_entry_activate(ctx.autoload_entry, ctx.btn_add_autoload);
    }

    // Blacklist add button <-> entry (weak refs break mutual strong cycle).
    {
        let entry_bl_w = ctx.blacklist_entry.downgrade();
        let snap_r = Rc::clone(ctx.snapshot_rc);
        let st_lbl_w = ctx.kmod_status_lbl.downgrade();
        let coord_b = ctx.coord.clone();
        let busy_b = Rc::clone(ctx.op_busy);
        let exec_bl = Rc::clone(ctx.apply_blacklist_list);
        ctx.btn_add_blacklist.connect_clicked(move |b| {
            if rt_ro || busy_b.get() {
                return;
            }
            let Some(entry_bl) = entry_bl_w.upgrade() else {
                return;
            };
            let raw = entry_bl.text();
            match validate_blacklist_module_name(&raw) {
                Ok(valid) => {
                    let cur = snap_r.borrow().blacklisted_configured.clone();
                    let next = toggle_module_in_list(&cur, &valid, true);
                    let body = format_blacklist_confirm_body(&valid, loc);
                    exec_bl(
                        b.upcast_ref::<gtk4::Widget>(),
                        next,
                        body,
                        Some(entry_bl_w.clone()),
                    );
                }
                Err(SystemOpsError::PermissionDenied(_)) => {
                    show_validation_error(&st_lbl_w, &coord_b, protected_module_blocked_msg(loc));
                }
                Err(_) => show_validation_error(&st_lbl_w, &coord_b, invalid_module_name_msg(loc)),
            }
        });
        wire_entry_activate(ctx.blacklist_entry, ctx.btn_add_blacklist);
    }
}

pub(super) fn wire_search_and_sort(
    mod_search: &gtk4::SearchEntry,
    btn_sort_name: &gtk4::Button,
    btn_sort_mem: &gtk4::Button,
    sort_mode: Rc<Cell<ModuleSortMode>>,
    render_fn: &Rc<dyn Fn()>,
) {
    {
        let r_s = Rc::clone(render_fn);
        mod_search.connect_search_changed(move |_| r_s());
    }
    // Weak refs break `btn_sort_name <-> btn_sort_mem` mutual cycle.
    {
        let sm = Rc::clone(&sort_mode);
        let bn_w = btn_sort_name.downgrade();
        let bm_w = btn_sort_mem.downgrade();
        let r_n = Rc::clone(render_fn);
        btn_sort_name.connect_clicked(move |_| {
            sm.set(ModuleSortMode::Name);
            if let Some(bn) = bn_w.upgrade() {
                set_pill_active(&bn, true);
            }
            if let Some(bm) = bm_w.upgrade() {
                set_pill_active(&bm, false);
            }
            r_n();
        });
    }
    {
        let sm = sort_mode;
        let bn_w = btn_sort_name.downgrade();
        let bm_w = btn_sort_mem.downgrade();
        let r_m = Rc::clone(render_fn);
        btn_sort_mem.connect_clicked(move |_| {
            sm.set(ModuleSortMode::MemoryDesc);
            if let Some(bn) = bn_w.upgrade() {
                set_pill_active(&bn, false);
            }
            if let Some(bm) = bm_w.upgrade() {
                set_pill_active(&bm, true);
            }
            r_m();
        });
    }
}
