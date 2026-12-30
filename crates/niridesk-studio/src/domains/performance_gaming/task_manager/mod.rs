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

mod card_shell;
mod arguments;
mod popover_actions;
mod popover_controls;
mod popover_inspect;
mod process_rows;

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
}

struct ProcessViewOptions<'a> {
    scope: ProcScopeFilter,
    sort: ProcSortMode,
    query: &'a str,
    show_all: bool,
}

const DEFAULT_PROCESS_DISPLAY_CAP: usize = 160;
pub(in crate::domains::performance_gaming) const DEFAULT_GROUP_DISPLAY_CAP: usize = 96;

pub use card_shell::build_task_manager_card;
pub(in crate::domains::performance_gaming) use card_shell::TaskSnapshot;
pub(in crate::domains::performance_gaming) use popover_inspect::build_process_affinity_presets;
pub(in crate::domains::performance_gaming) use process_rows::{
    build_process_row_widget, cmp_cpu_percent_desc,
};
