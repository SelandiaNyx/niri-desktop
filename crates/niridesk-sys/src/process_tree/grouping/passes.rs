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
//!
//! Exact cgroups can contain multiple UIDs. Display all of those members
//! together. No display key authorizes a batch change (see group_actions).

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

    merge_same_cgroup_unit(procs, cgroups, &mut uf);
    merge_cross_scope_root_pid(procs, pid_to_idx, cgroups, &mut uf);
    merge_compatible_ppid(procs, pid_to_idx, &mut uf);
    merge_desktop_app_identity(procs, cgroups, identities, &mut uf);
    merge_singleton_comm_fallback(procs, cgroups, &mut uf);

    uf
}

/// Pass 1. Service, container and scope names are local to a given
/// manager. The same last component is common in different user sessions.
fn merge_same_cgroup_unit(
    procs: &[ProcessEntry],
    cgroups: &[Option<CgroupGroupUnit>],
    uf: &mut UnionFind,
) {
    let mut by_path = HashMap::new();
    for (i, p) in procs.iter().enumerate() {
        if cgroups[i].is_some() {
            let first = *by_path.entry(p.cgroup_path.as_str()).or_insert(i);
            uf.union(first, i);
        }
    }
}

fn scope_parent(path: &str) -> Option<&str> {
    path.rsplit_once('/').map(|(parent, _)| parent)
}

/// Pass 2. Chromium/Electron helpers can split between run-p* and app-*
/// scopes. Require the actual root in the same snapshot and the same
/// immediate parent directory. A PID embedded in text can outlive its
/// process and must never pull an unrelated service into the group.
fn merge_cross_scope_root_pid(
    procs: &[ProcessEntry],
    pid_to_idx: &HashMap<i32, usize>,
    cgroups: &[Option<CgroupGroupUnit>],
    uf: &mut UnionFind,
) {
    let root_of = |i: usize| match cgroups[i].as_ref()? {
        CgroupGroupUnit::AppScope {
            root_pid: Some(pid),
            is_distinct_game_scope: false,
            ..
        } => Some(*pid),
        _ => None,
    };
    for (i, current) in procs.iter().enumerate() {
        let Some(pid) = root_of(i) else {
            continue;
        };
        let Some(&root) = pid_to_idx.get(&pid) else {
            continue;
        };
        let leader = &procs[root];
        if root != i
            && leader.uid == current.uid
            && !is_session_barrier_process(leader)
            && root_of(root) == Some(pid)
            && scope_parent(&leader.cgroup_path) == scope_parent(&current.cgroup_path)
        {
            uf.union(root, i);
        }
    }
}

/// Pass 3. Preserve terminal-launched trees within a session. A descendant
/// that moved into a different service or container is a separate instance.
/// Missing metadata can never bridge a known unit to an unknown one.
fn merge_compatible_ppid(
    procs: &[ProcessEntry],
    pid_to_idx: &HashMap<i32, usize>,
    uf: &mut UnionFind,
) {
    for (i, p) in procs.iter().enumerate() {
        let Some(&parent_idx) = pid_to_idx.get(&p.ppid) else {
            continue;
        };
        let parent = &procs[parent_idx];
        if parent_idx != i
            && parent.uid == p.uid
            && parent.cgroup_path == p.cgroup_path
            && !is_session_barrier_process(parent)
        {
            uf.union(parent_idx, i);
        }
    }
}

#[derive(PartialEq, Eq, Hash)]
enum Origin<'a> {
    ScopeParent(&'a str),
    Path(&'a str),
    Waydroid,
}

fn app_origin<'a>(
    p: &'a ProcessEntry,
    group: Option<&CgroupGroupUnit>,
    app_key: &str,
) -> Option<Origin<'a>> {
    match group {
        // Keep the existing host + genuine Android guest presentation.
        // The parser checks the LXC root, and the host must be an actual
        // per-user application scope. This special case grants no rights.
        Some(CgroupGroupUnit::Container { container_key })
            if container_key == "lxc:waydroid" && app_key == "waydroid" =>
        {
            Some(Origin::Waydroid)
        }
        Some(CgroupGroupUnit::AppScope {
            is_distinct_game_scope: false,
            ..
        }) => {
            let parent = scope_parent(&p.cgroup_path)?;
            if app_key == "waydroid"
                && super::super::membership::user_application_scope(&p.cgroup_path, p.uid)
            {
                Some(Origin::Waydroid)
            } else {
                Some(Origin::ScopeParent(parent))
            }
        }
        None => Some(Origin::Path(&p.cgroup_path)),
        // An icon for a game, systemd service or arbitrary container never
        // turns it into an instance of a desktop launcher with that icon.
        _ => None,
    }
}

/// Pass 4. An application ID is a display hint within its own namespace.
/// Keep distinct games, services, guest payloads and delegated scopes apart.
fn merge_desktop_app_identity(
    procs: &[ProcessEntry],
    cgroups: &[Option<CgroupGroupUnit>],
    identities: &[Option<ProcessAppIdentity>],
    uf: &mut UnionFind,
) {
    let mut by_desktop_app = HashMap::new();
    for (i, p) in procs.iter().enumerate() {
        let Some(id) = &identities[i] else {
            continue;
        };
        if !id.is_desktop_app || id.app_key.is_empty() || id.app_key.starts_with("waydroid.") {
            continue;
        }
        if let Some(origin) = app_origin(p, cgroups[i].as_ref(), &id.app_key) {
            let key = (p.uid, origin, id.app_key.as_str());
            let first = *by_desktop_app.entry(key).or_insert(i);
            uf.union(first, i);
        }
    }
}

/// Pass 5: Fallback grouping for ungrouped identical multi-worker non-generic daemons
/// (same UID, cgroup and executable name, neither in a dedicated app/game scope nor matched to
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
    let mut by_singleton_comm: HashMap<(u32, &str, String), usize> = HashMap::new();
    for (i, proc_entry) in procs.iter().enumerate() {
        let r = uf.find(i);
        if cluster_sizes.get(&r).copied().unwrap_or(0) != 1 {
            continue;
        }
        if cgroups[i].is_some() || !can_merge_by_comm_fallback(proc_entry) {
            continue;
        }
        let key = (
            proc_entry.uid,
            proc_entry.cgroup_path.as_str(),
            proc_entry.name.trim().to_ascii_lowercase(),
        );
        if let Some(&first) = by_singleton_comm.get(&key) {
            uf.union(first, i);
        } else {
            by_singleton_comm.insert(key, i);
        }
    }
}
