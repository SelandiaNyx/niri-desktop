//! Validated `libc::cpu_set_t` bitmask construction and UID-checked per-thread
//! `sched_setaffinity` application for user-owned processes.
//!
//! - **What this file owns**: [`build_libc_cpu_set`], [`apply_cpu_affinity_to_pid`], and
//!   [`apply_cpu_affinity_to_pids`].
//! - **Explicitly does NOT own**: Privileged PID or Waydroid cgroup pinning (`waydroid_scx.rs`).
//! - **Safety invariant**: Refuses PID `<= 1` and cross-UID targets, bounds `/proc/<pid>/status`
//!   reads via `O_NONBLOCK`, and strictly checks CPU IDs `< libc::CPU_SETSIZE` before `CPU_SET`.

use std::fs;
use std::path::Path;

use crate::system_ops::SystemOpsError;

use super::read_virtual_file_bounded;

const MAX_PROC_STATUS_BYTES: usize = 64 * 1024;

/// Build a validated `libc::cpu_set_t` bitmask from logical CPU IDs.
pub fn build_libc_cpu_set(cpus: &[u32]) -> Result<libc::cpu_set_t, SystemOpsError> {
    if cpus.is_empty() {
        return Err(SystemOpsError::Validation(
            "CPU affinity mask must include at least one CPU".into(),
        ));
    }
    // SAFETY: `cpu_set_t` is a plain bitfield struct zero-initialized by `CPU_ZERO`.
    let mut mask: libc::cpu_set_t = unsafe { std::mem::zeroed() };
    // SAFETY: `mask` is a valid stack-allocated `libc::cpu_set_t`.
    unsafe { libc::CPU_ZERO(&mut mask) };
    let mut added = 0_usize;
    for &id in cpus {
        if let Ok(idx) = usize::try_from(id)
            && idx < libc::CPU_SETSIZE as usize
        {
            // SAFETY: `idx` is bounds-checked `< libc::CPU_SETSIZE` above.
            unsafe { libc::CPU_SET(idx, &mut mask) };
            added = added.saturating_add(1);
        }
    }
    if added == 0 {
        return Err(SystemOpsError::Validation(
            "no valid CPU IDs within libc::CPU_SETSIZE".into(),
        ));
    }
    Ok(mask)
}

fn read_proc_uid(pid: i32) -> Option<u32> {
    let status_path = format!("/proc/{pid}/status");
    let status = read_virtual_file_bounded(Path::new(&status_path), MAX_PROC_STATUS_BYTES).ok()?;
    for line in status.lines() {
        if let Some(rest) = line.strip_prefix("Uid:") {
            return rest.split_whitespace().next()?.parse::<u32>().ok();
        }
    }
    None
}

/// Apply CPU affinity to a running user-owned process and ALL of its threads (`/proc/<pid>/task/*`).
/// Returns the number of threads updated. Refuses processes owned by other UIDs.
pub fn apply_cpu_affinity_to_pid(pid: i32, cpus: &[u32]) -> Result<usize, SystemOpsError> {
    if pid <= 1 {
        return Err(SystemOpsError::PermissionDenied(format!(
            "refusing to modify affinity of system PID {pid}"
        )));
    }
    // SAFETY: `geteuid` has no preconditions.
    let my_uid = unsafe { libc::geteuid() };
    let target_uid = read_proc_uid(pid).ok_or_else(|| {
        SystemOpsError::Validation(format!("process {pid} is no longer running"))
    })?;
    if target_uid != my_uid {
        return Err(SystemOpsError::PermissionDenied(format!(
            "PID {pid} belongs to UID {target_uid}, not active user UID {my_uid}"
        )));
    }

    let mask = build_libc_cpu_set(cpus)?;
    let mut tids: Vec<i32> = Vec::new();
    if let Ok(entries) = fs::read_dir(format!("/proc/{pid}/task")) {
        for e in entries.flatten().take(4096) {
            if let Ok(tid) = e.file_name().to_string_lossy().parse::<i32>()
                && tid > 1
            {
                tids.push(tid);
            }
        }
    }
    if tids.is_empty() {
        tids.push(pid);
    }

    let mut updated = 0_usize;
    for tid in tids {
        // SAFETY: `mask` is initialized via `CPU_ZERO`/`CPU_SET` with matching `size_of`.
        let rc =
            unsafe { libc::sched_setaffinity(tid, std::mem::size_of::<libc::cpu_set_t>(), &mask) };
        if rc == 0 {
            updated = updated.saturating_add(1);
        }
    }
    Ok(updated)
}

/// Best-effort live CPU affinity update across multiple user-owned PIDs.
/// Returns `(processes_updated, threads_updated)`.
pub fn apply_cpu_affinity_to_pids(pids: &[i32], cpus: &[u32]) -> (usize, usize) {
    let mut procs_ok = 0_usize;
    let mut threads_ok = 0_usize;
    for &pid in pids {
        if let Ok(t_cnt) = apply_cpu_affinity_to_pid(pid, cpus)
            && t_cnt > 0
        {
            procs_ok = procs_ok.saturating_add(1);
            threads_ok = threads_ok.saturating_add(t_cnt);
        }
    }
    (procs_ok, threads_ok)
}
