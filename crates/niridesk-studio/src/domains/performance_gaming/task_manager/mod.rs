//! Domain 6 Submodule — Live Process & DRM GPU Task Manager (`"perf-processes"`).
//!
//! Coordinates `card_shell`, `process_rows`, `popover_inspect`, `popover_controls`,
//! and `popover_actions`. Zero termination of PID 1, root-owned, or self PID.

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

use niridesk_ipc::UiLocale;
use niridesk_sys::CpuTopologyInfo;

use crate::domains::DomainCoordinator;
use crate::runtime::StudioRuntime;

pub(super) mod action;
mod arguments;
mod card_shell;
pub(super) mod menu;
pub(super) mod paging;
mod popover_actions;
mod popover_controls;
mod popover_inspect;
mod process_rows;
mod requests;

#[cfg(test)]
mod tests;

pub(super) type ProcRefreshSlot = Rc<RefCell<Option<Rc<dyn Fn()>>>>;
pub(in crate::domains::performance_gaming) type ProcRefreshWeakSlot =
    Weak<RefCell<Option<Rc<dyn Fn()>>>>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::domains::performance_gaming) enum ProcSortMode {
    Cpu,
    Ram,
    Name,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::domains::performance_gaming) enum ProcScopeFilter {
    User,
    All,
    GpuOnly,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ProcViewMode {
    GroupedTree,
    FlatList,
}

pub(super) type Observations = std::sync::Arc<
    std::collections::HashMap<i32, niridesk_sys::process_ctrl::ProcessObservation>,
>;

pub(in crate::domains::performance_gaming) struct ProcessRowContext<'a> {
    pub rt: &'a StudioRuntime,
    pub status_lbl: &'a gtk4::Label,
    pub coord: &'a DomainCoordinator,
    pub cpu_topo: &'a Rc<CpuTopologyInfo>,
    pub refresh_slot: &'a ProcRefreshWeakSlot,
    pub render_slot: &'a ProcRefreshWeakSlot,
    pub active_popovers: &'a Rc<Cell<u32>>,
    pub pending_render: &'a Rc<Cell<bool>>,
    pub locale: UiLocale,
    pub self_pid: i32,
    pub observations: &'a Observations,
}

pub(super) struct ProcessViewOptions<'a> {
    pub(super) scope: ProcScopeFilter,
    pub(super) sort: ProcSortMode,
    pub(super) query: &'a str,
    pub(super) pages: &'a Rc<paging::ProcessPages>,
}

pub(in crate::domains::performance_gaming) use card_shell::TaskSnapshot;
pub use card_shell::build_task_manager_card;
pub(in crate::domains::performance_gaming) use popover_inspect::build_process_affinity_presets;
pub(in crate::domains::performance_gaming) use process_rows::{
    build_process_row_widget, cmp_cpu_percent_desc,
};
