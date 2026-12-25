//! Process CPU time and `/proc/self` memory, thread, and DMA-BUF telemetry readers.
//!
//! - **Reads**: `CLOCK_PROCESS_CPUTIME_ID`, `/proc/self/smaps_rollup`, `/proc/self/status`,
//!   `/proc/self/fd`, and `/proc/self/fdinfo/<fd>`.
//! - **Safety**: Reads procfs pseudofiles via standard `std::fs` APIs (never `O_NOFOLLOW` on `/proc/*`).
//! - **Isolation**: Zero-GTK / Zero-`tokio`; pure parser helpers are unit-testable without host state.

use std::fs;
use std::path::Path;

/// Process memory snapshot converted from `/proc/self/smaps_rollup` KiB values to MiB.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct ProcMemMetrics {
    pub(super) rss_mib: f64,
    pub(super) pss_mib: f64,
    pub(super) private_dirty_mib: f64,
}

/// Read monotonic process CPU time in nanoseconds via `CLOCK_PROCESS_CPUTIME_ID`.
pub(super) fn process_cpu_time_ns() -> u64 {
    let mut ts = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: `ts` is a valid writable `timespec` stack local.
    if unsafe { libc::clock_gettime(libc::CLOCK_PROCESS_CPUTIME_ID, &mut ts) } == 0 {
        timespec_to_ns(&ts)
    } else {
        0
    }
}

/// Convert a POSIX `timespec` into saturating nanoseconds, clamping negative components to zero.
pub(super) fn timespec_to_ns(ts: &libc::timespec) -> u64 {
    (ts.tv_sec.max(0) as u64)
        .saturating_mul(1_000_000_000)
        .saturating_add(ts.tv_nsec.max(0) as u64)
}

/// Read current RSS, PSS, and Private_Dirty from `/proc/self/smaps_rollup`.
pub(super) fn read_proc_memory_metrics() -> ProcMemMetrics {
    let text = fs::read_to_string("/proc/self/smaps_rollup").unwrap_or_default();
    parse_smaps_rollup(&text)
}

/// Parse `Rss:`, `Pss:`, and `Private_Dirty:` lines (in KiB) from `smaps_rollup` text into MiB.
pub(super) fn parse_smaps_rollup(text: &str) -> ProcMemMetrics {
    let parse_kib = |key: &str| -> f64 {
        text.lines()
            .find_map(|line| {
                line.strip_prefix(key)
                    .and_then(|rest| rest.split_whitespace().next())
                    .and_then(|num| num.parse::<f64>().ok())
            })
            .unwrap_or(0.0)
            / 1024.0
    };
    ProcMemMetrics {
        rss_mib: parse_kib("Rss:"),
        pss_mib: parse_kib("Pss:"),
        private_dirty_mib: parse_kib("Private_Dirty:"),
    }
}

/// Read the active thread count from `/proc/self/status`, defaulting to `1` if unavailable.
pub(super) fn read_proc_thread_count() -> u32 {
    let text = fs::read_to_string("/proc/self/status").unwrap_or_default();
    parse_status_threads(&text)
}

/// Parse the `Threads:` field from `/proc/self/status` text, defaulting to `1` when missing.
pub(super) fn parse_status_threads(text: &str) -> u32 {
    text.lines()
        .find_map(|line| {
            line.strip_prefix("Threads:")
                .and_then(|rest| rest.trim().parse::<u32>().ok())
        })
        .unwrap_or(1)
}

/// Count open DMA-BUF file descriptors under `/proc/self/fd` and sum their `fdinfo` sizes in MiB.
pub(super) fn read_proc_dmabuf_metrics() -> (usize, f64) {
    let Ok(entries) = fs::read_dir(Path::new("/proc/self/fd")) else {
        return (0, 0.0);
    };
    let mut count = 0usize;
    let mut total_bytes: u64 = 0;
    for entry in entries.flatten() {
        let Ok(target) = fs::read_link(entry.path()) else {
            continue;
        };
        let target_str = target.to_string_lossy();
        if !is_dmabuf_target(&target_str) {
            continue;
        }
        count += 1;
        let fd_name = entry.file_name();
        let fdinfo_path = Path::new("/proc/self/fdinfo").join(fd_name);
        if let Ok(info) = fs::read_to_string(fdinfo_path)
            && let Some(sz) = parse_fdinfo_size(&info)
        {
            total_bytes = total_bytes.saturating_add(sz);
        }
    }
    (count, bytes_to_mib(total_bytes))
}

/// Return whether a `/proc/self/fd/<n>` symlink target refers to a DMA-BUF object.
pub(super) fn is_dmabuf_target(target: &str) -> bool {
    target.starts_with("/dmabuf:")
}

/// Parse the `size:` byte count from `/proc/self/fdinfo/<fd>` text.
pub(super) fn parse_fdinfo_size(info: &str) -> Option<u64> {
    info.lines().find_map(|line| {
        line.strip_prefix("size:")
            .and_then(|rest| rest.trim().parse::<u64>().ok())
    })
}

/// Convert a byte count to mebibytes (`1024 * 1024`).
pub(super) fn bytes_to_mib(bytes: u64) -> f64 {
    bytes as f64 / (1024.0 * 1024.0)
}
