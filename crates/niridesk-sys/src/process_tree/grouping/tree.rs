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

use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};

use crate::system_ops::ProcessEntry;

use super::super::models_and_classify::{
    MAX_PROCESS_TREE_DEPTH, ProcessAppIdentity, ProcessGroup, ProcessGroupSort, ProcessTreeNode,
    classify_subprocess_role,
};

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

    struct TreeDfsCtx<'a> {
        procs: &'a [ProcessEntry],
        identities: &'a [Option<ProcessAppIdentity>],
        children: &'a HashMap<usize, Vec<usize>>,
        visited: HashSet<usize>,
        out: Vec<ProcessTreeNode>,
    }

    fn dfs(idx: usize, depth: u8, is_last: bool, ctx: &mut TreeDfsCtx<'_>) {
        if !ctx.visited.insert(idx) {
            return;
        }
        let proc = ctx.procs[idx].clone();
        let role = classify_subprocess_role(&proc);
        ctx.out.push(ProcessTreeNode {
            process: proc,
            depth: depth.min(MAX_PROCESS_TREE_DEPTH),
            is_last_sibling: is_last,
            app_identity: ctx.identities[idx].clone(),
            role,
        });
        if let Some(kids) = ctx.children.get(&idx) {
            let unvisited_kids: Vec<usize> = kids
                .iter()
                .copied()
                .filter(|k| !ctx.visited.contains(k))
                .collect();
            let last_pos = unvisited_kids.len().saturating_sub(1);
            for (pos, kid) in unvisited_kids.into_iter().enumerate() {
                dfs(kid, depth.saturating_add(1), pos == last_pos, ctx);
            }
        }
    }

    let mut ctx = TreeDfsCtx {
        procs,
        identities,
        children: &children,
        visited: HashSet::with_capacity(member_indices.len()),
        out: Vec::with_capacity(member_indices.len()),
    };

    let root_last = roots.len().saturating_sub(1);
    for (pos, r) in roots.into_iter().enumerate() {
        dfs(r, 0, pos == root_last, &mut ctx);
    }

    // Drain any disconnected cycle members so zero processes are ever lost.
    if ctx.visited.len() < member_indices.len() {
        let mut orphans: Vec<usize> = member_indices
            .iter()
            .copied()
            .filter(|idx| !ctx.visited.contains(idx))
            .collect();
        sort_member_indices(&mut orphans, procs, identities, sort);
        let orphan_last = orphans.len().saturating_sub(1);
        for (pos, idx) in orphans.into_iter().enumerate() {
            dfs(idx, 0, pos == orphan_last, &mut ctx);
        }
    }

    ctx.out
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
            ProcessGroupSort::Cpu => pb
                .cpu_percent
                .partial_cmp(&pa.cpu_percent)
                .unwrap_or(Ordering::Equal)
                .then_with(|| pb.effective_mem_kib().cmp(&pa.effective_mem_kib()))
                .then_with(|| pa.pid.cmp(&pb.pid)),
            ProcessGroupSort::Memory => pb
                .effective_mem_kib()
                .cmp(&pa.effective_mem_kib())
                .then_with(|| {
                    pb.cpu_percent
                        .partial_cmp(&pa.cpu_percent)
                        .unwrap_or(Ordering::Equal)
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
        ProcessGroupSort::Cpu => b
            .total_cpu_percent
            .partial_cmp(&a.total_cpu_percent)
            .unwrap_or(Ordering::Equal)
            .then_with(|| b.total_mem_kib.cmp(&a.total_mem_kib))
            .then_with(|| a.leader_pid.cmp(&b.leader_pid)),
        ProcessGroupSort::Memory => b
            .total_mem_kib
            .cmp(&a.total_mem_kib)
            .then_with(|| {
                b.total_cpu_percent
                    .partial_cmp(&a.total_cpu_percent)
                    .unwrap_or(Ordering::Equal)
            })
            .then_with(|| a.leader_pid.cmp(&b.leader_pid)),
        ProcessGroupSort::Name => a
            .display_name
            .to_ascii_lowercase()
            .cmp(&b.display_name.to_ascii_lowercase())
            .then_with(|| a.leader_pid.cmp(&b.leader_pid)),
    });
}
