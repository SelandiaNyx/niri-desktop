//! Widget construction and weak-ref-broken signal wiring for `"kernel-modules"`.
//!
//! Decomposed into cohesive submodules under `modules_card/view_build/`:
//! - `copy`: single-language copy formatters and Bidi/control-char display sanitization.
//! - `widgets`: card chrome, drop-in policy insets (`read_only_mode` guarded), and explorer list.
//! - `wiring`: weak-ref-broken button/entry add handlers, validation/protected warnings, and sort.
//! - `probe`: async `/proc/modules` prober and weak-ref-broken refresh button wiring.
//! - `tests`: pure unit tests covering Bidi sanitization and single-language copy helpers.
//!
//! Preserves all 4 cycle-breaking `glib::WeakRef` boundaries:
//! `btn_add_autoload <-> autoload_entry`, `btn_add_blacklist <-> blacklist_entry`,
//! `btn_sort_name <-> btn_sort_mem`, and `refresh_btn -> trigger_probe -> refresh_btn`,
//! plus `render_slot` teardown on `card.connect_destroy`.

mod copy;
mod probe;
mod widgets;
mod wiring;

pub(super) use self::copy::{MODULE_ERROR_MAX_CHARS, sanitize_display_text};

#[cfg(test)]
mod tests;

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_ipc::UiLocale;
use niridesk_sys::KernelModulesSnapshot;

use super::super::super::{ConfigsAuditHooks, VoidSyncHook};
use super::super::helpers::ModuleSortMode;
use super::super::modules_rows::{ModulesRenderCtx, build_modules_render_fn};
use super::polkit_exec::{PolkitExecCtx, build_autoload_executor, build_blacklist_executor};
use crate::domains::DomainCoordinator;
use crate::runtime::StudioRuntime;

pub(in crate::domains::configs_audit) fn build_kernel_modules_card(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    hooks: &ConfigsAuditHooks,
    loc: UiLocale,
) -> gtk4::Box {
    let ui = widgets::build_card_widgets(runtime.read_only_mode, loc);

    let snapshot_rc: Rc<RefCell<KernelModulesSnapshot>> =
        Rc::new(RefCell::new(KernelModulesSnapshot::default()));
    let probed_once = Rc::new(Cell::new(false));
    let sort_mode = Rc::new(Cell::new(ModuleSortMode::Name));
    let op_busy = Rc::new(Cell::new(false));
    let render_slot: VoidSyncHook = Rc::new(RefCell::new(None));
    let weak_render_slot = Rc::downgrade(&render_slot);

    let exec_ctx = PolkitExecCtx {
        runtime: runtime.clone(),
        coord: coord.clone(),
        hooks: hooks.clone(),
        snapshot_rc: Rc::clone(&snapshot_rc),
        op_busy: Rc::clone(&op_busy),
        status_lbl_weak: ui.kmod_status_lbl.downgrade(),
        weak_render_slot,
        loc,
    };
    let apply_autoload_list = build_autoload_executor(&exec_ctx);
    let apply_blacklist_list = build_blacklist_executor(&exec_ctx);

    let render_fn = build_modules_render_fn(ModulesRenderCtx {
        snapshot_rc: &snapshot_rc,
        probed_once: &probed_once,
        op_busy: &op_busy,
        sort_mode: &sort_mode,
        mod_search: &ui.mod_search,
        refresh_btn: &ui.refresh_btn,
        autoload_entry: &ui.autoload_entry,
        blacklist_entry: &ui.blacklist_entry,
        btn_add_autoload: &ui.btn_add_autoload,
        btn_add_blacklist: &ui.btn_add_blacklist,
        list_box: &ui.list_box,
        loaded_badge: &ui.loaded_badge,
        visible_badge: &ui.visible_badge,
        autoload_flow: &ui.autoload_flow,
        blacklist_flow: &ui.blacklist_flow,
        autoload_count_badge: &ui.autoload_count_badge,
        blacklist_count_badge: &ui.blacklist_count_badge,
        apply_autoload_list: &apply_autoload_list,
        apply_blacklist_list: &apply_blacklist_list,
        ro: runtime.read_only_mode,
        loc,
    });

    *render_slot.borrow_mut() = Some(Rc::clone(&render_fn));
    {
        let slot_clear = Rc::clone(&render_slot);
        ui.card.connect_destroy(move |_| {
            *slot_clear.borrow_mut() = None;
        });
    }
    render_fn();

    wiring::wire_entry_add_buttons(wiring::EntryAddCtx {
        coord,
        snapshot_rc: &snapshot_rc,
        op_busy: &op_busy,
        kmod_status_lbl: &ui.kmod_status_lbl,
        autoload_entry: &ui.autoload_entry,
        btn_add_autoload: &ui.btn_add_autoload,
        blacklist_entry: &ui.blacklist_entry,
        btn_add_blacklist: &ui.btn_add_blacklist,
        apply_autoload_list: &apply_autoload_list,
        apply_blacklist_list: &apply_blacklist_list,
        read_only_mode: runtime.read_only_mode,
        loc,
    });

    wiring::wire_search_and_sort(
        &ui.mod_search,
        &ui.btn_sort_name,
        &ui.btn_sort_mem,
        sort_mode,
        &render_fn,
    );

    probe::wire_modules_probe(probe::ProbeWiringCtx {
        runtime,
        coord,
        snapshot_rc: &snapshot_rc,
        probed_once: &probed_once,
        op_busy: &op_busy,
        render_fn: &render_fn,
        refresh_btn: &ui.refresh_btn,
        kmod_status_lbl: &ui.kmod_status_lbl,
        loc,
    });

    ui.card
}
