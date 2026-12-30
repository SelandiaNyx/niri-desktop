//! Per-process detail, Disk I/O, FD breakdown, and TCP/UDP socket inspector for the
//! Task Manager manage popover.
//!
//! - **Owns**: `PopoverInspectWidgets`, `AffinityPresetButtons`, and re-exports for pure
//!   formatters (`formatters`), async `/proc/<pid>` detail loading (`loader`), and I/O / FD /
//!   socket widget population (`resources_ui`).
//! - **Does NOT own**: Popover layout construction (`popover_controls`), mutating signal /
//!   priority / affinity actions (`popover_actions`), or row rendering (`process_rows`).
//! - **Safety**: Read-only inspection only; degrades cleanly on `PermissionDenied` / `NotFound`
//!   and guards async completion callbacks with `root.downgrade()`.

use std::cell::RefCell;
use std::rc::Rc;

use niridesk_ipc::UiLocale;

use crate::domains::DomainCoordinator;
use crate::runtime::StudioRuntime;

mod formatters;
mod loader;
mod resources_ui;

#[cfg(test)]
mod tests;

pub(super) type AffinityPresetButtons = Rc<RefCell<Vec<(String, Vec<u32>, gtk4::Button)>>>;

pub(super) struct PopoverInspectWidgets<'a> {
    pub(super) rt: &'a StudioRuntime,
    pub(super) coord: &'a DomainCoordinator,
    pub(super) root: &'a gtk4::Box,
    pub(super) detail_badge: &'a gtk4::Label,
    pub(super) sub_lbl: &'a gtk4::Label,
    pub(super) pid_val: &'a gtk4::Label,
    pub(super) ppid_val: &'a gtk4::Label,
    pub(super) threads_val: &'a gtk4::Label,
    pub(super) nice_val: &'a gtk4::Label,
    pub(super) state_val: &'a gtk4::Label,
    pub(super) rss_val: &'a gtk4::Label,
    pub(super) cpus_val: &'a gtk4::Label,
    pub(super) cgroup_val: &'a gtk4::Label,
    pub(super) io_fd_badge: &'a gtk4::Label,
    pub(super) disk_io_val: &'a gtk4::Label,
    pub(super) char_io_val: &'a gtk4::Label,
    pub(super) fd_flow: &'a gtk4::FlowBox,
    pub(super) dev_paths_lbl: &'a gtk4::Label,
    pub(super) io_fd_note_lbl: &'a gtk4::Label,
    pub(super) sock_badge: &'a gtk4::Label,
    pub(super) sock_list_box: &'a gtk4::Box,
    pub(super) prio_btns: &'a Rc<RefCell<Vec<(i32, gtk4::Button)>>>,
    pub(super) aff_btns: &'a AffinityPresetButtons,
    pub(super) pause_btn: &'a gtk4::Button,
    pub(super) resume_btn: &'a gtk4::Button,
    pub(super) target_pid: i32,
    pub(super) observation: Option<niridesk_sys::process_ctrl::ProcessObservation>,
    pub(super) loc: UiLocale,
}

pub(in crate::domains::performance_gaming) use formatters::build_process_affinity_presets;
pub(super) use formatters::{
    format_nice_value,
    make_detail_kv_labels, process_priority_presets,
};
pub(super) use loader::build_reload_detail_fn;
#[cfg(test)]
pub(super) use formatters::{format_fd_breakdown_pills, format_socket_state_badge};
