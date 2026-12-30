//! Toolbar control wiring for `task_manager::card_shell`: debounced search, sort/scope/view
//! pill groups, expand-all, and manual refresh buttons.
//!
//! - **Owns**: Connecting GTK signals on toolbar controls to `TaskCardState` via weak widget and
//!   weak callback-slot handles.
//! - **Does NOT own**: Live 2s polling timer lifecycle (`lifecycle.rs`) or row/tree population.
//! - **Safety**: Every signal handler captures only `glib::WeakRef` handles for sibling buttons
//!   and `ProcRefreshWeakSlot` for render/refresh callbacks, preventing strong GTK cycles and
//!   guaranteeing post-destroy callbacks become safe no-ops.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use gtk4::prelude::*;

use super::super::{ProcScopeFilter, ProcSortMode, ProcViewMode};
use super::state::{TaskCardState, invoke_weak_slot};
use crate::domains::{DomainCoordinator, set_pill_active};

/// Borrowed handles to the toolbar widgets wired by [`wire_controls`].
pub(super) struct CardControlButtons<'a> {
    pub(super) search: &'a gtk4::SearchEntry,
    pub(super) sort_cpu: &'a gtk4::Button,
    pub(super) sort_ram: &'a gtk4::Button,
    pub(super) sort_name: &'a gtk4::Button,
    pub(super) scope_user: &'a gtk4::Button,
    pub(super) scope_all: &'a gtk4::Button,
    pub(super) scope_gpu: &'a gtk4::Button,
    pub(super) view_tree: &'a gtk4::Button,
    pub(super) view_flat: &'a gtk4::Button,
    pub(super) expand: &'a gtk4::Button,
    pub(super) refresh: &'a gtk4::Button,
}

/// Wire a mutually exclusive pill button group using weak sibling button references so buttons
/// never keep one another strongly alive through signal closures.
fn wire_pill_group<T: Copy + 'static>(
    buttons: &[(&gtk4::Button, T)],
    target: &Rc<Cell<T>>,
    reset_show_all: Option<&Rc<Cell<bool>>>,
    render_weak: &super::super::ProcRefreshWeakSlot,
) {
    let weak_buttons: Vec<glib::WeakRef<gtk4::Button>> =
        buttons.iter().map(|(btn, _)| btn.downgrade()).collect();

    for (active_idx, (btn, value)) in buttons.iter().enumerate() {
        let target_c = Rc::clone(target);
        let reset_c = reset_show_all.map(Rc::clone);
        let render_c = render_weak.clone();
        let group_w = weak_buttons.clone();
        let val = *value;
        btn.connect_clicked(move |_| {
            target_c.set(val);
            if let Some(show_all) = &reset_c {
                show_all.set(false);
            }
            for (idx, w) in group_w.iter().enumerate() {
                if let Some(b) = w.upgrade() {
                    set_pill_active(&b, idx == active_idx);
                }
            }
            invoke_weak_slot(&render_c);
        });
    }
}

/// Take and remove a pending `glib::SourceId`, dropping the `RefMut` borrow before `remove()`.
fn cancel_timer_slot(slot: &RefCell<Option<glib::SourceId>>) {
    let pending = slot.try_borrow_mut().ok().and_then(|mut g| g.take());
    if let Some(id) = pending {
        id.remove();
    }
}

/// Connect debounced search, sort/scope/view pills, expand-all, and manual refresh signals.
pub(super) fn wire_controls(
    coord: &DomainCoordinator,
    state: &TaskCardState,
    btns: CardControlButtons<'_>,
) {
    {
        let render_weak = state.render_procs_weak.clone();
        let timer_slot = Rc::clone(&state.search_debounce);
        let coord_c = coord.clone();
        let expected_gen = coord.generation();
        btns.search.connect_search_changed(move |entry| {
            cancel_timer_slot(&timer_slot);
            if !entry.is_mapped() {
                return;
            }
            let ren_cb = render_weak.clone();
            let slot_cb = Rc::clone(&timer_slot);
            let coord_cb = coord_c.clone();
            let source_id = glib::timeout_add_local_once(Duration::from_millis(120), move || {
                if let Ok(mut slot) = slot_cb.try_borrow_mut() {
                    *slot = None;
                }
                if coord_cb.generation() != expected_gen {
                    return;
                }
                invoke_weak_slot(&ren_cb);
            });
            if let Ok(mut slot) = timer_slot.try_borrow_mut() {
                *slot = Some(source_id);
            } else {
                source_id.remove();
            }
        });
    }
    {
        let timer_unmap = Rc::clone(&state.search_debounce);
        btns.search.connect_unmap(move |_| {
            cancel_timer_slot(&timer_unmap);
        });
    }
    {
        let timer_destroy = Rc::clone(&state.search_debounce);
        btns.search.connect_destroy(move |_| {
            cancel_timer_slot(&timer_destroy);
        });
    }

    wire_pill_group(
        &[
            (btns.sort_cpu, ProcSortMode::Cpu),
            (btns.sort_ram, ProcSortMode::Ram),
            (btns.sort_name, ProcSortMode::Name),
        ],
        &state.sort,
        None,
        &state.render_procs_weak,
    );

    wire_pill_group(
        &[
            (btns.scope_user, ProcScopeFilter::User),
            (btns.scope_all, ProcScopeFilter::All),
            (btns.scope_gpu, ProcScopeFilter::GpuOnly),
        ],
        &state.scope,
        Some(&state.show_all),
        &state.render_procs_weak,
    );

    wire_pill_group(
        &[
            (btns.view_tree, ProcViewMode::GroupedTree),
            (btns.view_flat, ProcViewMode::FlatList),
        ],
        &state.view_mode,
        Some(&state.show_all),
        &state.render_procs_weak,
    );

    {
        let show_all_c = Rc::clone(&state.show_all);
        let render_weak = state.render_procs_weak.clone();
        btns.expand.connect_clicked(move |_| {
            show_all_c.set(true);
            invoke_weak_slot(&render_weak);
        });
    }

    {
        let refresh_weak = state.refresh_procs_weak.clone();
        btns.refresh.connect_clicked(move |_| {
            invoke_weak_slot(&refresh_weak);
        });
    }
}
