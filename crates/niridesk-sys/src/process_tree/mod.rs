//! Windows-style application process grouping, internal parent-child tree construction,
//! kernel PSS memory aggregation, subprocess role classification, and safe batch group
//! governance (`SIGTERM`/`SIGKILL`, `SIGSTOP`/`SIGCONT`, and CPU core affinity) for NiriDesk.
//!
//! - **What this module owns**: Thin re-export facade joining:
//!   1. `models_and_classify`: public models, cgroup v2 unit parser, subprocess role classifier,
//!      session-barrier/wrapper guards, and path-compressed `UnionFind`.
//!   2. `grouping`: 5-pass Union-Find grouper, group assembly, leader selection, cycle-safe DFS
//!      tree builder & sorting.
//!   3. `group_actions`: safe batch PID termination, suspend/resume, and CPU affinity helpers.
//! - **Does NOT own**: `/proc` polling (`system_ops`), GTK4 widgets (`niridesk-studio`), or
//!   single-PID `nice`/detail popovers (`process_ctrl.rs`).
//! - **Fault-isolation & safety boundaries**: Tree construction is cycle-safe against hostile or
//!   recycled `ppid` chains; batch ops enforce `pid > 1`, `pid != self`, and active-UID ownership.

mod group_actions;
mod grouping;
pub(crate) mod membership;
mod models_and_classify;
#[cfg(test)]
mod tests;

pub use group_actions::{
    GroupSelection, apply_cpu_affinity_to_group, set_group_affinity, signal_process_group,
    suspend_or_resume_process_group, terminate_user_process_group,
};
pub use grouping::build_process_groups;
pub use models_and_classify::{
    CgroupGroupUnit, GroupOpSummary, MAX_PROCESS_TREE_DEPTH, ProcessAppIdentity, ProcessGroup,
    ProcessGroupSort, ProcessTreeNode, SubprocessRole, classify_subprocess_role,
    extract_cgroup_grouping_unit,
};
