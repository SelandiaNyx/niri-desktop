//! Five-pass Union-Find clustering rules for `niridesk_sys::process_tree::grouping`.
//!
//! - **What this file owns**: [`run_union_find_passes`] and its 5 deterministic merge passes:
//!   1. Exact cgroup unit merge (`app-*.scope`, `run-p*.scope`, `*.service`, containers).
//!   2. Cross-scope root-PID bridge (Chromium/Electron helpers split across `app-*` and `run-p*`).
//!   3. Compatible `ppid` parent-child bridge guarded against session barriers and cross-UID jumps.
//!   4. Desktop app identity unification keeping distinct game scopes, services, and `waydroid.*`
//!      Android sub-app entries isolated.
//!   5. Singleton non-generic executable-name fallback for ungrouped multi-worker daemons.
//! - **Does NOT own**: group metrics/leader assembly (`assemble.rs`) or DFS tree layout (`tree.rs`).
//! - **Safety boundaries**: Never merges across UIDs, session barriers (`systemd`/`niri`), or
//!   distinct Steam game scopes.

use std::collections::HashMap;

use crate::system_ops::ProcessEntry;

use super::super::models_and_classify::{
    CgroupGroupUnit, ProcessAppIdentity, UnionFind, can_merge_by_comm_fallback,
    is_session_barrier_process,
};

/// Execute all 5 deterministic Union-Find merge passes over the process snapshot.
pub(super) fn run_union_find_passes(
    procs: &[ProcessEntry],
    pid_to_idx: &HashMap<i32, usize>,
    cgroups: &[Option<CgroupGroupUnit>],
    identities: &[Option<ProcessAppIdentity>],
) -> UnionFind {
    let mut uf = UnionFind::new(procs.len());

    merge_same_cgroup_unit(cgroups, &mut uf);
    merge_cross_scope_root_pid(procs, pid_to_idx, cgroups, &mut uf);
    merge_compatible_ppid(procs, pid_to_idx, cgroups, identities, &mut uf);
    merge_desktop_app_identity(procs, cgroups, identities, &mut uf);
    merge_singleton_comm_fallback(procs, cgroups, &mut uf);

    uf
}

/// Pass 1: Merge all processes belonging to the exact same dedicated cgroup unit
/// (`app-*.scope`, `run-p*.scope`, `*.service`, `/lxc.payload.waydroid`, etc.).
fn merge_same_cgroup_unit(cgroups: &[Option<CgroupGroupUnit>], uf: &mut UnionFind) {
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
}

/// Pass 2: Cross-scope root-PID bridge.
///
/// Handles Chromium/Electron apps where Niri/Chrome moves the main window process into
/// `app-<WM_CLASS>-<ROOT_PID>.scope` while child helpers remain in `run-p<ROOT_PID>-i*.scope`
/// (or `app-niri-sh-<ROOT_PID>.scope`), while keeping distinct Steam game scopes separate.
fn merge_cross_scope_root_pid(
    procs: &[ProcessEntry],
    pid_to_idx: &HashMap<i32, usize>,
    cgroups: &[Option<CgroupGroupUnit>],
    uf: &mut UnionFind,
) {
    let mut by_scope_root_pid: HashMap<(u32, i32), usize> = HashMap::new();
    for (i, cg) in cgroups.iter().enumerate() {
        if let Some(CgroupGroupUnit::AppScope {
            root_pid: Some(rpid),
            is_distinct_game_scope: false,
            ..
        }) = cg
        {
            let key = (procs[i].uid, *rpid);
            if let Some(&first) = by_scope_root_pid.get(&key) {
                uf.union(first, i);
            } else {
                by_scope_root_pid.insert(key, i);
            }
            if let Some(&root_idx) = pid_to_idx.get(rpid)
                && !is_session_barrier_process(&procs[root_idx])
                && procs[root_idx].uid == procs[i].uid
                && !matches!(
                    cgroups[root_idx],
                    Some(CgroupGroupUnit::AppScope {
                        is_distinct_game_scope: true,
                        ..
                    })
                )
            {
                uf.union(root_idx, i);
            }
        }
    }
}

/// Pass 3: Compatible `ppid` parent-child bridge for processes without a conflicting dedicated
/// cgroup unit (e.g. terminal-launched apps, non-systemd environments, or helpers spawned
/// outside a scope). Never merges across session roots (`systemd`/`niri`) or into a child that
/// explicitly owns a distinct dedicated scope/service/container (such as a Steam game).
fn merge_compatible_ppid(
    procs: &[ProcessEntry],
    pid_to_idx: &HashMap<i32, usize>,
    cgroups: &[Option<CgroupGroupUnit>],
    identities: &[Option<ProcessAppIdentity>],
    uf: &mut UnionFind,
) {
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
}

/// Pass 4: Desktop App Identity unification (merges multiple instances/scopes of the same
/// desktop app, e.g. two Chrome windows or Waydroid host session + `/lxc.payload.waydroid`,
/// while keeping distinct Steam games and systemd daemons isolated).
fn merge_desktop_app_identity(
    procs: &[ProcessEntry],
    cgroups: &[Option<CgroupGroupUnit>],
    identities: &[Option<ProcessAppIdentity>],
    uf: &mut UnionFind,
) {
    // Collect intermediate clusters so we can check whether a cluster is a distinct game scope
    // or a systemd service before unifying by `.desktop` app_key.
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

    let mut by_desktop_app: HashMap<(u32, String), usize> = HashMap::new();
    for (i, proc_entry) in procs.iter().enumerate() {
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
            let key = (proc_entry.uid, id.app_key.clone());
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
}

/// Pass 5: Fallback grouping for ungrouped identical multi-worker non-generic daemons
/// (same UID + same executable name, neither in a dedicated app/game scope nor matched to
/// different desktop apps).
fn merge_singleton_comm_fallback(
    procs: &[ProcessEntry],
    cgroups: &[Option<CgroupGroupUnit>],
    uf: &mut UnionFind,
) {
    let mut cluster_sizes: HashMap<usize, usize> = HashMap::new();
    for i in 0..procs.len() {
        *cluster_sizes.entry(uf.find(i)).or_insert(0) += 1;
    }
    let mut by_singleton_comm: HashMap<(u32, String), usize> = HashMap::new();
    for (i, proc_entry) in procs.iter().enumerate() {
        let r = uf.find(i);
        if cluster_sizes.get(&r).copied().unwrap_or(0) != 1 {
            continue;
        }
        if cgroups[i].is_some() || !can_merge_by_comm_fallback(proc_entry) {
            continue;
        }
        let key = (proc_entry.uid, proc_entry.name.trim().to_ascii_lowercase());
        if let Some(&first) = by_singleton_comm.get(&key) {
            uf.union(first, i);
        } else {
            by_singleton_comm.insert(key, i);
        }
    }
}
