//! Toolbar control wiring for `task_manager::card_shell`: sort/scope/view
//! pill groups, page reset and manual refresh buttons.
//!
//! - **Owns**: Connecting GTK signals on toolbar controls to `TaskCardState` via weak widget and
//!   weak callback-slot handles.
//! - **Does NOT own**: Live 2s polling timer lifecycle (`lifecycle.rs`) or row/tree population.
//! - **Safety**: Every signal handler captures only `glib::WeakRef` handles for sibling buttons
//!   and `ProcRefreshWeakSlot` for render/refresh callbacks, preventing strong GTK cycles and
//!   guaranteeing post-destroy callbacks become safe no-ops.

use std::cell::Cell;
use std::rc::Rc;

use gtk4::prelude::*;

use super::super::paging::ProcessPages;
use super::super::{ProcScopeFilter, ProcSortMode, ProcViewMode};
use super::state::{TaskCardState, invoke_weak_slot};
use crate::domains::set_pill_active;

/// Borrowed handles to the toolbar widgets wired by [`wire_controls`].
pub(super) struct CardControlButtons<'a> {
    pub(super) sort_cpu: &'a gtk4::Button,
    pub(super) sort_ram: &'a gtk4::Button,
    pub(super) sort_name: &'a gtk4::Button,
    pub(super) scope_user: &'a gtk4::Button,
    pub(super) scope_all: &'a gtk4::Button,
    pub(super) scope_gpu: &'a gtk4::Button,
    pub(super) view_tree: &'a gtk4::Button,
    pub(super) view_flat: &'a gtk4::Button,
    pub(super) refresh: &'a gtk4::Button,
}

/// Wire a mutually exclusive pill button group using weak sibling button references so buttons
/// never keep one another strongly alive through signal closures.
fn wire_pill_group<T: Copy + 'static>(
    buttons: &[(&gtk4::Button, T)],
    target: &Rc<Cell<T>>,
    pages: &Rc<ProcessPages>,
    render_weak: &super::super::ProcRefreshWeakSlot,
) {
    let weak_buttons: Vec<glib::WeakRef<gtk4::Button>> =
        buttons.iter().map(|(btn, _)| btn.downgrade()).collect();

    for (active_idx, (btn, value)) in buttons.iter().enumerate() {
        let target_c = Rc::clone(target);
        let pages = Rc::clone(pages);
        let render_c = render_weak.clone();
        let group_w = weak_buttons.clone();
        let val = *value;
        btn.connect_clicked(move |_| {
            target_c.set(val);
            pages.reset();
            for (idx, w) in group_w.iter().enumerate() {
                if let Some(b) = w.upgrade() {
                    set_pill_active(&b, idx == active_idx);
                }
            }
            invoke_weak_slot(&render_c);
        });
    }
}

/// Connect sort, scope, view and manual refresh. Search has its own input lifecycle.
pub(super) fn wire_controls(state: &TaskCardState, btns: CardControlButtons<'_>) {
    wire_pill_group(
        &[
            (btns.sort_cpu, ProcSortMode::Cpu),
            (btns.sort_ram, ProcSortMode::Ram),
            (btns.sort_name, ProcSortMode::Name),
        ],
        &state.sort,
        &state.pages,
        &state.render_procs_weak,
    );

    wire_pill_group(
        &[
            (btns.scope_user, ProcScopeFilter::User),
            (btns.scope_all, ProcScopeFilter::All),
            (btns.scope_gpu, ProcScopeFilter::GpuOnly),
        ],
        &state.scope,
        &state.pages,
        &state.render_procs_weak,
    );

    wire_pill_group(
        &[
            (btns.view_tree, ProcViewMode::GroupedTree),
            (btns.view_flat, ProcViewMode::FlatList),
        ],
        &state.view_mode,
        &state.pages,
        &state.render_procs_weak,
    );

    {
        let refresh_weak = state.refresh_procs_weak.clone();
        btns.refresh.connect_clicked(move |_| {
            invoke_weak_slot(&refresh_weak);
        });
    }
}
