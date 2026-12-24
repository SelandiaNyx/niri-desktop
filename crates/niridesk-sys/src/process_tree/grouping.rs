//! Deterministic 5-pass Union-Find process grouper, leader selector, and cycle-safe internal
//! subprocess tree builder for `niridesk_sys::process_tree`.
//!
//! - **What this file owns**: [`build_process_groups`], group assembly, leader scoring,
//!   cycle-safe DFS tree construction, and group/member sorting.
//! - **Does NOT own**: cgroup/role classification (`models_and_classify.rs`) or batch signal
//!   execution (`group_actions.rs`).
//! - **Safety boundaries**: Cycle-safe against malicious/recycled `ppid` loops; never drops
//!   disconnected members.

use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};

use crate::system_ops::ProcessEntry;

use super::models_and_classify::{
    CgroupGroupUnit, MAX_PROCESS_TREE_DEPTH, ProcessAppIdentity, ProcessGroup, ProcessGroupSort,
    ProcessTreeNode, UnionFind, can_merge_by_comm_fallback, classify_subprocess_role,
    extract_cgroup_grouping_unit, is_session_barrier_process, is_wrapper_or_generic_comm,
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

    let mut uf = UnionFind::new(n);

    // Pass 1: Merge all processes belonging to the exact same dedicated cgroup unit
    // (`app-*.scope`, `run-p*.scope`, `*.service`, `/lxc.payload.waydroid`, etc.).
    let mut by_cgroup: HashMap<CgroupGroupUnit, usize> = HashMap::new();
    for (i, cg) in cgroups.iter().enumerate() {
        if let Some(unit) = cg {
            if let Some(&first) = by_cgroup.get(unit) {
                uf.union(first, i);
            } else {
                by_cgroup.insert(unit.clone(), i);
            }
        }
    }

    // Pass 2: Cross-scope root-PID bridge!
    // Handles Chromium/Electron apps where Niri/Chrome moves the main window process into
    // `app-<WM_CLASS>-<ROOT_PID>.scope` while child helpers remain in `run-p<ROOT_PID>-i*.scope`
    // (or `app-niri-sh-<ROOT_PID>.scope`), while keeping distinct Steam game scopes separate.
    let mut by_scope_root_pid: HashMap<i32, usize> = HashMap::new();
    for (i, cg) in cgroups.iter().enumerate() {
        if let Some(CgroupGroupUnit::AppScope {
            root_pid: Some(rpid),
            ..
        }) = cg
        {
            if let Some(&first) = by_scope_root_pid.get(rpid) {
                uf.union(first, i);
            } else {
                by_scope_root_pid.insert(*rpid, i);
            }
            if let Some(&root_idx) = pid_to_idx.get(rpid)
                && !is_session_barrier_process(&procs[root_idx])
                && procs[root_idx].uid == procs[i].uid
            {
                uf.union(root_idx, i);
            }
        }
    }

    // Pass 3: Compatible PPid parent-child bridge for processes without a conflicting dedicated
    // cgroup unit (e.g. terminal-launched apps, non-systemd environments, or helpers spawned
    // outside a scope). Never merges across session roots (`systemd`/`niri`) or into a child that
    // explicitly owns a distinct dedicated scope/service/container (such as a Steam game).
    for (i, p) in procs.iter().enumerate() {
        let Some(&parent_idx) = pid_to_idx.get(&p.ppid) else {
            continue;
        };
        if parent_idx == i {
            continue;
        }
        let parent = &procs[parent_idx];
        if parent.uid != p.uid || is_session_barrier_process(parent) {
            continue;
        }
        let compatible = match (&cgroups[i], &cgroups[parent_idx]) {
            (None, _) => true,
            (Some(a), Some(b)) if a == b => true,
            // Allow child in `run-p*` or `app-niri-*` to bridge to parent if they share a desktop app
            (
                Some(CgroupGroupUnit::AppScope {
                    is_distinct_game_scope: false,
                    ..
                }),
                Some(CgroupGroupUnit::AppScope {
                    is_distinct_game_scope: false,
                    ..
                }),
            ) => match (&identities[i], &identities[parent_idx]) {
                (Some(ai), Some(ap)) => {
                    ai.is_desktop_app && ap.is_desktop_app && ai.app_key == ap.app_key
                }
                _ => false,
            },
            _ => false,
        };
        if compatible {
            uf.union(parent_idx, i);
        }
    }

    // Collect intermediate clusters so Pass 4 can check whether a cluster is a distinct game scope
    // or a multi-app container before unifying by `.desktop` app_key.
    let mut cluster_has_distinct_game: HashMap<usize, bool> = HashMap::new();
    let mut cluster_is_service: HashMap<usize, bool> = HashMap::new();
    for (i, cg) in cgroups.iter().enumerate() {
        let r = uf.find(i);
        match cg {
            Some(CgroupGroupUnit::AppScope {
                is_distinct_game_scope: true,
                ..
            }) => {
                cluster_has_distinct_game.insert(r, true);
            }
            Some(CgroupGroupUnit::Service { .. }) => {
                cluster_is_service.insert(r, true);
            }
            _ => {}
        }
    }

    // Pass 4: Desktop App Identity unification (merges multiple instances/scopes of the same
    // desktop app, e.g. two Chrome windows or Waydroid host session + `/lxc.payload.waydroid`,
    // while keeping distinct Steam games and systemd daemons isolated).
    let mut by_desktop_app: HashMap<(u32, String), usize> = HashMap::new();
    for i in 0..n {
        let r = uf.find(i);
        if *cluster_has_distinct_game.get(&r).unwrap_or(&false)
            || *cluster_is_service.get(&r).unwrap_or(&false)
        {
            continue;
        }
        // Only unify by desktop app_key when the process itself carries a real `.desktop` match.
        // Skip Android sub-app entries (`waydroid.*`) so they stay inside their Waydroid container
        // rather than pulling unrelated host processes.
        if let Some(ref id) = identities[i]
            && id.is_desktop_app
            && !id.app_key.is_empty()
            && !id.app_key.starts_with("waydroid.")
        {
            let key = (procs[i].uid, id.app_key.clone());
            if let Some(&first) = by_desktop_app.get(&key) {
                let r_first = uf.find(first);
                if !*cluster_has_distinct_game.get(&r_first).unwrap_or(&false)
                    && !*cluster_is_service.get(&r_first).unwrap_or(&false)
                {
                    uf.union(first, i);
                }
            } else {
                by_desktop_app.insert(key, i);
            }
        }
    }

    // Pass 5: Fallback grouping for ungrouped identical multi-worker non-generic daemons
    // (same UID + same executable name, neither in a dedicated app/game scope nor matched to
    // different desktop apps).
    let mut cluster_sizes: HashMap<usize, usize> = HashMap::new();
    for i in 0..n {
        *cluster_sizes.entry(uf.find(i)).or_insert(0) += 1;
    }
    let mut by_singleton_comm: HashMap<(u32, String), usize> = HashMap::new();
    for i in 0..n {
        let r = uf.find(i);
        if cluster_sizes.get(&r).copied().unwrap_or(0) != 1 {
            continue;
        }
        if cgroups[i].is_some() || !can_merge_by_comm_fallback(&procs[i]) {
            continue;
        }
        let key = (procs[i].uid, procs[i].name.trim().to_ascii_lowercase());
        if let Some(&first) = by_singleton_comm.get(&key) {
            uf.union(first, i);
        } else {
            by_singleton_comm.insert(key, i);
        }
    }

    // Materialize final groups.
    let mut buckets: HashMap<usize, Vec<usize>> = HashMap::new();
    for i in 0..n {
        buckets.entry(uf.find(i)).or_default().push(i);
    }

    let mut groups: Vec<ProcessGroup> = Vec::with_capacity(buckets.len());
    for (_, member_indices) in buckets {
        groups.push(assemble_process_group(
            procs,
            &cgroups,
            &identities,
            &member_indices,
            sort,
            self_pid,
        ));
    }

    sort_process_groups(&mut groups, sort);
    groups
}

fn assemble_process_group(
    procs: &[ProcessEntry],
    cgroups: &[Option<CgroupGroupUnit>],
    identities: &[Option<ProcessAppIdentity>],
    member_indices: &[usize],
    sort: ProcessGroupSort,
    self_pid: i32,
) -> ProcessGroup {
    let mut total_cpu_percent: f32 = 0.0;
    let mut total_mem_kib: u64 = 0;
    let mut total_rss_kib: u64 = 0;
    let mut uses_pss = false;
    let mut saw_rss_only_nonzero = false;
    let mut uses_drm_gpu = false;
    let mut owned_by_current_user = true;
    let mut controllable_pids: Vec<i32> = Vec::new();
    let mut cgroup_label: Option<String> = None;
    let mut is_waydroid_container = false;

    for &idx in member_indices {
        let p = &procs[idx];
        total_cpu_percent += p.cpu_percent;
        let eff = p.effective_mem_kib();
        total_mem_kib = total_mem_kib.saturating_add(eff);
        total_rss_kib = total_rss_kib.saturating_add(p.rss_kib);
        if p.pss_kib.is_some() && eff > 0 {
            uses_pss = true;
        } else if p.rss_kib > 0 {
            saw_rss_only_nonzero = true;
        }
        if p.uses_drm_gpu {
            uses_drm_gpu = true;
        }
        if !p.owned_by_current_user {
            owned_by_current_user = false;
        }
        if p.owned_by_current_user && p.pid > 1 && p.pid != self_pid {
            controllable_pids.push(p.pid);
        }
        if let Some(ref cg) = cgroups[idx] {
            match cg {
                CgroupGroupUnit::Container { container_key } => {
                    if container_key == "lxc:waydroid" {
                        is_waydroid_container = true;
                    }
                    if cgroup_label.is_none() {
                        cgroup_label = Some(container_key.clone());
                    }
                }
                CgroupGroupUnit::AppScope { unit, .. } => {
                    // Prefer descriptive `app-*.scope` label over opaque `run-p*.scope`.
                    let replace = match cgroup_label.as_deref() {
                        None => true,
                        Some(cur) => cur.starts_with("run-p") && unit.starts_with("app-"),
                    };
                    if replace {
                        cgroup_label = Some(unit.clone());
                    }
                }
                CgroupGroupUnit::Service { unit } => {
                    if cgroup_label.is_none() {
                        cgroup_label = Some(unit.clone());
                    }
                }
            }
        }
    }
    controllable_pids.sort_unstable();

    // Pick group leader (best representative for display name, icon, and stable group key).
    let leader_idx = choose_group_leader(procs, identities, member_indices, is_waydroid_container);
    let leader = &procs[leader_idx];

    let (display_name, icon, stable_identity) = if is_waydroid_container {
        // Prefer the Waydroid desktop entry if any member resolved to it, otherwise "Waydroid".
        let waydroid_id = member_indices.iter().find_map(|&idx| {
            identities[idx]
                .as_ref()
                .filter(|id| id.is_desktop_app && id.app_key == "waydroid")
        });
        if let Some(id) = waydroid_id {
            (
                id.display_name.clone(),
                id.icon.clone().or_else(|| Some("waydroid".to_string())),
                "container:waydroid".to_string(),
            )
        } else {
            (
                "Waydroid".to_string(),
                Some("waydroid".to_string()),
                "container:waydroid".to_string(),
            )
        }
    } else if let Some(ref id) = identities[leader_idx] {
        let key = if id.is_desktop_app && !id.app_key.is_empty() {
            if let Some(ref cg_lbl) = cgroup_label
                && (cg_lbl.to_ascii_lowercase().starts_with("app-steam-app")
                    || cg_lbl.to_ascii_lowercase().contains("paradox\\x2dlauncher"))
            {
                format!("scope:{cg_lbl}")
            } else {
                format!("app:{}:{}", leader.uid, id.app_key)
            }
        } else if let Some(ref cg_lbl) = cgroup_label {
            format!("cg:{cg_lbl}")
        } else {
            format!("comm:{}:{}", leader.uid, leader.name.to_ascii_lowercase())
        };
        (id.display_name.clone(), id.icon.clone(), key)
    } else {
        let fallback_icon = member_indices
            .iter()
            .find_map(|&idx| identities[idx].as_ref().and_then(|id| id.icon.clone()));
        let key = if let Some(ref cg_lbl) = cgroup_label {
            format!("cg:{cg_lbl}")
        } else if member_indices.len() == 1 {
            format!("pid:{}", leader.pid)
        } else {
            format!("comm:{}:{}", leader.uid, leader.name.to_ascii_lowercase())
        };
        (leader.name.clone(), fallback_icon, key)
    };

    let members = build_internal_tree(procs, identities, member_indices, sort);

    ProcessGroup {
        key: stable_identity,
        display_name,
        icon,
        leader_pid: leader.pid,
        cgroup_label,
        total_cpu_percent,
        total_mem_kib,
        total_rss_kib,
        uses_pss,
        all_pss_exact: uses_pss && !saw_rss_only_nonzero,
        uses_drm_gpu,
        owned_by_current_user,
        controllable_pids,
        members,
    }
}

/// Choose the most representative member index in a group to provide the group headline & icon.
fn choose_group_leader(
    procs: &[ProcessEntry],
    identities: &[Option<ProcessAppIdentity>],
    member_indices: &[usize],
    is_waydroid_container: bool,
) -> usize {
    let member_pids: HashSet<i32> = member_indices.iter().map(|&i| procs[i].pid).collect();
    let mut best_idx = member_indices[0];
    let mut best_score: (u8, u8, u8, u64, i32) = (0, 0, 0, 0, i32::MIN);

    for &idx in member_indices {
        let p = &procs[idx];
        let id = identities[idx].as_ref();
        let desktop_tier: u8 = match id {
            Some(i) if i.is_desktop_app => {
                if is_waydroid_container && i.app_key == "waydroid" {
                    3
                } else if is_waydroid_container && i.app_key.starts_with("waydroid.") {
                    1
                } else {
                    2
                }
            }
            _ => 0,
        };
        let non_wrapper: u8 = u8::from(!is_wrapper_or_generic_comm(&p.name));
        // Prefer top-level group roots (whose parent is outside the group) over deep helpers.
        let is_root: u8 = u8::from(!member_pids.contains(&p.ppid));
        let mem = p.effective_mem_kib();
        let score = (desktop_tier, non_wrapper, is_root, mem, -p.pid);
        if score > best_score {
            best_score = score;
            best_idx = idx;
        }
    }
    best_idx
}

/// Build a cycle-safe pre-order indented subprocess tree from `PPid -> Pid` within a single group.
fn build_internal_tree(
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

fn sort_process_groups(groups: &mut [ProcessGroup], sort: ProcessGroupSort) {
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
