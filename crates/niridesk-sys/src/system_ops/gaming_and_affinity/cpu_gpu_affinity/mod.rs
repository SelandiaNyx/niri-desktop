//! Per-app GPU routing preferences, universal `x86_64` CPU topology classification
//! (hybrid P/E/LP-E and homogeneous SMT/non-SMT), and per-thread `sched_setaffinity`.
//!
//! - **What this module owns**: `gpu_app_prefs.json`, `cpu_affinity_prefs.json`, sysfs CPU
//!   topology detection, bounded cpulist parsing/formatting, and `libc::sched_setaffinity` helpers.
//! - **Submodule layout**:
//!   - `prefs`: symlink-safe state JSON persistence with sanitized app IDs.
//!   - `cpulist`: overflow- and allocation-bounded Linux cpulist parser/formatter.
//!   - `topology`: dynamic sysfs/procfs CPU classification with zero hardcoded vendors/cores.
//!   - `affinity`: validated `cpu_set_t` builder and UID-checked thread affinity applier.
//! - **Explicitly does NOT own**: Waydroid container cgroup pinning (`waydroid_scx.rs`) or
//!   process sampling (`proc_sampler.rs`).
//! - **Safety invariant**: `apply_cpu_affinity_to_pid` refuses PID `<= 1` and cross-UID targets;
//!   state JSON reads/writes reject symlinks (`O_NOFOLLOW`), while sysfs/procfs reads use
//!   bounded `O_NONBLOCK` reads without `O_NOFOLLOW` so `/sys/class/*` and device symlinks work.

use std::fs::OpenOptions;
use std::io::{self, Read};
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;

mod affinity;
mod cpulist;
mod prefs;
mod topology;

#[cfg(test)]
mod tests;

pub use affinity::{apply_cpu_affinity_to_pid, apply_cpu_affinity_to_pids, build_libc_cpu_set};
pub use cpulist::{format_linux_cpulist, parse_linux_cpulist};
pub use prefs::{
    load_cpu_affinity_prefs, load_gpu_app_routing_prefs, set_cpu_affinity_pref,
    set_gpu_app_routing_pref,
};
pub use topology::{
    CpuCoreClass, CpuTopologyInfo, LogicalCpuInfo, RawCpuTopologySample,
    classify_cpu_topology_entries, detect_cpu_topology,
};

/// Read a virtual sysfs/procfs UTF-8 file with `O_NONBLOCK` and a strict byte ceiling.
///
/// Intentionally omits `O_NOFOLLOW` because `/sys/class/*`, `/sys/devices/system/cpu/cpuN/*`,
/// and `/sys/devices/cpu_*/cpus` rely on kernel-managed symlinks. Also skips pre-read `st_size`
/// rejection because sysfs attributes commonly report `st_size == PAGE_SIZE` (4096) and procfs
/// files report `st_size == 0` regardless of actual content length.
pub(super) fn read_virtual_file_bounded(path: &Path, max_bytes: usize) -> io::Result<String> {
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK)
        .open(path)?;
    let meta = file.metadata()?;
    if !meta.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!("refusing non-regular virtual file at {}", path.display()),
        ));
    }

    let mut buf = Vec::with_capacity(max_bytes.min(4096));
    file.take((max_bytes as u64).saturating_add(1))
        .read_to_end(&mut buf)?;
    if buf.len() > max_bytes {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!(
                "virtual file exceeded {max_bytes} byte safety limit: {}",
                path.display()
            ),
        ));
    }
    String::from_utf8(buf).map_err(|err| io::Error::new(io::ErrorKind::InvalidData, err))
}
