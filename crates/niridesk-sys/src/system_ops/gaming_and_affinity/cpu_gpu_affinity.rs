//! Per-app GPU routing preferences, universal `x86_64` CPU topology classification
//! (hybrid P/E/LP-E and homogeneous SMT/non-SMT), and per-thread `sched_setaffinity`.
//!
//! - **What this file owns**: `gpu_app_prefs.json`, `cpu_affinity_prefs.json`, sysfs CPU topology
//!   detector, cpulist parsing/formatting, and `libc::sched_setaffinity` helpers.
//! - **Explicitly does NOT own**: Waydroid container cgroup pinning (`waydroid_scx.rs`) or
//!   process sampling (`proc_sampler.rs`).
//! - **Safety invariant**: `apply_cpu_affinity_to_pid` refuses PID `<= 1` and cross-UID targets.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::Path;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::apps_and_store::GpuLaunchMode;
use crate::system_ops::{SystemOpsError, atomic_write_file, current_unix_ms};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct GpuPrefJsonRecord {
    mode: String,
    #[serde(default)]
    updated_at_ms: u64,
}

/// Load per-app GPU routing preferences (`dGPU` vs `iGPU` vs `Auto`) from `gpu_app_prefs.json`.
pub fn load_gpu_app_routing_prefs(state_dir: &Path) -> HashMap<String, GpuLaunchMode> {
    let path = state_dir.join("gpu_app_prefs.json");
    let Ok(bytes) = crate::fs_safe::read_bytes_bounded_strict(&path, 512 * 1024, true) else {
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
    let Ok(bytes) = crate::fs_safe::read_bytes_bounded_strict(&path, 512 * 1024, true) else {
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
    // SAFETY: `mask` is a valid stack-allocated `libc::cpu_set_t`.
    unsafe { libc::CPU_ZERO(&mut mask) };
    let mut added = 0_usize;
    for &id in cpus {
        if (id as usize) < libc::CPU_SETSIZE as usize {
            // SAFETY: `id` is bounds-checked `< libc::CPU_SETSIZE` above.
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gpu_and_cpu_affinity_loaders_reject_symlinks() {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let tmp = std::env::temp_dir().join(format!(
            "niridesk-affinity-symlink-{}-{nanos}",
            std::process::id()
        ));
        fs::create_dir_all(&tmp).expect("create temp dir");

        let real_gpu = tmp.join("real_gpu.json");
        fs::write(&real_gpu, r#"{"steam.desktop":{"mode":"dgpu","updated_at_ms":1}}"#).unwrap();
        std::os::unix::fs::symlink(&real_gpu, tmp.join("gpu_app_prefs.json")).unwrap();
        assert!(load_gpu_app_routing_prefs(&tmp).is_empty());

        let real_cpu = tmp.join("real_cpu.json");
        fs::write(&real_cpu, r#"{"steam.desktop":{"cpus":[0,1],"updated_at_ms":1}}"#).unwrap();
        std::os::unix::fs::symlink(&real_cpu, tmp.join("cpu_affinity_prefs.json")).unwrap();
        assert!(load_cpu_affinity_prefs(&tmp).is_empty());

        let _ = fs::remove_dir_all(&tmp);
    }
}
