//! Safe batch process-group governance (`SIGTERM`/`SIGKILL`, `SIGSTOP`/`SIGCONT`, and CPU core
//! affinity) for `niridesk_sys::process_tree`.
//!
//! - **What this file owns**: [`terminate_user_process_group`],
//!   [`suspend_or_resume_process_group`], and [`apply_cpu_affinity_to_group`].
//! - **Does NOT own**: Process grouping (`grouping.rs`) or single-PID primitives
//!   (`process_ctrl.rs`, `system_ops`).
//! - **Safety boundaries**: Strictly rejects `pid <= 1`, `pid == self_pid`, empty CPU affinity
//!   lists, and non-owned PIDs on every target.

use std::collections::HashSet;

use crate::process_ctrl::suspend_or_resume_process;
use crate::system_ops::{SystemOpsError, apply_cpu_affinity_to_pid, terminate_user_process};

use super::models_and_classify::GroupOpSummary;

/// Deduplicate & validate PID list, refusing protected PIDs (`<= 1` or `self_pid`).
fn partition_safe_group_pids(pids: &[i32]) -> (Vec<i32>, usize) {
    let self_pid = std::process::id() as i32;
    let mut seen = HashSet::with_capacity(pids.len());
    let mut safe = Vec::with_capacity(pids.len());
    let mut skipped_protected = 0usize;

    for &pid in pids {
        if !seen.insert(pid) {
            continue;
        }
        if pid <= 1 || pid == self_pid {
            skipped_protected += 1;
            continue;
        }
        safe.push(pid);
    }
    (safe, skipped_protected)
}

/// Safely terminate every user-owned process in a group (`SIGTERM` or `SIGKILL`), strictly
/// enforcing `pid > 1`, `pid != self`, and active-UID ownership on each PID.
///
/// Tolerates processes that already exited (`no longer exists`) after their parent terminated.
pub fn terminate_user_process_group(
    pids: &[i32],
    force_sigkill: bool,
) -> Result<GroupOpSummary, SystemOpsError> {
    let (safe_pids, skipped_protected) = partition_safe_group_pids(pids);
    if safe_pids.is_empty() {
        return Err(SystemOpsError::PermissionDenied(
            "no user-controllable PIDs in target process group".into(),
        ));
    }
    let mut summary = GroupOpSummary {
        requested: safe_pids.len(),
        skipped_protected,
        ..GroupOpSummary::default()
    };
    for pid in safe_pids {
        match terminate_user_process(pid, force_sigkill) {
            Ok(()) => summary.succeeded += 1,
            Err(SystemOpsError::Validation(msg)) if msg.contains("no longer exists") => {
                summary.already_exited += 1;
            }
            Err(SystemOpsError::PermissionDenied(_)) => {
                summary.skipped_protected += 1;
            }
            Err(err) => {
                summary.failed += 1;
                if summary.first_error.is_none() {
                    summary.first_error = Some(err.to_string());
                }
            }
        }
    }
    if summary.succeeded == 0 && summary.already_exited == 0 {
        return Err(SystemOpsError::PermissionDenied(
            summary
                .first_error
                .unwrap_or_else(|| "unable to terminate any process in group".into()),
        ));
    }
    Ok(summary)
}

/// Safely suspend (`SIGSTOP`) or resume (`SIGCONT`) every user-owned process in a group.
pub fn suspend_or_resume_process_group(
    pids: &[i32],
    suspend: bool,
) -> Result<GroupOpSummary, SystemOpsError> {
    let (safe_pids, skipped_protected) = partition_safe_group_pids(pids);
    if safe_pids.is_empty() {
        return Err(SystemOpsError::PermissionDenied(
            "no user-controllable PIDs in target process group".into(),
        ));
    }
    let mut summary = GroupOpSummary {
        requested: safe_pids.len(),
        skipped_protected,
        ..GroupOpSummary::default()
    };
    for pid in safe_pids {
        match suspend_or_resume_process(pid, suspend) {
            Ok(()) => summary.succeeded += 1,
            Err(SystemOpsError::Validation(msg)) if msg.contains("no longer exists") => {
                summary.already_exited += 1;
            }
            Err(SystemOpsError::PermissionDenied(_)) => {
                summary.skipped_protected += 1;
            }
            Err(err) => {
                summary.failed += 1;
                if summary.first_error.is_none() {
                    summary.first_error = Some(err.to_string());
                }
            }
        }
    }
    if summary.succeeded == 0 && summary.already_exited == 0 {
        return Err(SystemOpsError::PermissionDenied(
            summary
                .first_error
                .unwrap_or_else(|| "unable to signal any process in group".into()),
        ));
    }
    Ok(summary)
}

/// Apply live CPU core affinity (`sched_setaffinity` across all threads) to every user-owned
/// process in a group.
pub fn apply_cpu_affinity_to_group(
    pids: &[i32],
    cpu_ids: &[u32],
) -> Result<GroupOpSummary, SystemOpsError> {
    if cpu_ids.is_empty() {
        return Err(SystemOpsError::Validation(
            "CPU affinity list cannot be empty".into(),
        ));
    }
    let (safe_pids, skipped_protected) = partition_safe_group_pids(pids);
    if safe_pids.is_empty() {
        return Err(SystemOpsError::PermissionDenied(
            "no user-controllable PIDs in target process group".into(),
        ));
    }
    let mut summary = GroupOpSummary {
        requested: safe_pids.len(),
        skipped_protected,
        ..GroupOpSummary::default()
    };
    for pid in safe_pids {
        match apply_cpu_affinity_to_pid(pid, cpu_ids) {
            Ok(_) => summary.succeeded += 1,
            Err(SystemOpsError::Validation(msg)) if msg.contains("no longer exists") => {
                summary.already_exited += 1;
            }
            Err(SystemOpsError::PermissionDenied(_)) => {
                summary.skipped_protected += 1;
            }
            Err(err) => {
                summary.failed += 1;
                if summary.first_error.is_none() {
                    summary.first_error = Some(err.to_string());
                }
            }
        }
    }
    if summary.succeeded == 0 && summary.already_exited == 0 {
        return Err(SystemOpsError::PermissionDenied(
            summary
                .first_error
                .unwrap_or_else(|| "unable to apply CPU affinity to any process in group".into()),
        ));
    }
    Ok(summary)
}
