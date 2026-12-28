//! CPU mask construction for pre-exec launch and immediate worker-side control.
//! For a live GUI selection, use ProcessTarget::set_affinity instead. That path
//! validates every thread, checks the applied mask and handles clipped masks.

use crate::system_ops::SystemOpsError;
use niridesk_process::ProcessTarget;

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

/// Immediate use only. Do not retain numeric PIDs across an asynchronous UI action.
pub fn apply_cpu_affinity_to_pid(pid: i32, cpus: &[u32]) -> Result<usize, SystemOpsError> {
    Ok(ProcessTarget::observe(pid)?.set_affinity(cpus)?.updated)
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
