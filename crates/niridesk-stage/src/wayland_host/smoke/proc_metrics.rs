//! Process CPU time and `/proc/self` memory, thread, and DMA-BUF telemetry readers.
//!
//! - **Reads**: `CLOCK_PROCESS_CPUTIME_ID`, `/proc/self/smaps_rollup`, `/proc/self/status`,
//!   `/proc/self/fd`, and `/proc/self/fdinfo/<fd>`.
//! - **Safety**: Reads procfs pseudofiles via bounded `File::open` + `Read::take` reads
//!   (never `O_NOFOLLOW` on `/proc/*`).
//! - **Isolation**: Zero-GTK / Zero-`tokio`; pure parser helpers are unit-testable without host state.

use std::fs::{self, File};
use std::io::Read;
use std::path::Path;

/// Byte cap for `/proc/self/smaps_rollup` reads.
const MAX_SMAPS_ROLLUP_BYTES: u64 = 64 * 1024;
/// Byte cap for `/proc/self/status` reads.
const MAX_PROC_STATUS_BYTES: u64 = 64 * 1024;
/// Byte cap for `/proc/self/fdinfo/<fd>` reads.
const MAX_FDINFO_BYTES: u64 = 16 * 1024;

/// Read at most `max_bytes` of UTF-8 text from a procfs pseudofile without `O_NOFOLLOW`.
///
/// Bounding reads guards telemetry collection against unexpectedly large files while keeping
/// `/proc/self/*` symlink resolution working. Inputs larger than `max_bytes` are truncated at
/// the byte cap; invalid UTF-8 (including a multi-byte sequence split at the cap) returns `None`.
fn read_proc_file_bounded(path: &Path, max_bytes: u64) -> Option<String> {
    let file = File::open(path).ok()?;
    let mut buf = Vec::new();
    file.take(max_bytes).read_to_end(&mut buf).ok()?;
    String::from_utf8(buf).ok()
}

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
    let text =
        read_proc_file_bounded(Path::new("/proc/self/smaps_rollup"), MAX_SMAPS_ROLLUP_BYTES)
            .unwrap_or_default();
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
                    .filter(|v| v.is_finite() && *v >= 0.0)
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
    let text = read_proc_file_bounded(Path::new("/proc/self/status"), MAX_PROC_STATUS_BYTES)
        .unwrap_or_default();
    parse_status_threads(&text)
}

/// Parse the `Threads:` field from `/proc/self/status` text, defaulting to `1` when missing or
/// invalid and clamping `0` to `1` (a live process reading `/proc/self/status` always has at least
/// one thread; clamping after `find_map` keeps the first parseable `Threads:` line authoritative
/// while preserving the `>= 1` contract expected by `read_proc_thread_count`).
pub(super) fn parse_status_threads(text: &str) -> u32 {
    text.lines()
        .find_map(|line| {
            line.strip_prefix("Threads:")
                .and_then(|rest| rest.trim().parse::<u32>().ok())
        })
        .unwrap_or(1)
        .max(1)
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
        if let Some(info) = read_proc_file_bounded(&fdinfo_path, MAX_FDINFO_BYTES)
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

#[cfg(test)]
mod tests {
    use std::fs::DirBuilder;
    use std::os::unix::fs::{DirBuilderExt, symlink};
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};

    use super::*;

    struct PrivateTempDir(PathBuf);

    impl PrivateTempDir {
        fn new(label: &str) -> Self {
            static SEQ: AtomicU64 = AtomicU64::new(0);
            let base = std::env::var_os("XDG_RUNTIME_DIR")
                .map(PathBuf::from)
                .unwrap_or_else(std::env::temp_dir);
            let id = SEQ.fetch_add(1, Ordering::Relaxed);
            let path = base.join(format!(
                "niridesk-stage-proc-metrics-test-{label}-{}-{id}",
                std::process::id()
            ));
            let _ = fs::remove_dir_all(&path);
            DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(&path)
                .unwrap_or_else(|e| panic!("failed to create test dir '{}': {e}", path.display()));
            Self(path)
        }
    }

    impl Drop for PrivateTempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn read_proc_file_bounded_reads_within_limit_and_exact_cap() {
        let dir = PrivateTempDir::new("bounded-within");
        let path = dir.0.join("sample");
        let content = "Threads:\t4\n";
        assert!(fs::write(&path, content).is_ok());

        assert_eq!(read_proc_file_bounded(&path, 64).as_deref(), Some(content));
        assert_eq!(
            read_proc_file_bounded(&path, content.len() as u64).as_deref(),
            Some(content)
        );
    }

    #[test]
    fn read_proc_file_bounded_truncates_at_cap_and_rejects_invalid_utf8() {
        let dir = PrivateTempDir::new("bounded-trunc-utf8");
        let ascii_path = dir.0.join("ascii");
        assert!(fs::write(&ascii_path, "0123456789").is_ok());
        assert_eq!(
            read_proc_file_bounded(&ascii_path, 4).as_deref(),
            Some("0123")
        );

        let split_utf8_path = dir.0.join("split-utf8");
        // "aé" is 3 bytes: 0x61, 0xC3, 0xA9; capping at 2 splits the multi-byte char.
        assert!(fs::write(&split_utf8_path, "a\u{00e9}").is_ok());
        assert_eq!(read_proc_file_bounded(&split_utf8_path, 2), None);
        assert_eq!(
            read_proc_file_bounded(&split_utf8_path, 3).as_deref(),
            Some("a\u{00e9}")
        );

        let invalid_path = dir.0.join("invalid");
        assert!(fs::write(&invalid_path, [0x66u8, 0x6f, 0xff, 0x6f]).is_ok());
        assert_eq!(read_proc_file_bounded(&invalid_path, 64), None);

        assert_eq!(read_proc_file_bounded(&dir.0.join("missing"), 64), None);
    }

    #[test]
    fn read_proc_file_bounded_follows_symlinks() {
        let dir = PrivateTempDir::new("bounded-symlink");
        let target = dir.0.join("target");
        let link = dir.0.join("link");
        assert!(fs::write(&target, "size:\t4096\n").is_ok());
        assert!(symlink(&target, &link).is_ok());

        assert_eq!(
            read_proc_file_bounded(&link, 64).as_deref(),
            Some("size:\t4096\n")
        );
    }

    #[test]
    fn parse_smaps_rollup_handles_valid_and_malformed_lines() {
        let smaps = "\
555555554000-7ffffffff000 ---p 00000000 00:00 0 [rollup]
Rss:                10240 kB
Pss:                5120 kB
Private_Dirty:      1536 kB
";
        let mem = parse_smaps_rollup(smaps);
        assert!((mem.rss_mib - 10.0).abs() < 1e-9);
        assert!((mem.pss_mib - 5.0).abs() < 1e-9);
        assert!((mem.private_dirty_mib - 1.5).abs() < 1e-9);

        let malformed = parse_smaps_rollup("Rss: not_a_number kB\nPss:\n");
        assert!(malformed.rss_mib.abs() < 1e-9);
        assert!(malformed.pss_mib.abs() < 1e-9);
        assert!(malformed.private_dirty_mib.abs() < 1e-9);

        let non_finite =
            parse_smaps_rollup("Rss: NaN kB\nPss: inf kB\nPrivate_Dirty: -5 kB\n");
        assert_eq!(non_finite.rss_mib, 0.0);
        assert_eq!(non_finite.pss_mib, 0.0);
        assert_eq!(non_finite.private_dirty_mib, 0.0);
    }

    #[test]
    fn parse_status_threads_fdinfo_and_dmabuf_helpers() {
        assert_eq!(parse_status_threads("Name:\tstage\nThreads:\t6\n"), 6);
        assert_eq!(parse_status_threads("Threads:   3\n"), 3);
        assert_eq!(parse_status_threads("Name:\tstage\n"), 1);
        assert_eq!(parse_status_threads("Threads:\t0\n"), 1);
        assert_eq!(parse_status_threads("Threads:\t0\nThreads:\t9\n"), 1);
        assert_eq!(parse_status_threads("Threads:\tinvalid\n"), 1);

        assert_eq!(
            parse_fdinfo_size("pos:\t0\nsize:\t4194304\n"),
            Some(4_194_304)
        );
        assert_eq!(parse_fdinfo_size("size_extra:\t42\n"), None);
        assert_eq!(parse_fdinfo_size("size:\tbad\n"), None);
        assert_eq!(parse_fdinfo_size("flags:\t0\n"), None);

        assert!(is_dmabuf_target("/dmabuf:12345"));
        assert!(!is_dmabuf_target("/dev/dri/renderD128"));
        assert!(!is_dmabuf_target("anon_inode:[eventfd]"));
    }

    #[test]
    fn timespec_to_ns_clamps_negatives_and_saturates_overflow() {
        let normal = libc::timespec {
            tv_sec: 2,
            tv_nsec: 500_000_000,
        };
        assert_eq!(timespec_to_ns(&normal), 2_500_000_000);

        let negative = libc::timespec {
            tv_sec: -3,
            tv_nsec: -99,
        };
        assert_eq!(timespec_to_ns(&negative), 0);

        let overflow = libc::timespec {
            tv_sec: i64::MAX,
            tv_nsec: 1,
        };
        assert_eq!(timespec_to_ns(&overflow), u64::MAX);
    }
}
