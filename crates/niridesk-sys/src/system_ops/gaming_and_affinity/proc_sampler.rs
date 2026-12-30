//! Zero-spawn `/proc` process & DRM GPU task sampler and safe user-process termination.
//!
//! - **What this file owns**: [`ProcessEntry`], [`ProcessSampler`], `/proc/<pid>/*` readers,
//!   [`parse_proc_smaps_rollup_pss_kib`], and [`terminate_user_process`].
//! - **Explicitly does NOT own**: CPU/GPU affinity (`cpu_gpu_affinity.rs`) or `nice`/`SIGSTOP`
//!   (`process_ctrl.rs`).
//! - **Safety invariant**: `terminate_user_process` refuses PID `<= 1`, self-PID, and cross-UID targets.

use std::collections::HashMap;
use std::fs;
use std::os::unix::fs::DirEntryExt;
use std::path::{Path, PathBuf};
use std::time::Instant;

use serde::{Deserialize, Serialize};
use niridesk_process::{ProcessTarget, UserSignal};

use super::sanitize_single_line_text;
use crate::process_ctrl::ProcessObservation;
use crate::system_ops::SystemOpsError;

const MAX_PROC_SCAN_ENTRIES: usize = 16_384;
const MAX_PROC_STAT_BYTES: u64 = 4 * 1024;
const MAX_PROC_STATUS_BYTES: u64 = 64 * 1024;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProcessEntry {
    /// Only a fresh local sample can authorize a later control. JSON and IPC
    /// snapshots stay read-only, including when older versions deserialize them.
    #[serde(skip)]
    pub target: Option<ProcessTarget>,
    pub pid: i32,
    #[serde(default)]
    pub ppid: i32,
    pub uid: u32,
    pub owned_by_current_user: bool,
    pub name: String,
    pub cmdline: String,
    pub cpu_percent: f32,
    pub rss_kib: u64,
    /// Kernel proportional set size (PSS) from `/proc/<pid>/smaps_rollup` when readable
    /// (user-owned non-kernel processes). `None` for kernel threads or processes belonging
    /// to other UIDs where Linux denies unprivileged `smaps_rollup` access.
    #[serde(default)]
    pub pss_kib: Option<u64>,
    /// Exact unified cgroup path, or empty if the kernel record is unavailable or ambiguous.
    #[serde(default)]
    pub cgroup_path: String,
    pub uses_drm_gpu: bool,
}

impl ProcessEntry {
    /// True physical memory footprint for aggregation: kernel PSS when available (proportional
    /// share of shared libraries/COW pages so summing a multi-process app group never double-counts
    /// 2–3×), gracefully falling back to `rss_kib` for privileged or kernel processes.
    pub const fn effective_mem_kib(&self) -> u64 {
        match self.pss_kib {
            Some(pss) => pss,
            None => self.rss_kib,
        }
    }
}

/// Zero-spawn `/proc/<pid>/{stat,status,cmdline,fd}` top CPU & RSS process sampler
/// with `(start_time_ticks, cpu_ticks)` PID-reuse protection and reusable scratch buffers.
pub struct ProcessSampler {
    prev_proc_ticks: HashMap<i32, (u64, u64)>,
    prev_sampled_at: Option<Instant>,
    clk_tck: f64,
}

impl Default for ProcessSampler {
    fn default() -> Self {
        Self::new()
    }
}

impl ProcessSampler {
    pub fn new() -> Self {
        // SAFETY: `sysconf(_SC_CLK_TCK)` is thread-safe and takes no pointers.
        let hz = unsafe { libc::sysconf(libc::_SC_CLK_TCK) };
        let clk_tck = if hz > 0 { hz as f64 } else { 100.0 };
        let mut s = Self {
            prev_proc_ticks: HashMap::new(),
            prev_sampled_at: None,
            clk_tck,
        };
        s.seed_proc_ticks();
        s
    }

    /// Lightweight startup seed reading only `/proc/<pid>/stat` so the first real sample
    /// computes accurate CPU% deltas without paying `smaps_rollup`/`fd` cost twice.
    fn seed_proc_ticks(&mut self) {
        let now = Instant::now();
        let mut ticks = HashMap::with_capacity(256);
        let mut stat_buf = String::with_capacity(512);
        let mut scratch_path = PathBuf::with_capacity(64);
        if let Ok(dir) = fs::read_dir("/proc") {
            for item in dir.flatten().take(MAX_PROC_SCAN_ENTRIES) {
                let fname = item.file_name();
                let Some(pid_str) = fname.to_str() else {
                    continue;
                };
                let Ok(pid) = pid_str.parse::<i32>() else {
                    continue;
                };
                if pid <= 0 {
                    continue;
                }
                scratch_path.clear();
                scratch_path.push(item.path());
                scratch_path.push("stat");
                if let Some((_, _, proc_ticks, start_ticks)) =
                    read_proc_stat_with_buf(&scratch_path, &mut stat_buf)
                {
                    ticks.insert(pid, (start_ticks, proc_ticks));
                }
            }
        }
        self.prev_proc_ticks = ticks;
        self.prev_sampled_at = Some(now);
    }

    /// Sample ALL live processes directly from `/proc`, sorted by `cpu_percent DESC`,
    /// then `effective_mem_kib DESC`, then `pid ASC`.
    pub fn sample_all_processes(&mut self) -> Vec<ProcessEntry> {
        let mut entries = self.collect_all_processes();
        entries.sort_unstable_by(cmp_process_by_cpu_desc);
        entries
    }

    /// Sample live processes directly from `/proc`, returning `(top_by_cpu, top_by_mem)`.
    pub fn sample_top_processes(&mut self, limit: usize) -> (Vec<ProcessEntry>, Vec<ProcessEntry>) {
        Self::rank_sample(self.collect_all_processes(), limit)
    }

    // Both rankings must cover the same instant. A second /proc walk can
    // lose short-lived processes or see a recycled PID.
    pub(super) fn rank_sample(
        mut entries: Vec<ProcessEntry>,
        limit: usize,
    ) -> (Vec<ProcessEntry>, Vec<ProcessEntry>) {
        let mut cpu_order: Vec<usize> = (0..entries.len()).collect();
        cpu_order.sort_unstable_by(|&a, &b| cmp_process_by_cpu_desc(&entries[a], &entries[b]));
        let by_cpu: Vec<ProcessEntry> = cpu_order
            .into_iter()
            .take(limit)
            .map(|idx| entries[idx].clone())
            .collect();

        entries.sort_unstable_by(|a, b| {
            b.effective_mem_kib()
                .cmp(&a.effective_mem_kib())
                .then_with(|| a.pid.cmp(&b.pid))
        });
        entries.truncate(limit);

        (by_cpu, entries)
    }

    fn collect_all_processes(&mut self) -> Vec<ProcessEntry> {
        self.collect_while(|| true, |_, _| {}).unwrap_or_default()
    }

    /// A visible task page can use bounded argv hints for matching a desktop
    /// launcher and a subprocess role. Drop them per row before it can enter a
    /// list, search index, or widget. A cancelled walk publishes no partial rows
    /// and never replaces the previous CPU baseline with a partial sample.
    pub fn sample_task_rows(
        &mut self,
        active: impl FnMut() -> bool,
        mut classify: impl FnMut(&ProcessEntry),
    ) -> Option<Vec<ProcessEntry>> {
        self.sample_observed_tasks(active, |row, _| classify(row))
    }

    /// Attach read-only process identity without an additional syscall or
    /// keeping one file descriptor per task. The projection sees argv only
    /// on the worker, before the displayed row is stripped of arguments.
    pub fn sample_observed_tasks(
        &mut self,
        active: impl FnMut() -> bool,
        mut classify: impl FnMut(&ProcessEntry, ProcessObservation),
    ) -> Option<Vec<ProcessEntry>> {
        self.collect_while(active, |row, observation| {
            classify(row, observation);
            row.cmdline = String::new();
        })
    }

    fn collect_while(
        &mut self,
        mut active: impl FnMut() -> bool,
        mut project: impl FnMut(&mut ProcessEntry, ProcessObservation),
    ) -> Option<Vec<ProcessEntry>> {
        if !active() {
            return None;
        }
        // SAFETY: `getuid()` is thread-safe and infallible.
        let current_uid = unsafe { libc::getuid() };
        let now = Instant::now();
        let dt_secs = self
            .prev_sampled_at
            .map(|prev| now.saturating_duration_since(prev).as_secs_f64())
            .unwrap_or(0.0);

        let mut next_ticks = HashMap::with_capacity(self.prev_proc_ticks.len().max(64));
        let mut entries = Vec::with_capacity(256);
        let mut stat_buf = String::with_capacity(512);
        let mut status_buf = String::with_capacity(1536);
        let mut smaps_buf = String::with_capacity(1024);
        let mut cgroup_buf = String::with_capacity(256);
        let mut cmd_buf = Vec::with_capacity(512);
        let mut scratch_path = PathBuf::with_capacity(64);

        if let Ok(dir) = fs::read_dir("/proc") {
            for item in dir.flatten().take(MAX_PROC_SCAN_ENTRIES) {
                if !active() {
                    return None;
                }
                let fname = item.file_name();
                let Some(pid_str) = fname.to_str() else {
                    continue;
                };
                let Ok(pid) = pid_str.parse::<i32>() else {
                    continue;
                };
                if pid <= 0 {
                    continue;
                }
                let proc_dir = item.path();

                scratch_path.clear();
                scratch_path.push(&proc_dir);
                scratch_path.push("stat");
                let Some((comm, ppid, proc_ticks, start_ticks)) =
                    read_proc_stat_with_buf(&scratch_path, &mut stat_buf)
                else {
                    continue;
                };

                scratch_path.clear();
                scratch_path.push(&proc_dir);
                scratch_path.push("status");
                let Some((ids, rss_kib)) =
                    read_proc_status_with_buf(&scratch_path, &mut status_buf)
                else {
                    continue;
                };

                let uid = ids[0];
                let owned = uid == current_uid;
                let target = if owned {
                    ProcessTarget::from_sample(pid, start_ticks, &status_buf).ok()
                } else {
                    None
                };
                // A snapshot joins display identities and observations by PID.
                // Never pair a second directory entry with the first row.
                let std::collections::hash_map::Entry::Vacant(ticks) = next_ticks.entry(pid) else {
                    continue;
                };
                ticks.insert((start_ticks, proc_ticks));
                let cpu_percent = if dt_secs >= 0.02
                    && self.clk_tck.is_finite()
                    && self.clk_tck > 0.0
                    && let Some(&(prev_start, prev_t)) = self.prev_proc_ticks.get(&pid)
                    && prev_start == start_ticks
                    && proc_ticks >= prev_t
                {
                    let delta_cpu_secs = ((proc_ticks - prev_t) as f64) / self.clk_tck;
                    let pct = ((delta_cpu_secs / dt_secs) * 100.0) as f32;
                    if pct.is_finite() && pct >= 0.0 {
                        pct
                    } else {
                        0.0
                    }
                } else {
                    0.0
                };

                scratch_path.clear();
                scratch_path.push(&proc_dir);
                scratch_path.push("cmdline");
                let cmdline = read_proc_cmdline_with_buf(&scratch_path, &mut cmd_buf)
                    .unwrap_or_else(|| comm.clone());

                scratch_path.clear();
                scratch_path.push(&proc_dir);
                scratch_path.push("cgroup");
                let cgroup_path = crate::process_tree::membership::read_path(&scratch_path, &mut cgroup_buf)
                    .ok()
                    .flatten()
                    .unwrap_or_default()
                    .to_owned();

                let pss_kib = if owned && rss_kib > 0 {
                    scratch_path.clear();
                    scratch_path.push(&proc_dir);
                    scratch_path.push("smaps_rollup");
                    read_proc_smaps_rollup_pss_with_buf(&scratch_path, &mut smaps_buf)
                } else {
                    None
                };

                let uses_drm_gpu = if owned {
                    scratch_path.clear();
                    scratch_path.push(&proc_dir);
                    scratch_path.push("fd");
                    check_proc_uses_drm(&scratch_path)
                } else {
                    false
                };

                let mut row = ProcessEntry {
                    target,
                    pid,
                    ppid,
                    uid,
                    owned_by_current_user: owned,
                    name: comm,
                    cmdline,
                    cpu_percent,
                    rss_kib,
                    pss_kib,
                    cgroup_path,
                    uses_drm_gpu,
                };
                let observation = ProcessObservation::sampled(pid, ids, start_ticks, item.ino(), target);
                project(&mut row, observation);
                entries.push(row);
            }
        }

        if !active() {
            return None;
        }
        self.prev_proc_ticks = next_ticks;
        self.prev_sampled_at = Some(now);
        Some(entries)
    }
}

/// Map non-finite `cpu_percent` (`NaN`, `+inf`, `-inf`) to `f32::NEG_INFINITY` so
/// they sink below all finite values under IEEE-754 `total_cmp` without breaking driftsort.
#[inline]
fn cpu_sort_key(cpu_percent: f32) -> f32 {
    if cpu_percent.is_finite() {
        cpu_percent
    } else {
        f32::NEG_INFINITY
    }
}

/// Strict total-order comparator for `cpu_percent DESC`, `effective_mem_kib DESC`, `pid ASC`.
#[inline]
pub(super) fn cmp_process_by_cpu_desc(a: &ProcessEntry, b: &ProcessEntry) -> std::cmp::Ordering {
    cpu_sort_key(b.cpu_percent)
        .total_cmp(&cpu_sort_key(a.cpu_percent))
        .then_with(|| b.effective_mem_kib().cmp(&a.effective_mem_kib()))
        .then_with(|| a.pid.cmp(&b.pid))
}

fn read_proc_stat_with_buf(
    stat_path: &Path,
    buf: &mut String,
) -> Option<(String, i32, u64, u64)> {
    use std::io::Read;

    buf.clear();
    fs::File::open(stat_path)
        .ok()?
        .take(MAX_PROC_STAT_BYTES)
        .read_to_string(buf)
        .ok()?;
    parse_proc_stat_fields(buf)
}

pub(super) fn parse_proc_stat_fields(raw: &str) -> Option<(String, i32, u64, u64)> {
    let open = raw.find('(')?;
    let (comm_and_before, _) = raw.rsplit_once(") ")?;
    let comm = sanitize_single_line_text(comm_and_before.get(open + 1..)?, 128);
    let (ppid, cpu_ticks, starttime) = niridesk_process::stat_counters(raw)?;
    Some((comm, ppid, cpu_ticks, starttime))
}

/// Parse kernel `Pss:` (in KiB) from `/proc/<pid>/smaps_rollup` output.
pub fn parse_proc_smaps_rollup_pss_kib(raw: &str) -> Option<u64> {
    for line in raw.lines() {
        if let Some(rest) = line.strip_prefix("Pss:") {
            return rest.split_whitespace().next()?.parse::<u64>().ok();
        }
    }
    None
}

fn read_proc_smaps_rollup_pss_with_buf(smaps_path: &Path, buf: &mut String) -> Option<u64> {
    use std::io::Read;

    buf.clear();
    fs::File::open(smaps_path)
        .ok()?
        .take(2048)
        .read_to_string(buf)
        .ok()?;
    parse_proc_smaps_rollup_pss_kib(buf)
}

fn read_proc_status_with_buf(status_path: &Path, buf: &mut String) -> Option<([u32; 4], u64)> {
    use std::io::Read;

    buf.clear();
    fs::File::open(status_path)
        .ok()?
        .take(MAX_PROC_STATUS_BYTES)
        .read_to_string(buf)
        .ok()?;
    let mut ids = None;
    let mut rss_kib = 0_u64;
    let mut saw_rss = false;
    for line in buf.lines() {
        if let Some(rest) = line.strip_prefix("Uid:") {
            ids = ProcessObservation::user_ids(rest);
        } else if let Some(rest) = line.strip_prefix("VmRSS:") {
            rss_kib = rest
                .split_whitespace()
                .next()
                .and_then(|s| s.parse::<u64>().ok())
                .unwrap_or(0);
            saw_rss = true;
        }
        if ids.is_some() && saw_rss {
            break;
        }
    }
    Some((ids?, rss_kib))
}

fn read_proc_cmdline_with_buf(cmdline_path: &Path, buf: &mut Vec<u8>) -> Option<String> {
    use std::io::Read;

    buf.clear();
    fs::File::open(cmdline_path)
        .ok()?
        .take(4096)
        .read_to_end(buf)
        .ok()?;
    if buf.is_empty() {
        return None;
    }
    let parts: Vec<String> = buf
        .split(|&b| b == 0)
        .filter(|s| !s.is_empty())
        .take(8)
        .map(|s| sanitize_single_line_text(&String::from_utf8_lossy(s), 512))
        .filter(|s| !s.is_empty())
        .collect();
    if parts.is_empty() {
        None
    } else {
        Some(parts.join(" "))
    }
}

fn check_proc_uses_drm(fd_dir: &Path) -> bool {
    let Ok(entries) = fs::read_dir(fd_dir) else {
        return false;
    };
    for entry in entries.flatten().take(128) {
        if let Ok(target) = fs::read_link(entry.path())
            && target.starts_with("/dev/dri")
        {
            return true;
        }
    }
    false
}

/// Immediate control for legacy callers. Delayed GUI actions retain ProcessEntry::target.
pub fn terminate_user_process(pid: i32, force_sigkill: bool) -> Result<(), SystemOpsError> {
    let action = if force_sigkill { UserSignal::Kill } else { UserSignal::Terminate };
    Ok(ProcessTarget::observe(pid)?.signal(action)?)
}
