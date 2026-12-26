//! State container, weak GTK widget bundle, and deterministic teardown helpers for
//! `task_manager::card_shell`.
//!
//! - **Owns**: `TaskCardState` (filter/sort/view cells, callback slots, debounce and live-poll
//!   `SourceId` slots, monotonic refresh generation) and `WeakCardWidgets`.
//! - **Does NOT own**: Widget construction, GTK signal wiring, or process row population.
//! - **Safety**: Storing only `glib::WeakRef` handles inside `WeakCardWidgets` guarantees closures
//!   never form strong GTK reference cycles; `clear_source_id` always `take()`s before `remove()`.

use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::rc::Rc;

use gtk4::prelude::ObjectExt;
use niridesk_sys::ProcessEntry;

use super::super::{ProcRefreshSlot, ProcRefreshWeakSlot, ProcScopeFilter, ProcSortMode, ProcViewMode};
use super::sanitize::sanitize_process_entries;

/// Shared mutable state and timer/callback slots for a single `"perf-processes"` card instance.
pub(super) struct TaskCardState {
    pub(super) sort: Rc<Cell<ProcSortMode>>,
    pub(super) scope: Rc<Cell<ProcScopeFilter>>,
    pub(super) view_mode: Rc<Cell<ProcViewMode>>,
    pub(super) show_all: Rc<Cell<bool>>,
    pub(super) expanded_groups: Rc<RefCell<HashSet<String>>>,
    pub(super) all_procs: Rc<RefCell<Vec<ProcessEntry>>>,
    pub(super) refresh_procs_slot: ProcRefreshSlot,
    pub(super) render_procs_slot: ProcRefreshSlot,
    pub(super) refresh_procs_weak: ProcRefreshWeakSlot,
    pub(super) render_procs_weak: ProcRefreshWeakSlot,
    pub(super) active_popovers: Rc<Cell<u32>>,
    pub(super) pending_live_render: Rc<Cell<bool>>,
    pub(super) refresh_in_flight: Rc<Cell<bool>>,
    pub(super) refresh_gen: Rc<Cell<u64>>,
    pub(super) search_debounce: Rc<RefCell<Option<glib::SourceId>>>,
    pub(super) live_timer_source: Rc<RefCell<Option<glib::SourceId>>>,
}

impl TaskCardState {
    pub(super) fn new(initial_procs: Vec<ProcessEntry>) -> Self {
        let refresh_procs_slot: ProcRefreshSlot = Rc::new(RefCell::new(None));
        let render_procs_slot: ProcRefreshSlot = Rc::new(RefCell::new(None));
        let refresh_procs_weak = Rc::downgrade(&refresh_procs_slot);
        let render_procs_weak = Rc::downgrade(&render_procs_slot);
        Self {
            sort: Rc::new(Cell::new(ProcSortMode::Cpu)),
            scope: Rc::new(Cell::new(ProcScopeFilter::User)),
            view_mode: Rc::new(Cell::new(ProcViewMode::GroupedTree)),
            show_all: Rc::new(Cell::new(false)),
            expanded_groups: Rc::new(RefCell::new(HashSet::new())),
            all_procs: Rc::new(RefCell::new(sanitize_process_entries(initial_procs))),
            refresh_procs_slot,
            render_procs_slot,
            refresh_procs_weak,
            render_procs_weak,
            active_popovers: Rc::new(Cell::new(0)),
            pending_live_render: Rc::new(Cell::new(false)),
            refresh_in_flight: Rc::new(Cell::new(false)),
            refresh_gen: Rc::new(Cell::new(0)),
            search_debounce: Rc::new(RefCell::new(None)),
            live_timer_source: Rc::new(RefCell::new(None)),
        }
    }
}

/// Weak references to card-owned child widgets so `render_procs` / `refresh_procs` closures never
/// form strong GTK reference cycles with the buttons and entries that invoke them.
#[derive(Clone)]
pub(super) struct WeakCardWidgets {
    pub(super) search: glib::WeakRef<gtk4::SearchEntry>,
    pub(super) list_box: glib::WeakRef<gtk4::Box>,
    pub(super) count_lbl: glib::WeakRef<gtk4::Label>,
    pub(super) expand_btn: glib::WeakRef<gtk4::Button>,
    pub(super) refresh_btn: glib::WeakRef<gtk4::Button>,
    pub(super) status_lbl: glib::WeakRef<gtk4::Label>,
}

impl WeakCardWidgets {
    pub(super) fn new(
        search: &gtk4::SearchEntry,
        list_box: &gtk4::Box,
        count_lbl: &gtk4::Label,
        expand_btn: &gtk4::Button,
        refresh_btn: &gtk4::Button,
        status_lbl: &gtk4::Label,
    ) -> Self {
        Self {
            search: search.downgrade(),
            list_box: list_box.downgrade(),
            count_lbl: count_lbl.downgrade(),
            expand_btn: expand_btn.downgrade(),
            refresh_btn: refresh_btn.downgrade(),
            status_lbl: status_lbl.downgrade(),
        }
    }
}

/// Idempotently take and destroy a `glib::SourceId` attached to `ctx`.
/// Drops the `RefMut` borrow before destroying the source so re-entrant callbacks never panic or
/// double-remove, and silently ignores already-destroyed IDs instead of panicking in `id.remove()`.
pub(super) fn clear_source_id_in(slot: &RefCell<Option<glib::SourceId>>, ctx: &glib::MainContext) {
    let pending = slot.try_borrow_mut().ok().and_then(|mut g| g.take());
    if let Some(id) = pending
        && let Some(src) = ctx.find_source_by_id(&id)
    {
        src.destroy();
    }
}

/// Idempotently take and destroy a `glib::SourceId` attached to `glib::MainContext::default()`.
pub(super) fn clear_source_id(slot: &RefCell<Option<glib::SourceId>>) {
    clear_source_id_in(slot, &glib::MainContext::default());
}

/// Invoke a weak callback slot safely by cloning the `Rc` and releasing the `RefCell` borrow
/// before execution, preventing re-entrant borrow panics.
pub(super) fn invoke_weak_slot(slot_weak: &ProcRefreshWeakSlot) -> bool {
    let Some(slot) = slot_weak.upgrade() else {
        return false;
    };
    let cb = slot.borrow().clone();
    if let Some(f) = cb {
        f();
        true
    } else {
        false
    }
}
