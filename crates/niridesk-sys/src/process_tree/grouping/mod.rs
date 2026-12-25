//! Deterministic 5-pass Union-Find process grouper facade for `niridesk_sys::process_tree`.
//!
//! - **What this module owns**: [`build_process_groups`] orchestration over:
//!   1. `passes`: 5-pass Union-Find clustering (cgroup unit, cross-scope root-PID bridge,
//!      compatible `ppid` bridge, desktop app identity unification, singleton `comm` fallback).
//!   2. `assemble`: hybrid PSS/RSS aggregation, GPU/ownership rollup, cgroup label selection,
//!      stable group identity keys, and representative leader scoring.
//!   3. `tree`: cycle-safe pre-order DFS subprocess tree construction and group/member sorting.
//! - **Does NOT own**: cgroup/role classification (`models_and_classify.rs`) or batch signal
//!   execution (`group_actions.rs`).
//! - **Safety boundaries**: Cycle-safe against hostile/recycled `ppid` loops; preserves all
//!   hybrid PSS/CPU invariants and never drops disconnected members.

mod assemble;
mod passes;
mod tree;

#[cfg(test)]
mod tests;

use std::collections::HashMap;

use crate::system_ops::ProcessEntry;

use super::models_and_classify::{
    CgroupGroupUnit, ProcessAppIdentity, ProcessGroup, ProcessGroupSort,
    extract_cgroup_grouping_unit,
};

/// Build Windows-style aggregated application process groups with cycle-safe internal subprocess
/// trees and true PSS memory totals.
///
/// `resolve_app` lets callers (such as `niridesk-studio`'s `DesktopAppIndex`) attach localized
/// `.desktop` names & icons to each process before grouping.
pub fn build_process_groups<F>(
    procs: &[ProcessEntry],
    sort: ProcessGroupSort,
    self_pid: i32,
    resolve_app: F,
) -> Vec<ProcessGroup>
where
    F: Fn(&ProcessEntry) -> Option<ProcessAppIdentity>,
{
    let n = procs.len();
    if n == 0 {
        return Vec::new();
    }

    let mut pid_to_idx: HashMap<i32, usize> = HashMap::with_capacity(n);
    let mut cgroups: Vec<Option<CgroupGroupUnit>> = Vec::with_capacity(n);
    let mut identities: Vec<Option<ProcessAppIdentity>> = Vec::with_capacity(n);

    for (i, p) in procs.iter().enumerate() {
        pid_to_idx.insert(p.pid, i);
        cgroups.push(extract_cgroup_grouping_unit(&p.cgroup_path));
        identities.push(resolve_app(p));
    }

    let mut uf = passes::run_union_find_passes(procs, &pid_to_idx, &cgroups, &identities);

    // Materialize final groups.
    let mut buckets: HashMap<usize, Vec<usize>> = HashMap::new();
    for i in 0..n {
        buckets.entry(uf.find(i)).or_default().push(i);
    }

    let mut groups: Vec<ProcessGroup> = Vec::with_capacity(buckets.len());
    for (_, member_indices) in buckets {
        groups.push(assemble::assemble_process_group(
            procs,
            &cgroups,
            &identities,
            &member_indices,
            sort,
            self_pid,
        ));
    }

    tree::sort_process_groups(&mut groups, sort);
    groups
}
