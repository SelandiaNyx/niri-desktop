//! Zero-spawn `/proc` process & DRM GPU task sampler, per-app GPU/CPU routing preferences,
//! universal `x86_64` CPU topology classification (hybrid P/E/LP-E and homogeneous SMT/non-SMT),
//! per-thread `sched_setaffinity`, Waydroid LXC cgroup v2 `cpuset` pinning, `sched_ext`/`gamemoded`
//! probing, and MangoHud 4-preset manager.
//!
//! - **Managed paths & APIs**: `/proc/<pid>/{stat,status,cmdline,fd,task}` and `/proc/cpuinfo`;
//!   `/sys/devices/system/cpu` + `/sys/devices/cpu_{core,atom,lowpower}`; `/sys/kernel/sched_ext`;
//!   `/sys/fs/cgroup/lxc.{payload,monitor}.waydroid/cpuset.cpus` + `/var/lib/waydroid/lxc/waydroid/config`;
//!   `$XDG_STATE_HOME/niridesk/{gpu_app_prefs,cpu_affinity_prefs}.json`;
//!   `$XDG_CONFIG_HOME/MangoHud/MangoHud.conf`.
//! - **Explicitly does NOT touch**: `nice`/`SIGSTOP`/`SIGCONT` process control (`process_ctrl.rs`),
//!   Niri KDL files, or unrelated `/etc` drop-in configs.
//! - **Fault-isolation & safety boundaries**: `terminate_user_process` and `apply_cpu_affinity_to_pid`
//!   refuse PID `<= 1`, self-PID, and cross-UID targets; privileged Waydroid/taskset operations invoke
//!   Polkit `pkexec` with validated numeric cpulists; missing `scx`/`gamemoded`/`mangohud`/`waydroid`
//!   gracefully degrade without errors.

use std::collections::{HashMap, HashSet};
use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::apps_and_store::GpuLaunchMode;
use crate::hardware::discover_gpus;

use super::storage_and_packages::systemctl_is_active;
use super::{SystemOpsError, atomic_write_file, command_in_path, current_unix_ms};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProcessEntry {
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
    /// Primary cgroup v2 path (`0::<path>`) or hybrid fallback from `/proc/<pid>/cgroup`.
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
            for item in dir.flatten() {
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
        entries.sort_unstable_by(|a, b| {
            b.cpu_percent
                .partial_cmp(&a.cpu_percent)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| b.effective_mem_kib().cmp(&a.effective_mem_kib()))
                .then_with(|| a.pid.cmp(&b.pid))
        });
        entries
    }

    /// Sample live processes directly from `/proc`, returning `(top_by_cpu, top_by_mem)`.
    pub fn sample_top_processes(&mut self, limit: usize) -> (Vec<ProcessEntry>, Vec<ProcessEntry>) {
        let mut entries = self.collect_all_processes();

        let mut cpu_order: Vec<usize> = (0..entries.len()).collect();
        cpu_order.sort_unstable_by(|&a, &b| {
            entries[b]
                .cpu_percent
                .partial_cmp(&entries[a].cpu_percent)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| {
                    entries[b]
                        .effective_mem_kib()
                        .cmp(&entries[a].effective_mem_kib())
                })
        });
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
            for item in dir.flatten() {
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
                let Some((uid, rss_kib)) =
                    read_proc_status_with_buf(&scratch_path, &mut status_buf)
                else {
                    continue;
                };

                next_ticks.insert(pid, (start_ticks, proc_ticks));
                let cpu_percent = if dt_secs >= 0.02
                    && let Some(&(prev_start, prev_t)) = self.prev_proc_ticks.get(&pid)
                    && prev_start == start_ticks
                    && proc_ticks >= prev_t
                {
                    let delta_cpu_secs = ((proc_ticks - prev_t) as f64) / self.clk_tck;
                    ((delta_cpu_secs / dt_secs) * 100.0) as f32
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
                let cgroup_path = read_proc_cgroup_with_buf(&scratch_path, &mut cgroup_buf);

                let owned = uid == current_uid;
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

                entries.push(ProcessEntry {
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
                });
            }
        }

        self.prev_proc_ticks = next_ticks;
        self.prev_sampled_at = Some(now);
        entries
    }
}

fn read_proc_stat_with_buf(
    stat_path: &Path,
    buf: &mut String,
) -> Option<(String, i32, u64, u64)> {
    use std::io::Read;

    buf.clear();
    fs::File::open(stat_path).ok()?.read_to_string(buf).ok()?;
    parse_proc_stat_fields(buf)
}

fn parse_proc_stat_fields(raw: &str) -> Option<(String, i32, u64, u64)> {
    let open = raw.find('(')?;
    let (comm_and_before, after_paren) = raw.rsplit_once(") ")?;
    let comm = comm_and_before[open + 1..].to_string();
    let mut fields = after_paren.split_whitespace();
    // Fields after `) `: 0=state (#3), 1=ppid (#4), ..., 11=utime (#14), 12=stime (#15), ..., 19=starttime (#22)
    let ppid: i32 = fields.nth(1)?.parse().ok()?;
    let utime: u64 = fields.nth(9)?.parse().ok()?;
    let stime: u64 = fields.next()?.parse().ok()?;
    let starttime: u64 = fields.nth(6)?.parse().ok()?;
    Some((comm, ppid, utime.saturating_add(stime), starttime))
}

fn read_proc_cgroup_with_buf(cgroup_path: &Path, buf: &mut String) -> String {
    use std::io::Read;

    buf.clear();
    let Ok(file) = fs::File::open(cgroup_path) else {
        return String::new();
    };
    if file.take(2048).read_to_string(buf).is_err() {
        return String::new();
    }
    crate::process_ctrl::parse_proc_cgroup_path(buf)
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

fn read_proc_status_with_buf(status_path: &Path, buf: &mut String) -> Option<(u32, u64)> {
    use std::io::Read;

    buf.clear();
    fs::File::open(status_path).ok()?.read_to_string(buf).ok()?;
    let mut uid = None;
    let mut rss_kib = 0_u64;
    let mut saw_rss = false;
    for line in buf.lines() {
        if let Some(rest) = line.strip_prefix("Uid:") {
            uid = rest.split_whitespace().next()?.parse::<u32>().ok();
        } else if let Some(rest) = line.strip_prefix("VmRSS:") {
            rss_kib = rest
                .split_whitespace()
                .next()
                .and_then(|s| s.parse::<u64>().ok())
                .unwrap_or(0);
            saw_rss = true;
        }
        if uid.is_some() && saw_rss {
            break;
        }
    }
    Some((uid?, rss_kib))
}

fn read_proc_status_uid_and_rss(proc_dir: &Path) -> Option<(u32, u64)> {
    let mut buf = String::with_capacity(1024);
    read_proc_status_with_buf(&proc_dir.join("status"), &mut buf)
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
        .map(|s| String::from_utf8_lossy(s).into_owned())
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

/// Safely send `SIGTERM` or `SIGKILL` to `pid` ONLY if `pid > 1`, `pid != self`, and owned by the current UID.
pub fn terminate_user_process(pid: i32, force_sigkill: bool) -> Result<(), SystemOpsError> {
    if pid <= 1 || (pid as u32) == std::process::id() {
        return Err(SystemOpsError::PermissionDenied(format!(
            "refusing to signal protected PID {pid}"
        )));
    }
    let proc_dir = PathBuf::from(format!("/proc/{pid}"));
    let Some((target_uid, _)) = read_proc_status_uid_and_rss(&proc_dir) else {
        return Err(SystemOpsError::Validation(format!(
            "process {pid} no longer exists"
        )));
    };
    // SAFETY: `getuid()` is thread-safe and infallible.
    let current_uid = unsafe { libc::getuid() };
    if target_uid != current_uid {
        return Err(SystemOpsError::PermissionDenied(format!(
            "process {pid} belongs to UID {target_uid}, not current UID {current_uid}"
        )));
    }

    let sig = if force_sigkill {
        libc::SIGKILL
    } else {
        libc::SIGTERM
    };
    // SAFETY: Verified `pid > 1`, `pid != self`, and owned by `current_uid`.
    let rc = unsafe { libc::kill(pid, sig) };
    if rc < 0 {
        return Err(SystemOpsError::Io(std::io::Error::last_os_error()));
    }
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct GpuPrefJsonRecord {
    mode: String,
    #[serde(default)]
    updated_at_ms: u64,
}

/// Load per-app GPU routing preferences (`dGPU` vs `iGPU` vs `Auto`) from `gpu_app_prefs.json`.
pub fn load_gpu_app_routing_prefs(state_dir: &Path) -> HashMap<String, GpuLaunchMode> {
    let path = state_dir.join("gpu_app_prefs.json");
    let Ok(bytes) = fs::read(path) else {
        return HashMap::new();
    };
    let Ok(raw) = serde_json::from_slice::<HashMap<String, Value>>(&bytes) else {
        return HashMap::new();
    };
    let mut map = HashMap::new();
    for (desktop_id, val) in raw {
        let mode_str = val
            .get("mode")
            .and_then(Value::as_str)
            .or_else(|| val.as_str())
            .unwrap_or("auto");
        map.insert(desktop_id, GpuLaunchMode::from_legacy_str(mode_str));
    }
    map
}

/// Update or remove a per-application GPU routing rule in `gpu_app_prefs.json`.
pub fn set_gpu_app_routing_pref(
    state_dir: &Path,
    desktop_id: &str,
    mode: GpuLaunchMode,
) -> Result<(), SystemOpsError> {
    let mut current = load_gpu_app_routing_prefs(state_dir);
    if mode == GpuLaunchMode::Auto {
        current.remove(desktop_id);
    } else {
        current.insert(desktop_id.to_string(), mode);
    }

    let now_ms = current_unix_ms();
    let mut serialized: HashMap<String, GpuPrefJsonRecord> = HashMap::new();
    for (k, m) in current {
        let slug = match m {
            GpuLaunchMode::Dgpu => "dgpu",
            GpuLaunchMode::Igpu => "igpu",
            GpuLaunchMode::Auto => "auto",
        };
        serialized.insert(
            k,
            GpuPrefJsonRecord {
                mode: slug.to_string(),
                updated_at_ms: now_ms,
            },
        );
    }
    let mut bytes = serde_json::to_vec_pretty(&serialized)?;
    bytes.push(b'\n');
    atomic_write_file(&state_dir.join("gpu_app_prefs.json"), &bytes, 0o600)?;
    Ok(())
}

/// Classification of a Linux logical CPU thread in hybrid and/or SMT architectures.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CpuCoreClass {
    /// Primary hardware thread on a Performance core (or primary physical core on homogeneous CPUs).
    Performance,
    /// Primary hardware thread on an Efficiency / Low-Power Efficiency core.
    Efficiency,
    /// Secondary Hyper-Threading / SMT sibling thread (`cpu_id != min(thread_siblings_list)`).
    HyperThread,
}

/// Metadata for a single logical Linux CPU thread discovered from sysfs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LogicalCpuInfo {
    pub cpu_id: u32,
    pub physical_core_id: u32,
    pub sibling_primary_cpu: u32,
    pub class: CpuCoreClass,
    pub parent_is_efficiency: bool,
    pub max_freq_khz: Option<u32>,
    pub online: bool,
}

/// Complete host CPU topology categorized into P-Cores, E-Cores, and Hyper-Threading (SMT) threads.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CpuTopologyInfo {
    pub model_name: String,
    pub cpus: Vec<LogicalCpuInfo>,
    pub p_core_ids: Vec<u32>,
    pub e_core_ids: Vec<u32>,
    pub ht_thread_ids: Vec<u32>,
    pub all_online_ids: Vec<u32>,
    pub is_hybrid: bool,
    pub has_smt: bool,
}

impl CpuTopologyInfo {
    /// All online primary physical threads (P-Cores + E-Cores, excluding SMT/HT siblings).
    pub fn physical_core_ids(&self) -> Vec<u32> {
        let mut ids: Vec<u32> = self
            .p_core_ids
            .iter()
            .chain(self.e_core_ids.iter())
            .copied()
            .collect();
        ids.sort_unstable();
        ids.dedup();
        ids
    }

    /// All online P-Core primary threads plus any Hyper-Threading siblings belonging to P-Cores.
    pub fn p_cores_with_ht_ids(&self) -> Vec<u32> {
        let mut ids: Vec<u32> = self
            .cpus
            .iter()
            .filter(|c| {
                c.online
                    && (c.class == CpuCoreClass::Performance
                        || (c.class == CpuCoreClass::HyperThread && !c.parent_is_efficiency))
            })
            .map(|c| c.cpu_id)
            .collect();
        ids.sort_unstable();
        ids.dedup();
        ids
    }
}

/// Parse a Linux kernel cpulist string (e.g. `"0-7,12,14-15"`) into sorted unique CPU IDs.
pub fn parse_linux_cpulist(spec: &str) -> Vec<u32> {
    let mut out = Vec::new();
    for part in spec.trim().split(',') {
        let p = part.trim();
        if p.is_empty() {
            continue;
        }
        if let Some((a, b)) = p.split_once('-') {
            if let (Ok(start), Ok(end)) = (a.trim().parse::<u32>(), b.trim().parse::<u32>())
                && start <= end
                && end.saturating_sub(start) <= 4096
            {
                for id in start..=end {
                    out.push(id);
                }
            }
        } else if let Ok(single) = p.parse::<u32>() {
            out.push(single);
        }
    }
    out.sort_unstable();
    out.dedup();
    out
}

/// Format CPU IDs into compact Linux cpulist notation (e.g. `&[0,1,2,3,8,9]` -> `"0-3,8-9"`).
pub fn format_linux_cpulist(cpus: &[u32]) -> String {
    if cpus.is_empty() {
        return String::new();
    }
    let mut sorted = cpus.to_vec();
    sorted.sort_unstable();
    sorted.dedup();

    let mut ranges: Vec<String> = Vec::new();
    let mut start = sorted[0];
    let mut prev = sorted[0];
    for &id in &sorted[1..] {
        if id == prev.saturating_add(1) {
            prev = id;
        } else {
            if start == prev {
                ranges.push(start.to_string());
            } else {
                ranges.push(format!("{start}-{prev}"));
            }
            start = id;
            prev = id;
        }
    }
    if start == prev {
        ranges.push(start.to_string());
    } else {
        ranges.push(format!("{start}-{prev}"));
    }
    ranges.join(",")
}

/// Raw sysfs snapshot for one logical CPU passed to [`classify_cpu_topology_entries`].
#[derive(Debug, Clone)]
pub struct RawCpuTopologySample {
    pub cpu_id: u32,
    pub physical_core_id: u32,
    pub thread_siblings: Vec<u32>,
    pub max_freq_khz: Option<u32>,
    pub online: bool,
}

/// Pure deterministic classifier turning raw sysfs CPU samples + optional Intel hybrid PMU masks
/// (`cpu_core/cpus` & `cpu_atom/cpus`) into a [`CpuTopologyInfo`].
pub fn classify_cpu_topology_entries(
    model_name: String,
    mut samples: Vec<RawCpuTopologySample>,
    pmu_p_cpus: &[u32],
    pmu_e_cpus: &[u32],
) -> CpuTopologyInfo {
    samples.sort_unstable_by_key(|s| s.cpu_id);

    let pmu_p_set: HashSet<u32> = pmu_p_cpus.iter().copied().collect();
    let pmu_e_set: HashSet<u32> = pmu_e_cpus.iter().copied().collect();
    let has_pmu_hybrid = !pmu_p_set.is_empty() && !pmu_e_set.is_empty();

    // Fallback hybrid detection via max frequency spread (>= 200 MHz) when hybrid PMU sysfs is absent
    let freq_cutoff_khz: Option<u32> = if !has_pmu_hybrid {
        let freqs: Vec<u32> = samples
            .iter()
            .filter(|s| s.online)
            .filter_map(|s| s.max_freq_khz)
            .collect();
        match (freqs.iter().copied().max(), freqs.iter().copied().min()) {
            (Some(hi), Some(lo)) if hi.saturating_sub(lo) >= 200_000 => Some(hi.saturating_sub(150_000)),
            _ => None,
        }
    } else {
        None
    };

    let mut cpus = Vec::with_capacity(samples.len());
    let mut p_core_ids = Vec::new();
    let mut e_core_ids = Vec::new();
    let mut ht_thread_ids = Vec::new();
    let mut all_online_ids = Vec::new();

    for s in samples {
        let mut sibs = s.thread_siblings;
        if sibs.is_empty() {
            sibs.push(s.cpu_id);
        } else {
            sibs.sort_unstable();
            sibs.dedup();
        }
        let primary_sib = sibs[0];
        let is_smt_sibling = sibs.len() >= 2 && s.cpu_id != primary_sib;

        let is_eff = if has_pmu_hybrid {
            pmu_e_set.contains(&s.cpu_id)
                || (is_smt_sibling && pmu_e_set.contains(&primary_sib))
        } else if !pmu_e_set.is_empty() {
            pmu_e_set.contains(&s.cpu_id)
        } else if let Some(cutoff) = freq_cutoff_khz {
            s.max_freq_khz.is_some_and(|f| f < cutoff)
        } else {
            false
        };

        let class = if is_smt_sibling {
            CpuCoreClass::HyperThread
        } else if is_eff {
            CpuCoreClass::Efficiency
        } else {
            CpuCoreClass::Performance
        };

        if s.online {
            all_online_ids.push(s.cpu_id);
            match class {
                CpuCoreClass::Performance => p_core_ids.push(s.cpu_id),
                CpuCoreClass::Efficiency => e_core_ids.push(s.cpu_id),
                CpuCoreClass::HyperThread => ht_thread_ids.push(s.cpu_id),
            }
        }

        cpus.push(LogicalCpuInfo {
            cpu_id: s.cpu_id,
            physical_core_id: s.physical_core_id,
            sibling_primary_cpu: primary_sib,
            class,
            parent_is_efficiency: is_eff,
            max_freq_khz: s.max_freq_khz,
            online: s.online,
        });
    }

    let is_hybrid = !p_core_ids.is_empty() && !e_core_ids.is_empty();
    let has_smt = !ht_thread_ids.is_empty();

    CpuTopologyInfo {
        model_name,
        cpus,
        p_core_ids,
        e_core_ids,
        ht_thread_ids,
        all_online_ids,
        is_hybrid,
        has_smt,
    }
}

/// Zero-spawn Linux sysfs detector for host CPU P-Cores, E-Cores, and Hyper-Threading (SMT) threads.
pub fn detect_cpu_topology() -> CpuTopologyInfo {
    let model_name = fs::read_to_string("/proc/cpuinfo")
        .ok()
        .and_then(|raw| {
            raw.lines().find_map(|line| {
                let (k, v) = line.split_once(':')?;
                if k.trim().eq_ignore_ascii_case("model name") {
                    let val = v.trim();
                    (!val.is_empty()).then(|| val.to_string())
                } else {
                    None
                }
            })
        })
        .unwrap_or_else(|| "Linux CPU".to_string());

    let pmu_p = fs::read_to_string("/sys/devices/cpu_core/cpus")
        .map(|s| parse_linux_cpulist(&s))
        .unwrap_or_default();
    let mut pmu_e = fs::read_to_string("/sys/devices/cpu_atom/cpus")
        .map(|s| parse_linux_cpulist(&s))
        .unwrap_or_default();
    if let Ok(lp) = fs::read_to_string("/sys/devices/cpu_lowpower/cpus") {
        pmu_e.extend(parse_linux_cpulist(&lp));
        pmu_e.sort_unstable();
        pmu_e.dedup();
    }

    let mut samples = Vec::new();
    if let Ok(entries) = fs::read_dir("/sys/devices/system/cpu") {
        for entry in entries.flatten() {
            let name = entry.file_name();
            let Some(name_str) = name.to_str() else {
                continue;
            };
            let Some(id_str) = name_str.strip_prefix("cpu") else {
                continue;
            };
            if id_str.is_empty() || !id_str.bytes().all(|b| b.is_ascii_digit()) {
                continue;
            }
            let Ok(cpu_id) = id_str.parse::<u32>() else {
                continue;
            };
            let dir = entry.path();
            let online = fs::read_to_string(dir.join("online"))
                .map(|s| s.trim() != "0")
                .unwrap_or(true);
            let physical_core_id = fs::read_to_string(dir.join("topology/core_id"))
                .ok()
                .and_then(|s| s.trim().parse::<u32>().ok())
                .unwrap_or(cpu_id);
            let thread_siblings = fs::read_to_string(dir.join("topology/thread_siblings_list"))
                .or_else(|_| fs::read_to_string(dir.join("topology/core_cpus_list")))
                .map(|s| parse_linux_cpulist(&s))
                .unwrap_or_else(|_| vec![cpu_id]);
            let max_freq_khz = fs::read_to_string(dir.join("cpufreq/cpuinfo_max_freq"))
                .ok()
                .and_then(|s| s.trim().parse::<u32>().ok());

            samples.push(RawCpuTopologySample {
                cpu_id,
                physical_core_id,
                thread_siblings,
                max_freq_khz,
                online,
            });
        }
    }

    classify_cpu_topology_entries(model_name, samples, &pmu_p, &pmu_e)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct CpuAffinityJsonRecord {
    cpus: Vec<u32>,
    updated_at_ms: u64,
}

/// Load per-application CPU core affinity rules (`desktop_id -> sorted logical CPU IDs`)
/// from `cpu_affinity_prefs.json`.
pub fn load_cpu_affinity_prefs(state_dir: &Path) -> HashMap<String, Vec<u32>> {
    let path = state_dir.join("cpu_affinity_prefs.json");
    let Ok(bytes) = fs::read(path) else {
        return HashMap::new();
    };
    let Ok(raw) = serde_json::from_slice::<HashMap<String, CpuAffinityJsonRecord>>(&bytes) else {
        return HashMap::new();
    };
    let mut map = HashMap::with_capacity(raw.len());
    for (desktop_id, rec) in raw {
        let mut cpus = rec.cpus;
        cpus.sort_unstable();
        cpus.dedup();
        if !cpus.is_empty() {
            map.insert(desktop_id, cpus);
        }
    }
    map
}

/// Update or remove (`cpus = None` or empty) a per-application CPU core binding rule
/// in `cpu_affinity_prefs.json`.
pub fn set_cpu_affinity_pref(
    state_dir: &Path,
    desktop_id: &str,
    cpus: Option<&[u32]>,
) -> Result<(), SystemOpsError> {
    let mut current = load_cpu_affinity_prefs(state_dir);
    match cpus {
        Some(list) if !list.is_empty() => {
            let mut clean = list.to_vec();
            clean.sort_unstable();
            clean.dedup();
            if clean.iter().any(|&id| (id as usize) >= libc::CPU_SETSIZE as usize) {
                return Err(SystemOpsError::Validation(
                    "CPU ID exceeds libc::CPU_SETSIZE".into(),
                ));
            }
            current.insert(desktop_id.to_string(), clean);
        }
        _ => {
            current.remove(desktop_id);
        }
    }

    let now_ms = current_unix_ms();
    let mut serialized: HashMap<String, CpuAffinityJsonRecord> = HashMap::with_capacity(current.len());
    for (k, v) in current {
        serialized.insert(
            k,
            CpuAffinityJsonRecord {
                cpus: v,
                updated_at_ms: now_ms,
            },
        );
    }
    let mut bytes = serde_json::to_vec_pretty(&serialized)?;
    bytes.push(b'\n');
    atomic_write_file(&state_dir.join("cpu_affinity_prefs.json"), &bytes, 0o600)?;
    Ok(())
}

/// Build a validated `libc::cpu_set_t` bitmask from logical CPU IDs.
pub fn build_libc_cpu_set(cpus: &[u32]) -> Result<libc::cpu_set_t, SystemOpsError> {
    if cpus.is_empty() {
        return Err(SystemOpsError::Validation(
            "CPU affinity mask must include at least one CPU".into(),
        ));
    }
    // SAFETY: `cpu_set_t` is a plain bitfield struct zero-initialized by `CPU_ZERO`.
    let mut mask: libc::cpu_set_t = unsafe { std::mem::zeroed() };
    unsafe { libc::CPU_ZERO(&mut mask) };
    let mut added = 0_usize;
    for &id in cpus {
        if (id as usize) < libc::CPU_SETSIZE as usize {
            unsafe { libc::CPU_SET(id as usize, &mut mask) };
            added += 1;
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
    let status = fs::read_to_string(format!("/proc/{pid}/status")).ok()?;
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
        for e in entries.flatten() {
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
        let rc = unsafe {
            libc::sched_setaffinity(tid, std::mem::size_of::<libc::cpu_set_t>(), &mask)
        };
        if rc == 0 {
            updated += 1;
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
            procs_ok += 1;
            threads_ok += t_cnt;
        }
    }
    (procs_ok, threads_ok)
}

/// Return `true` if `desktop_id` is the top-level Waydroid container entry (`Waydroid.desktop`).
pub fn is_waydroid_container_desktop_id(desktop_id: &str) -> bool {
    desktop_id.trim().eq_ignore_ascii_case("waydroid.desktop")
}

/// If `desktop_id` is a Waydroid-exported Android sub-app (`waydroid.<android.pkg>.desktop`),
/// return its lowercase Android package identifier (e.g. `"com.bilibili.azurlane"`).
pub fn waydroid_subapp_android_package(desktop_id: &str) -> Option<String> {
    let stem = desktop_id
        .trim()
        .strip_suffix(".desktop")
        .unwrap_or(desktop_id.trim())
        .to_ascii_lowercase();
    let rest = stem.strip_prefix("waydroid.")?;
    (!rest.is_empty()).then(|| rest.to_string())
}

/// Pure helper updating `lxc.cgroup2.cpuset.cpus` inside a Waydroid LXC config string.
pub fn update_waydroid_lxc_cpuset_text(existing: &str, cpulist: &str) -> String {
    let mut lines: Vec<&str> = existing
        .lines()
        .filter(|line| {
            let trimmed = line.trim();
            if let Some(rest) = trimmed.strip_prefix("lxc.cgroup2.cpuset.cpus") {
                !rest.trim_start().starts_with('=')
            } else {
                true
            }
        })
        .collect();
    while lines.last().is_some_and(|l| l.trim().is_empty()) {
        lines.pop();
    }
    let mut out = lines.join("\n");
    if !out.is_empty() {
        out.push('\n');
    }
    let clean = cpulist.trim();
    if !clean.is_empty() {
        out.push_str(&format!("lxc.cgroup2.cpuset.cpus = {clean}\n"));
    }
    out
}

/// Kernel-verified outcome of updating Waydroid LXC container cgroup v2 `cpuset.cpus`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WaydroidAffinityOutcome {
    pub effective_cpuset: Option<String>,
    pub container_procs: usize,
    pub lxc_config_updated: bool,
}

/// Read the active kernel-enforced `cpuset.cpus.effective` of the running Waydroid container (if active).
pub fn read_waydroid_effective_cpuset() -> Option<String> {
    fs::read_to_string("/sys/fs/cgroup/lxc.payload.waydroid/cpuset.cpus.effective")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

fn validate_strict_cpulist(cpus: Option<&[u32]>) -> Result<String, SystemOpsError> {
    let Some(list) = cpus.filter(|v| !v.is_empty()) else {
        return Ok(String::new());
    };
    if list.iter().any(|&id| (id as usize) >= libc::CPU_SETSIZE as usize) {
        return Err(SystemOpsError::Validation(
            "CPU ID exceeds libc::CPU_SETSIZE".into(),
        ));
    }
    let formatted = format_linux_cpulist(list);
    if !formatted
        .chars()
        .all(|c| c.is_ascii_digit() || matches!(c, ',' | '-'))
    {
        return Err(SystemOpsError::Validation(format!(
            "invalid cpulist string: {formatted}"
        )));
    }
    Ok(formatted)
}

const WAYDROID_CPUSET_PKEXEC_SCRIPT: &str = r#"
cpulist="$1"
for cg in /sys/fs/cgroup/lxc.payload.waydroid /sys/fs/cgroup/lxc.monitor.waydroid; do
    if [ -w "$cg/cpuset.cpus" ]; then
        printf '%s\n' "$cpulist" > "$cg/cpuset.cpus"
    fi
done
if [ -z "$cpulist" ]; then
    all_cpus="$(cat /sys/devices/system/cpu/online 2>/dev/null || true)"
    if [ -n "$all_cpus" ] && [ -r /sys/fs/cgroup/lxc.payload.waydroid/cgroup.procs ] && command -v taskset >/dev/null 2>&1; then
        while IFS= read -r p; do
            [ -n "$p" ] && taskset -apc "$all_cpus" "$p" >/dev/null 2>&1 || true
        done < /sys/fs/cgroup/lxc.payload.waydroid/cgroup.procs
    fi
fi
lxc_cfg="/var/lib/waydroid/lxc/waydroid/config"
if [ -f "$lxc_cfg" ] && [ ! -L "$lxc_cfg" ]; then
    mode=$(stat -c %a "$lxc_cfg" 2>/dev/null || printf '0644')
    tmp=$(mktemp "${lxc_cfg}.niridesk-tmp.XXXXXX")
    trap 'rm -f "$tmp"' EXIT
    grep -v -E '^[[:space:]]*lxc\.cgroup2\.cpuset\.cpus[[:space:]]*=' "$lxc_cfg" > "$tmp" || true
    if [ -n "$cpulist" ]; then
        printf 'lxc.cgroup2.cpuset.cpus = %s\n' "$cpulist" >> "$tmp"
    fi
    chmod "$mode" "$tmp"
    mv -f "$tmp" "$lxc_cfg"
fi
if command -v systemctl >/dev/null 2>&1 && systemctl list-unit-files waydroid-container.service >/dev/null 2>&1; then
    systemctl set-property waydroid-container.service "AllowedCPUs=$cpulist" 2>/dev/null || true
fi
"#;

/// Apply CPU core affinity to the ENTIRE Waydroid LXC container via Polkit (`pkexec`):
/// 1. Live-writes `/sys/fs/cgroup/lxc.{payload,monitor}.waydroid/cpuset.cpus` so every running
///    container daemon (`zygote64`, `system_server`, `surfaceflinger`, `composer`) and every
///    Android app inside Waydroid moves immediately onto the target cores (and all future
///    Android apps forked by `zygote` inherit the exact same cpuset!).
/// 2. Persists `lxc.cgroup2.cpuset.cpus = <cpulist>` in `/var/lib/waydroid/lxc/waydroid/config`
///    and updates `waydroid-container.service` `AllowedCPUs=` so the binding survives restarts/reboots.
pub fn apply_waydroid_container_cpu_affinity(
    cpus: Option<&[u32]>,
) -> Result<WaydroidAffinityOutcome, SystemOpsError> {
    if !command_in_path("pkexec") {
        return Err(SystemOpsError::CommandFailed(
            "pkexec is not installed for privileged Waydroid cgroup cpuset update".into(),
        ));
    }
    let cpulist = validate_strict_cpulist(cpus)?;
    let args = vec![
        "/usr/bin/sh".to_string(),
        "-euc".to_string(),
        WAYDROID_CPUSET_PKEXEC_SCRIPT.to_string(),
        "niridesk-waydroid-cpuset".to_string(),
        cpulist,
    ];
    crate::polkit::run_pkexec_strict_sync(
        &args,
        Duration::from_secs(60),
        "Waydroid cgroup cpuset update",
    )
    .map_err(|err| match err {
        crate::polkit::PkexecError::NotFound => SystemOpsError::CommandFailed(
            "pkexec is not installed for privileged Waydroid cgroup cpuset update".into(),
        ),
        crate::polkit::PkexecError::Dismissed => {
            SystemOpsError::PermissionDenied("Polkit authentication cancelled".into())
        }
        crate::polkit::PkexecError::AuthOrExecFailed(msg) => {
            SystemOpsError::PermissionDenied(msg)
        }
        other => SystemOpsError::CommandFailed(other.to_string()),
    })?;

    let effective_cpuset = read_waydroid_effective_cpuset();
    let container_procs = fs::read_to_string("/sys/fs/cgroup/lxc.payload.waydroid/cgroup.procs")
        .map(|raw| raw.lines().filter(|l| !l.trim().is_empty()).count())
        .unwrap_or(0);
    let lxc_config_updated = Path::new("/var/lib/waydroid/lxc/waydroid/config").is_file();

    Ok(WaydroidAffinityOutcome {
        effective_cpuset,
        container_procs,
        lxc_config_updated,
    })
}

const PRIVILEGED_PIDS_TASKSET_SCRIPT: &str = r#"
cpulist="$1"
shift
ok=0
for p in "$@"; do
    if taskset -apc "$cpulist" "$p" >/dev/null 2>&1; then
        ok=$((ok + 1))
    fi
done
printf '%d\n' "$ok"
"#;

/// Apply CPU affinity via Polkit (`pkexec` + `taskset -apc`) to running processes belonging to
/// another UID or holding elevated capabilities (e.g. an individual Android app inside Waydroid).
pub fn apply_privileged_pids_cpu_affinity(
    pids: &[i32],
    cpus: &[u32],
) -> Result<usize, SystemOpsError> {
    let clean_pids: Vec<String> = pids
        .iter()
        .copied()
        .filter(|&p| p > 1)
        .map(|p| p.to_string())
        .collect();
    if clean_pids.is_empty() {
        return Ok(0);
    }
    if !command_in_path("pkexec") || !command_in_path("taskset") {
        return Err(SystemOpsError::CommandFailed(
            "pkexec or taskset is unavailable for privileged PID pinning".into(),
        ));
    }
    let cpulist = validate_strict_cpulist(Some(cpus))?;
    if cpulist.is_empty() {
        return Err(SystemOpsError::Validation("empty CPU list".into()));
    }

    let mut args = vec![
        "/usr/bin/sh".to_string(),
        "-euc".to_string(),
        PRIVILEGED_PIDS_TASKSET_SCRIPT.to_string(),
        "niridesk-pin-pids".to_string(),
        cpulist,
    ];
    args.extend(clean_pids);
    let output = crate::polkit::run_pkexec_strict_sync(
        &args,
        Duration::from_secs(60),
        "privileged PID pinning",
    )
    .map_err(|err| match err {
        crate::polkit::PkexecError::NotFound => SystemOpsError::CommandFailed(
            "pkexec or taskset is unavailable for privileged PID pinning".into(),
        ),
        crate::polkit::PkexecError::Dismissed => {
            SystemOpsError::PermissionDenied("Polkit authentication cancelled".into())
        }
        crate::polkit::PkexecError::AuthOrExecFailed(msg) => {
            SystemOpsError::PermissionDenied(msg)
        }
        other => SystemOpsError::CommandFailed(other.to_string()),
    })?;
    let count = String::from_utf8_lossy(&output.stdout)
        .trim()
        .parse::<usize>()
        .unwrap_or(0);
    Ok(count)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GamingSchedulerStatus {
    pub scx_kernel_supported: bool,
    pub scx_state: String,
    pub scx_active_ops: Option<String>,
    pub scx_scheds_installed: bool,
    pub gamemoded_installed: bool,
    pub gamemoded_active: bool,
}

/// Probe Linux `sched_ext` (`scx-scheds`) and Feral `gamemoded` status without privilege escalation.
pub async fn probe_scx_and_gamemode() -> GamingSchedulerStatus {
    let scx_state_path = Path::new("/sys/kernel/sched_ext/state");
    let scx_kernel_supported = scx_state_path.exists();
    let scx_state = fs::read_to_string(scx_state_path)
        .map(|s| s.trim().to_string())
        .unwrap_or_else(|_| "unavailable".to_string());
    let scx_active_ops = fs::read_to_string("/sys/kernel/sched_ext/root/ops")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    let scx_scheds_installed =
        command_in_path("scx_lavd") || command_in_path("scx_bpfland") || command_in_path("scx_rusty");
    let gamemoded_installed = command_in_path("gamemoded");
    let gamemoded_active = if gamemoded_installed && command_in_path("systemctl") {
        systemctl_is_active("gamemoded.service", true).await
    } else {
        false
    };

    GamingSchedulerStatus {
        scx_kernel_supported,
        scx_state,
        scx_active_ops,
        scx_scheds_installed,
        gamemoded_installed,
        gamemoded_active,
    }
}

/// Four curated MangoHud overlay display styles (`~/.config/MangoHud/MangoHud.conf`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MangoHudPreset {
    /// Minimal: FPS counter only with transparent background and crisp text outline.
    Minimal,
    /// Horizontal: compact single-row bar showing core FPS/frametime/GPU/CPU/VRAM/RAM metrics.
    #[default]
    Horizontal,
    /// Detailed: vertical gaming telemetry panel with 1% lows, frametime graph, temps, clocks, power, driver & Wine/GameMode info.
    Detailed,
    /// Full: complete diagnostic HUD with MangoHud `full`, per-core bars, histogram, process memory, disk IO, network, clock & version.
    Full,
}

impl MangoHudPreset {
    pub const ALL: [Self; 4] = [Self::Minimal, Self::Horizontal, Self::Detailed, Self::Full];

    pub const fn as_slug(self) -> &'static str {
        match self {
            Self::Minimal => "minimal",
            Self::Horizontal => "horizontal",
            Self::Detailed => "detailed",
            Self::Full => "full",
        }
    }

    pub fn from_slug(slug: &str) -> Option<Self> {
        match slug.trim().to_ascii_lowercase().as_str() {
            "minimal" | "fps" | "fps_only" => Some(Self::Minimal),
            "horizontal" | "bar" | "basic" => Some(Self::Horizontal),
            "detailed" | "extended" => Some(Self::Detailed),
            "full" | "all" | "complete" => Some(Self::Full),
            _ => None,
        }
    }
}

/// Screen corner placement for MangoHud (`position=` directive).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum MangoHudPosition {
    #[default]
    TopLeft,
    TopRight,
    BottomLeft,
    BottomRight,
}

impl MangoHudPosition {
    pub const ALL: [Self; 4] = [
        Self::TopLeft,
        Self::TopRight,
        Self::BottomLeft,
        Self::BottomRight,
    ];

    pub const fn as_conf_value(self) -> &'static str {
        match self {
            Self::TopLeft => "top-left",
            Self::TopRight => "top-right",
            Self::BottomLeft => "bottom-left",
            Self::BottomRight => "bottom-right",
        }
    }

    pub fn from_conf_value(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "top-left" => Some(Self::TopLeft),
            "top-right" => Some(Self::TopRight),
            "bottom-left" => Some(Self::BottomLeft),
            "bottom-right" => Some(Self::BottomRight),
            _ => None,
        }
    }
}

/// Current read-only probe snapshot of user MangoHud installation and active preset.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MangoHudStatus {
    pub installed: bool,
    pub config_path: PathBuf,
    pub config_exists: bool,
    pub active_preset: MangoHudPreset,
    pub position: MangoHudPosition,
    pub pci_dev: Option<String>,
}

/// Resolve the standard XDG MangoHud config file (`$XDG_CONFIG_HOME/MangoHud/MangoHud.conf`).
pub fn default_mangohud_config_path() -> PathBuf {
    if let Some(cfg_home) = env::var_os("XDG_CONFIG_HOME").filter(|v| !v.is_empty()) {
        PathBuf::from(cfg_home).join("MangoHud/MangoHud.conf")
    } else if let Some(home) = env::var_os("HOME").filter(|v| !v.is_empty()) {
        PathBuf::from(home).join(".config/MangoHud/MangoHud.conf")
    } else {
        PathBuf::from(".config/MangoHud/MangoHud.conf")
    }
}

/// Parse active preset, HUD corner position, and `pci_dev=` from an existing `MangoHud.conf`.
pub fn parse_mangohud_config(raw: &str) -> (MangoHudPreset, MangoHudPosition, Option<String>) {
    let mut header_preset: Option<MangoHudPreset> = None;
    let mut position = MangoHudPosition::TopLeft;
    let mut pci_dev: Option<String> = None;

    let mut has_fps_only = false;
    let mut has_horizontal = false;
    let mut has_full = false;
    let mut has_core_load = false;
    let mut has_io = false;
    let mut has_detailed_markers = false;

    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if trimmed.starts_with('#') {
            if header_preset.is_none()
                && let Some(idx) = trimmed.find("preset=")
            {
                let rest = &trimmed[idx + "preset=".len()..];
                let slug = rest
                    .split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
                    .next()
                    .unwrap_or("");
                header_preset = MangoHudPreset::from_slug(slug);
            }
            continue;
        }

        let (key_raw, val_opt) = match trimmed.split_once('=') {
            Some((k, v)) => (k.trim(), Some(v.trim())),
            None => (trimmed, None),
        };
        let key = key_raw.to_ascii_lowercase();
        let enabled = val_opt.is_none_or(|v| v != "0" && !v.eq_ignore_ascii_case("false"));

        match key.as_str() {
            "position" => {
                if let Some(v) = val_opt
                    && let Some(pos) = MangoHudPosition::from_conf_value(v)
                {
                    position = pos;
                }
            }
            "pci_dev" => {
                if let Some(v) = val_opt
                    && !v.is_empty()
                {
                    pci_dev = Some(v.to_string());
                }
            }
            "fps_only" if enabled => has_fps_only = true,
            "horizontal" if enabled => has_horizontal = true,
            "full" if enabled => has_full = true,
            "core_load" if enabled => has_core_load = true,
            "io_read" | "io_write" if enabled => has_io = true,
            "frame_timing" | "gpu_name" | "engine_version" | "vulkan_driver" if enabled => {
                has_detailed_markers = true;
            }
            _ => {}
        }
    }

    let preset = header_preset.unwrap_or(if has_fps_only {
        MangoHudPreset::Minimal
    } else if has_horizontal {
        MangoHudPreset::Horizontal
    } else if has_full || (has_core_load && has_io) {
        MangoHudPreset::Full
    } else if has_detailed_markers {
        MangoHudPreset::Detailed
    } else {
        MangoHudPreset::Horizontal
    });

    (preset, position, pci_dev)
}

fn is_preserved_mangohud_override_key(key_lower: &str) -> bool {
    matches!(
        key_lower,
        "fps_limit"
            | "fps_limit_method"
            | "vsync"
            | "gl_vsync"
            | "vulkan_present_mode"
            | "toggle_hud"
            | "toggle_hud_position"
            | "toggle_preset"
            | "toggle_fps_limit"
            | "toggle_logging"
            | "reload_cfg"
            | "upload_log"
            | "reset_fps_metrics"
            | "font_size"
            | "font_scale"
            | "font_file"
            | "font_file_text"
            | "output_folder"
            | "blacklist"
            | "control"
            | "gl_size_query"
            | "gl_bind_framebuffer"
            | "gl_dont_flip"
    )
}

fn extract_preserved_mangohud_overrides(raw: &str) -> Vec<String> {
    let mut kept = Vec::new();
    let mut seen = HashSet::new();
    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let key = trimmed
            .split_once('=')
            .map_or(trimmed, |(k, _)| k)
            .trim()
            .to_ascii_lowercase();
        if is_preserved_mangohud_override_key(&key) && seen.insert(key) {
            kept.push(trimmed.to_string());
        }
    }
    kept
}

/// Render a clean, valid MangoHud 0.8+ configuration string for `preset` and `position`,
/// preserving any non-style timing/hotkey/font user directives found in `existing_raw`.
pub fn render_mangohud_config(
    preset: MangoHudPreset,
    position: MangoHudPosition,
    pci_dev: Option<&str>,
    existing_raw: Option<&str>,
) -> String {
    let mut lines: Vec<String> = Vec::with_capacity(64);
    lines.push(format!(
        "# Managed by NiriDesk Studio (preset={}; Display Style Only — timing left to game/Steam/Lutris)",
        preset.as_slug()
    ));

    let clean_pci = pci_dev
        .map(str::trim)
        .filter(|s| !s.is_empty() && s.chars().all(|c| c.is_ascii_hexdigit() || matches!(c, ':' | '.')));

    match preset {
        MangoHudPreset::Minimal => {
            lines.extend(
                [
                    "legacy_layout=0",
                    "fps_only",
                    "fps",
                    "cpu_stats=0",
                    "gpu_stats=0",
                    "frametime=0",
                    "background_alpha=0",
                    "text_outline",
                ]
                .into_iter()
                .map(str::to_string),
            );
            if let Some(bdf) = clean_pci {
                lines.push(format!("pci_dev={bdf}"));
            }
        }
        MangoHudPreset::Horizontal => {
            lines.extend(
                [
                    "horizontal",
                    "horizontal_stretch=0",
                    "fps",
                    "frametime=1",
                    "gpu_stats",
                    "gpu_temp",
                    "gpu_core_clock",
                    "gpu_power",
                ]
                .into_iter()
                .map(str::to_string),
            );
            if let Some(bdf) = clean_pci {
                lines.push(format!("pci_dev={bdf}"));
            }
            lines.extend(
                [
                    "cpu_stats",
                    "cpu_temp",
                    "vram",
                    "ram",
                    "background_alpha=0",
                    "text_outline",
                ]
                .into_iter()
                .map(str::to_string),
            );
        }
        MangoHudPreset::Detailed => {
            lines.extend(
                [
                    "fps",
                    "fps_metrics=avg,0.01",
                    "frametime",
                    "frame_timing",
                    "gpu_stats",
                    "gpu_temp",
                    "gpu_core_clock",
                    "gpu_mem_clock",
                    "gpu_power",
                    "gpu_fan",
                    "gpu_name",
                ]
                .into_iter()
                .map(str::to_string),
            );
            if let Some(bdf) = clean_pci {
                lines.push(format!("pci_dev={bdf}"));
            }
            lines.extend(
                [
                    "cpu_stats",
                    "cpu_temp",
                    "cpu_power",
                    "cpu_mhz",
                    "vram",
                    "ram",
                    "swap",
                    "throttling_status",
                    "engine_version",
                    "vulkan_driver",
                    "wine",
                    "gamemode",
                    "resolution",
                    "background_alpha=0.45",
                    "round_corners=8",
                    "text_outline",
                ]
                .into_iter()
                .map(str::to_string),
            );
        }
        MangoHudPreset::Full => {
            lines.extend(
                [
                    "full",
                    "fps",
                    "fps_metrics=avg,0.01,0.001",
                    "frametime",
                    "frame_timing",
                    "frame_timing_detailed",
                    "histogram",
                    "gpu_stats",
                    "gpu_temp",
                    "gpu_junction_temp",
                    "gpu_core_clock",
                    "gpu_mem_clock",
                    "gpu_mem_temp",
                    "gpu_power",
                    "gpu_power_limit",
                    "gpu_fan",
                    "gpu_name",
                    "gpu_efficiency",
                ]
                .into_iter()
                .map(str::to_string),
            );
            if let Some(bdf) = clean_pci {
                lines.push(format!("pci_dev={bdf}"));
            }
            lines.extend(
                [
                    "cpu_stats",
                    "cpu_temp",
                    "cpu_power",
                    "cpu_mhz",
                    "cpu_efficiency",
                    "core_load",
                    "core_bars",
                    "core_type",
                    "vram",
                    "ram",
                    "swap",
                    "procmem",
                    "proc_vram",
                    "io_read",
                    "io_write",
                    "network",
                    "throttling_status",
                    "throttling_status_graph",
                    "engine_version",
                    "vulkan_driver",
                    "wine",
                    "winesync",
                    "gamemode",
                    "vkbasalt",
                    "present_mode",
                    "resolution",
                    "display_server",
                    "arch",
                    "time",
                    "version",
                    "background_alpha=0.55",
                    "round_corners=8",
                    "text_outline",
                ]
                .into_iter()
                .map(str::to_string),
            );
        }
    }

    lines.push(format!("position={}", position.as_conf_value()));

    if let Some(existing) = existing_raw {
        let overrides = extract_preserved_mangohud_overrides(existing);
        if !overrides.is_empty() {
            lines.push(String::new());
            lines.push("# Preserved custom user overrides".to_string());
            lines.extend(overrides);
        }
    }

    let mut out = lines.join("\n");
    out.push('\n');
    out
}

/// Probe MangoHud installation and read active preset from a specific config path.
pub fn probe_mangohud_status_at(path: &Path) -> MangoHudStatus {
    let installed = command_in_path("mangohud");
    let raw = fs::read_to_string(path).ok();
    let config_exists = raw.is_some();
    let (active_preset, position, pci_dev) = raw
        .as_deref()
        .map(parse_mangohud_config)
        .unwrap_or((MangoHudPreset::Horizontal, MangoHudPosition::TopLeft, None));

    MangoHudStatus {
        installed,
        config_path: path.to_path_buf(),
        config_exists,
        active_preset,
        position,
        pci_dev,
    }
}

/// Probe MangoHud installation and active preset at `$XDG_CONFIG_HOME/MangoHud/MangoHud.conf`.
pub fn probe_mangohud_status() -> MangoHudStatus {
    probe_mangohud_status_at(&default_mangohud_config_path())
}

/// Atomically apply one of the 4 MangoHud presets and corner position to `path`.
/// Preserves existing `pci_dev=` (or auto-detects primary GPU PCI BDF) and any custom
/// timing/hotkey/font directives.
pub fn apply_mangohud_preset_at(
    path: &Path,
    preset: MangoHudPreset,
    position: MangoHudPosition,
    preferred_pci_dev: Option<&str>,
) -> Result<MangoHudStatus, SystemOpsError> {
    let existing_raw = fs::read_to_string(path).ok();
    let existing_pci = existing_raw
        .as_deref()
        .and_then(|raw| parse_mangohud_config(raw).2);

    let resolved_pci = preferred_pci_dev
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .or(existing_pci)
        .or_else(|| discover_gpus().into_iter().next().map(|g| g.pci_bdf));

    let rendered = render_mangohud_config(
        preset,
        position,
        resolved_pci.as_deref(),
        existing_raw.as_deref(),
    );
    atomic_write_file(path, rendered.as_bytes(), 0o644)?;

    Ok(MangoHudStatus {
        installed: command_in_path("mangohud"),
        config_path: path.to_path_buf(),
        config_exists: true,
        active_preset: preset,
        position,
        pci_dev: resolved_pci,
    })
}

/// Atomically apply a MangoHud preset to `$XDG_CONFIG_HOME/MangoHud/MangoHud.conf`.
pub fn apply_mangohud_preset(
    preset: MangoHudPreset,
    position: MangoHudPosition,
    preferred_pci_dev: Option<&str>,
) -> Result<MangoHudStatus, SystemOpsError> {
    apply_mangohud_preset_at(
        &default_mangohud_config_path(),
        preset,
        position,
        preferred_pci_dev,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn proc_sampler_and_terminate_user_process_enforce_guards() {
        let mut sampler = ProcessSampler::new();
        let (top_cpu, top_rss) = sampler.sample_top_processes(10);
        assert!(!top_cpu.is_empty());
        assert!(!top_rss.is_empty());

        // Refuses PID 1 and self PID
        assert!(terminate_user_process(1, false).is_err());
        assert!(terminate_user_process(std::process::id() as i32, false).is_err());

        let all_procs = sampler.sample_all_processes();
        assert!(all_procs.len() >= top_cpu.len());
        let self_pid = std::process::id() as i32;
        let me = all_procs
            .iter()
            .find(|p| p.pid == self_pid)
            .expect("self process must appear in live sample");
        assert!(me.ppid > 0, "expected parsed PPid > 0");
        assert!(me.owned_by_current_user);
        assert!(me.effective_mem_kib() > 0);

        let stat_sample = "9876 (Web Content (GPU) 1) S 1000 9876 9876 0 -1 4194304 100 0 0 0 120 45 0 0 15 -5 12 0 123456 99999\n";
        let (comm, ppid, ticks, start) = parse_proc_stat_fields(stat_sample).unwrap();
        assert_eq!(comm, "Web Content (GPU) 1");
        assert_eq!(ppid, 1000);
        assert_eq!(ticks, 165);
        assert_eq!(start, 123456);

        let smaps = "563eb740c000-7ffec1097000 ---p 00000000 00:00 0 [rollup]\nRss: 2556 kB\nPss: 362 kB\nPss_Dirty: 124 kB\n";
        assert_eq!(parse_proc_smaps_rollup_pss_kib(smaps), Some(362));
        assert_eq!(parse_proc_smaps_rollup_pss_kib("Rss: 2556 kB\n"), None);
    }

    #[test]
    fn mangohud_four_presets_roundtrip_and_preserve_custom_overrides() {
        let tmp = env::temp_dir().join(format!("niridesk-mangohud-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        let conf_path = tmp.join("MangoHud/MangoHud.conf");
        fs::create_dir_all(conf_path.parent().unwrap()).unwrap();

        // Seed a legacy unmanaged Horizontal config with custom fps_limit & hotkey overrides
        let legacy = "\
# Managed by NiriDesk Control Center (Display Style Only)
horizontal
horizontal_stretch=0
fps
frametime=1
gpu_stats
pci_dev=0000:0a:00.0
position=top-right
fps_limit=158
toggle_hud=Shift_R+F12
";
        fs::write(&conf_path, legacy).unwrap();

        let probed = probe_mangohud_status_at(&conf_path);
        assert!(probed.config_exists);
        assert_eq!(probed.active_preset, MangoHudPreset::Horizontal);
        assert_eq!(probed.position, MangoHudPosition::TopRight);
        assert_eq!(probed.pci_dev.as_deref(), Some("0000:0a:00.0"));

        // Switch through all 4 presets and verify roundtrip detection + preserved overrides
        for (preset, pos, expected_tokens) in [
            (
                MangoHudPreset::Minimal,
                MangoHudPosition::TopLeft,
                &["preset=minimal", "fps_only", "cpu_stats=0", "gpu_stats=0"][..],
            ),
            (
                MangoHudPreset::Horizontal,
                MangoHudPosition::TopRight,
                &["preset=horizontal", "horizontal", "gpu_core_clock", "vram"][..],
            ),
            (
                MangoHudPreset::Detailed,
                MangoHudPosition::BottomLeft,
                &["preset=detailed", "frame_timing", "fps_metrics=avg,0.01", "vulkan_driver"][..],
            ),
            (
                MangoHudPreset::Full,
                MangoHudPosition::BottomRight,
                &["preset=full", "full", "core_load", "histogram", "procmem", "io_read"][..],
            ),
        ] {
            let applied = apply_mangohud_preset_at(&conf_path, preset, pos, None).unwrap();
            assert_eq!(applied.active_preset, preset);
            assert_eq!(applied.position, pos);
            assert_eq!(applied.pci_dev.as_deref(), Some("0000:0a:00.0"));

            let raw = fs::read_to_string(&conf_path).unwrap();
            for tok in expected_tokens {
                assert!(raw.contains(tok), "missing '{tok}' in {preset:?}:\n{raw}");
            }
            assert!(raw.contains("pci_dev=0000:0a:00.0"));
            assert!(raw.contains("fps_limit=158"));
            assert!(raw.contains("toggle_hud=Shift_R+F12"));

            let re_probed = probe_mangohud_status_at(&conf_path);
            assert_eq!(re_probed.active_preset, preset);
            assert_eq!(re_probed.position, pos);
            assert_eq!(re_probed.pci_dev.as_deref(), Some("0000:0a:00.0"));
        }

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn cpu_topology_classifies_p_e_and_hyperthreads_across_architectures() {
        assert_eq!(
            parse_linux_cpulist("0-3,8,10-12"),
            vec![0, 1, 2, 3, 8, 10, 11, 12]
        );
        assert_eq!(format_linux_cpulist(&[0, 1, 2, 3, 8, 10, 11, 12]), "0-3,8,10-12");

        // 1. Arrow Lake (8 P-Cores + 16 E-Cores, no HT)
        let mut arrow_samples = Vec::new();
        for id in 0..8 {
            arrow_samples.push(RawCpuTopologySample {
                cpu_id: id,
                physical_core_id: id * 4,
                thread_siblings: vec![id],
                max_freq_khz: Some(5_600_000),
                online: true,
            });
        }
        for id in 8..24 {
            arrow_samples.push(RawCpuTopologySample {
                cpu_id: id,
                physical_core_id: id,
                thread_siblings: vec![id],
                max_freq_khz: Some(5_000_000),
                online: true,
            });
        }
        let arrow = classify_cpu_topology_entries(
            "Intel Core Ultra 7 270K Plus".into(),
            arrow_samples,
            &(0..8).collect::<Vec<_>>(),
            &(8..24).collect::<Vec<_>>(),
        );
        assert!(arrow.is_hybrid);
        assert!(!arrow.has_smt);
        assert_eq!(arrow.p_core_ids, (0..8).collect::<Vec<_>>());
        assert_eq!(arrow.e_core_ids, (8..24).collect::<Vec<_>>());
        assert!(arrow.ht_thread_ids.is_empty());

        // 2. Raptor Lake (4P/8T with P-core Hyper-Threading + 4E)
        let mut raptor_samples = Vec::new();
        for p in 0..4_u32 {
            let primary = p * 2;
            let ht = primary + 1;
            raptor_samples.push(RawCpuTopologySample {
                cpu_id: primary,
                physical_core_id: p,
                thread_siblings: vec![primary, ht],
                max_freq_khz: Some(5_800_000),
                online: true,
            });
            raptor_samples.push(RawCpuTopologySample {
                cpu_id: ht,
                physical_core_id: p,
                thread_siblings: vec![primary, ht],
                max_freq_khz: Some(5_800_000),
                online: true,
            });
        }
        for e in 8..12_u32 {
            raptor_samples.push(RawCpuTopologySample {
                cpu_id: e,
                physical_core_id: e,
                thread_siblings: vec![e],
                max_freq_khz: Some(4_300_000),
                online: true,
            });
        }
        let raptor = classify_cpu_topology_entries(
            "Intel Core i7-14700K".into(),
            raptor_samples,
            &(0..8).collect::<Vec<_>>(),
            &(8..12).collect::<Vec<_>>(),
        );
        assert!(raptor.is_hybrid);
        assert!(raptor.has_smt);
        assert_eq!(raptor.p_core_ids, vec![0, 2, 4, 6]);
        assert_eq!(raptor.ht_thread_ids, vec![1, 3, 5, 7]);
        assert_eq!(raptor.e_core_ids, vec![8, 9, 10, 11]);
        assert_eq!(raptor.physical_core_ids(), vec![0, 2, 4, 6, 8, 9, 10, 11]);
        assert_eq!(raptor.p_cores_with_ht_ids(), vec![0, 1, 2, 3, 4, 5, 6, 7]);

        // 3. Homogeneous SMT CPU (e.g. Ryzen 4C/8T)
        let mut ryzen_samples = Vec::new();
        for c in 0..4_u32 {
            ryzen_samples.push(RawCpuTopologySample {
                cpu_id: c,
                physical_core_id: c,
                thread_siblings: vec![c, c + 4],
                max_freq_khz: Some(5_050_000),
                online: true,
            });
            ryzen_samples.push(RawCpuTopologySample {
                cpu_id: c + 4,
                physical_core_id: c,
                thread_siblings: vec![c, c + 4],
                max_freq_khz: Some(5_050_000),
                online: true,
            });
        }
        let ryzen = classify_cpu_topology_entries("AMD Ryzen".into(), ryzen_samples, &[], &[]);
        assert!(!ryzen.is_hybrid);
        assert!(ryzen.has_smt);
        assert_eq!(ryzen.p_core_ids, vec![0, 1, 2, 3]);
        assert!(ryzen.e_core_ids.is_empty());
        assert_eq!(ryzen.ht_thread_ids, vec![4, 5, 6, 7]);

        // 4. Live host detection + cpu_affinity_prefs.json persistence roundtrip
        let host = detect_cpu_topology();
        assert!(!host.all_online_ids.is_empty());
        assert!(!host.p_core_ids.is_empty());

        let tmp = env::temp_dir().join(format!("niridesk-cpu-aff-{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        fs::create_dir_all(&tmp).unwrap();
        set_cpu_affinity_pref(&tmp, "steam.desktop", Some(&[0, 1, 2, 3])).unwrap();
        let loaded = load_cpu_affinity_prefs(&tmp);
        assert_eq!(loaded.get("steam.desktop"), Some(&vec![0, 1, 2, 3]));
        set_cpu_affinity_pref(&tmp, "steam.desktop", None).unwrap();
        assert!(!load_cpu_affinity_prefs(&tmp).contains_key("steam.desktop"));
        let _ = fs::remove_dir_all(&tmp);

        // 5. Waydroid container & Android sub-app classifiers + LXC cpuset config editor
        assert!(is_waydroid_container_desktop_id("Waydroid.desktop"));
        assert!(is_waydroid_container_desktop_id("waydroid.desktop"));
        assert!(!is_waydroid_container_desktop_id(
            "waydroid.com.bilibili.azurlane.desktop"
        ));
        assert_eq!(
            waydroid_subapp_android_package("waydroid.com.bilibili.azurlane.desktop").as_deref(),
            Some("com.bilibili.azurlane")
        );
        assert_eq!(waydroid_subapp_android_package("Waydroid.desktop"), None);

        let base_lxc = "lxc.uts.name = waydroid\nlxc.init.cmd = /init\n";
        let pinned = update_waydroid_lxc_cpuset_text(base_lxc, "8-23");
        assert!(pinned.contains("lxc.cgroup2.cpuset.cpus = 8-23\n"));
        let updated = update_waydroid_lxc_cpuset_text(&pinned, "0-7");
        assert!(!updated.contains("8-23"));
        assert!(updated.contains("lxc.cgroup2.cpuset.cpus = 0-7\n"));
        let cleared = update_waydroid_lxc_cpuset_text(&updated, "");
        assert!(!cleared.contains("lxc.cgroup2.cpuset.cpus"));
        assert!(cleared.contains("lxc.init.cmd = /init"));
    }
}
