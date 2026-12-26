//! Cycle-safe internal subprocess tree builder and deterministic sorting for
//! `niridesk_sys::process_tree::grouping`.
//!
//! - **What this file owns**: [`build_internal_tree`], `sort_member_indices`, and
//!   [`sort_process_groups`].
//! - **Does NOT own**: Union-Find clustering (`passes.rs`) or group metrics assembly
//!   (`assemble.rs`).
//! - **Safety boundaries**: Guards DFS with a `visited` set, clamps depth to
//!   [`MAX_PROCESS_TREE_DEPTH`], breaks pure cycles by selecting a deterministic root, and drains
//!   disconnected cycle orphans so zero members are ever lost.

use std::collections::{HashMap, HashSet};

use crate::system_ops::ProcessEntry;

use super::super::models_and_classify::{
    MAX_PROCESS_TREE_DEPTH, ProcessAppIdentity, ProcessGroup, ProcessGroupSort, ProcessTreeNode,
    classify_subprocess_role,
};
use super::assemble::sanitize_cpu_percent;

/// Build a cycle-safe pre-order indented subprocess tree from `PPid -> Pid` within a single group.
pub(super) fn build_internal_tree(
    procs: &[ProcessEntry],
    identities: &[Option<ProcessAppIdentity>],
    member_indices: &[usize],
    sort: ProcessGroupSort,
) -> Vec<ProcessTreeNode> {
    let mut pid_to_idx: HashMap<i32, usize> = HashMap::with_capacity(member_indices.len());
    for &idx in member_indices {
        pid_to_idx.insert(procs[idx].pid, idx);
    }

    let mut children: HashMap<usize, Vec<usize>> = HashMap::new();
    let mut roots: Vec<usize> = Vec::new();
    for &idx in member_indices {
        let ppid = procs[idx].ppid;
        if let Some(&p_idx) = pid_to_idx.get(&ppid)
            && p_idx != idx
        {
            children.entry(p_idx).or_default().push(idx);
        } else {
            roots.push(idx);
        }
    }

    // Guard against cyclic PPid graphs where no node had an external parent.
    if roots.is_empty() && !member_indices.is_empty() {
        let mut fallback = member_indices.to_vec();
        sort_member_indices(&mut fallback, procs, identities, sort);
        roots.push(fallback[0]);
    } else {
        sort_member_indices(&mut roots, procs, identities, sort);
    }

    for list in children.values_mut() {
        sort_member_indices(list, procs, identities, sort);
    }

    fn visit_from_roots(
        initial_roots: Vec<usize>,
        procs: &[ProcessEntry],
        identities: &[Option<ProcessAppIdentity>],
        children: &HashMap<usize, Vec<usize>>,
        visited: &mut HashSet<usize>,
        out: &mut Vec<ProcessTreeNode>,
    ) {
        let mut stack: Vec<(usize, u8, bool)> = Vec::new();
        let root_last = initial_roots.len().saturating_sub(1);
        for (pos, r) in initial_roots.into_iter().enumerate().rev() {
            stack.push((r, 0, pos == root_last));
        }
        while let Some((idx, depth, is_last)) = stack.pop() {
            if !visited.insert(idx) {
                continue;
            }
            let proc = procs[idx].clone();
            let role = classify_subprocess_role(&proc);
            out.push(ProcessTreeNode {
                process: proc,
                depth: depth.min(MAX_PROCESS_TREE_DEPTH),
                is_last_sibling: is_last,
                app_identity: identities[idx].clone(),
                role,
            });
            if let Some(kids) = children.get(&idx) {
                let unvisited_kids: Vec<usize> = kids
                    .iter()
                    .copied()
                    .filter(|k| !visited.contains(k))
                    .collect();
                let kid_last = unvisited_kids.len().saturating_sub(1);
                for (pos, kid) in unvisited_kids.into_iter().enumerate().rev() {
                    stack.push((kid, depth.saturating_add(1), pos == kid_last));
                }
            }
        }
    }

    let mut visited: HashSet<usize> = HashSet::with_capacity(member_indices.len());
    let mut out: Vec<ProcessTreeNode> = Vec::with_capacity(member_indices.len());
    visit_from_roots(roots, procs, identities, &children, &mut visited, &mut out);

    // Drain any disconnected cycle members so zero processes are ever lost.
    if visited.len() < member_indices.len() {
        let mut orphans: Vec<usize> = member_indices
            .iter()
            .copied()
            .filter(|idx| !visited.contains(idx))
            .collect();
        sort_member_indices(&mut orphans, procs, identities, sort);
        visit_from_roots(orphans, procs, identities, &children, &mut visited, &mut out);
    }

    out
}

fn sort_member_indices(
    indices: &mut [usize],
    procs: &[ProcessEntry],
    identities: &[Option<ProcessAppIdentity>],
    sort: ProcessGroupSort,
) {
    indices.sort_unstable_by(|&a, &b| {
        let pa = &procs[a];
        let pb = &procs[b];
        match sort {
            ProcessGroupSort::Cpu => sanitize_cpu_percent(pb.cpu_percent)
                .total_cmp(&sanitize_cpu_percent(pa.cpu_percent))
                .then_with(|| pb.effective_mem_kib().cmp(&pa.effective_mem_kib()))
                .then_with(|| pa.pid.cmp(&pb.pid)),
            ProcessGroupSort::Memory => pb
                .effective_mem_kib()
                .cmp(&pa.effective_mem_kib())
                .then_with(|| {
                    sanitize_cpu_percent(pb.cpu_percent)
                        .total_cmp(&sanitize_cpu_percent(pa.cpu_percent))
                })
                .then_with(|| pa.pid.cmp(&pb.pid)),
            ProcessGroupSort::Name => {
                let na = identities[a]
                    .as_ref()
                    .map(|i| i.display_name.as_str())
                    .unwrap_or(&pa.name)
                    .to_ascii_lowercase();
                let nb = identities[b]
                    .as_ref()
                    .map(|i| i.display_name.as_str())
                    .unwrap_or(&pb.name)
                    .to_ascii_lowercase();
                na.cmp(&nb).then_with(|| pa.pid.cmp(&pb.pid))
            }
        }
    });
}

/// Sort materialized process groups by the requested column with deterministic tie-breakers.
pub(super) fn sort_process_groups(groups: &mut [ProcessGroup], sort: ProcessGroupSort) {
    groups.sort_unstable_by(|a, b| match sort {
        ProcessGroupSort::Cpu => sanitize_cpu_percent(b.total_cpu_percent)
            .total_cmp(&sanitize_cpu_percent(a.total_cpu_percent))
            .then_with(|| b.total_mem_kib.cmp(&a.total_mem_kib))
            .then_with(|| a.leader_pid.cmp(&b.leader_pid)),
        ProcessGroupSort::Memory => b
            .total_mem_kib
            .cmp(&a.total_mem_kib)
            .then_with(|| {
                sanitize_cpu_percent(b.total_cpu_percent)
                    .total_cmp(&sanitize_cpu_percent(a.total_cpu_percent))
            })
            .then_with(|| a.leader_pid.cmp(&b.leader_pid)),
        ProcessGroupSort::Name => a
            .display_name
            .to_ascii_lowercase()
            .cmp(&b.display_name.to_ascii_lowercase())
            .then_with(|| a.leader_pid.cmp(&b.leader_pid)),
    });
}
