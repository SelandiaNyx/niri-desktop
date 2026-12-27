//! Group metrics aggregation, leader selection, and stable identity synthesis for
//! `niridesk_sys::process_tree::grouping`.
//!
//! - **What this file owns**: [`assemble_process_group`] and `choose_group_leader`, computing
//!   hybrid PSS/RSS memory totals (`uses_pss`, `all_pss_exact`), summed CPU percent, DRM GPU
//!   usage, ownership & controllable PID lists, preferred cgroup labels, and stable keys.
//! - **Does NOT own**: Union-Find clustering (`passes.rs`) or DFS tree construction (`tree.rs`).
//! - **Safety boundaries**: Uses saturating integer addition for memory sums; excludes `pid <= 1`,
//!   `self_pid`, and non-current-user PIDs from `controllable_pids`.

use std::collections::HashSet;

use crate::process_ctrl::sanitize_display_text;
use crate::system_ops::ProcessEntry;

use super::super::models_and_classify::{
    CgroupGroupUnit, ProcessAppIdentity, ProcessGroup, ProcessGroupSort,
    is_wrapper_or_generic_comm,
};
use super::tree::build_internal_tree;

/// Clamp non-finite (`NaN`, `±Inf`) and negative CPU% readings to `0.0` so sums and sorts
/// remain finite and strictly totally ordered.
pub(super) fn sanitize_cpu_percent(val: f32) -> f32 {
    if val.is_finite() && val > 0.0 {
        val
    } else {
        0.0
    }
}

/// Assemble a [`ProcessGroup`] from one Union-Find cluster bucket.
pub(super) fn assemble_process_group(
    procs: &[ProcessEntry],
    cgroups: &[Option<CgroupGroupUnit>],
    identities: &[Option<ProcessAppIdentity>],
    member_indices: &[usize],
    sort: ProcessGroupSort,
    self_pid: i32,
) -> ProcessGroup {
    let mut total_cpu_percent_f64: f64 = 0.0;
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
        total_cpu_percent_f64 += f64::from(sanitize_cpu_percent(p.cpu_percent));
        let eff = p.effective_mem_kib();
        total_mem_kib = total_mem_kib.saturating_add(eff);
        total_rss_kib = total_rss_kib.saturating_add(p.rss_kib);
        // Track hybrid accuracy: `all_pss_exact` holds only when at least one member contributed
        // positive kernel PSS and no remaining member fell back to non-zero RSS.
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

    let (display_name, icon, stable_identity) = resolve_group_presentation(
        identities,
        member_indices,
        leader,
        identities[leader_idx].as_ref(),
        cgroup_label.as_deref(),
        is_waydroid_container,
    );

    let members = build_internal_tree(procs, identities, member_indices, sort);
    let total_cpu_percent = total_cpu_percent_f64.min(f32::MAX as f64) as f32;

    ProcessGroup {
        key: stable_identity,
        display_name: sanitize_display_text(&display_name),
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

fn resolve_group_presentation(
    identities: &[Option<ProcessAppIdentity>],
    member_indices: &[usize],
    leader: &ProcessEntry,
    leader_id: Option<&ProcessAppIdentity>,
    cgroup_label: Option<&str>,
    is_waydroid_container: bool,
) -> (String, Option<String>, String) {
    if is_waydroid_container {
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
    } else if let Some(id) = leader_id {
        let key = if id.is_desktop_app && !id.app_key.is_empty() {
            if let Some(cg_lbl) = cgroup_label
                && (cg_lbl.to_ascii_lowercase().starts_with("app-steam-app")
                    || cg_lbl.to_ascii_lowercase().contains("paradox\\x2dlauncher"))
            {
                format!("scope:{cg_lbl}")
            } else {
                format!("app:{}:{}", leader.uid, id.app_key)
            }
        } else if let Some(cg_lbl) = cgroup_label {
            format!("cg:{cg_lbl}")
        } else {
            format!(
                "comm:{}:{}",
                leader.uid,
                sanitize_display_text(&leader.name).to_ascii_lowercase()
            )
        };
        (id.display_name.clone(), id.icon.clone(), key)
    } else {
        let fallback_icon = member_indices
            .iter()
            .find_map(|&idx| identities[idx].as_ref().and_then(|id| id.icon.clone()));
        let key = if let Some(cg_lbl) = cgroup_label {
            format!("cg:{cg_lbl}")
        } else if member_indices.len() == 1 {
            format!("pid:{}", leader.pid)
        } else {
            format!(
                "comm:{}:{}",
                leader.uid,
                sanitize_display_text(&leader.name).to_ascii_lowercase()
            )
        };
        (leader.name.clone(), fallback_icon, key)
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
        let neg_pid = if p.pid > 0 { -p.pid } else { i32::MIN };
        let score = (desktop_tier, non_wrapper, is_root, mem, neg_pid);
        if score > best_score {
            best_score = score;
            best_idx = idx;
        }
    }
    best_idx
}
