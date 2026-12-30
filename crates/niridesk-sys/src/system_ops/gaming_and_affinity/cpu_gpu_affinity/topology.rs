//! Universal `x86_64` CPU topology detector and pure classifier supporting Intel hybrid
//! (P/E/LP-E, with or without HT) and AMD/Intel homogeneous (SMT or non-SMT) processors.
//!
//! - **What this file owns**: `CpuCoreClass`, `LogicalCpuInfo`, `CpuTopologyInfo`,
//!   `RawCpuTopologySample`, [`classify_cpu_topology_entries`], and [`detect_cpu_topology`].
//! - **Explicitly does NOT own**: `sched_setaffinity`, cpulist serialization, or state JSON.
//! - **Safety invariant**: Zero hardcoded CPU vendors, models, or core counts; reads `/proc` and
//!   `/sys` via bounded `O_NONBLOCK` descriptors without `O_NOFOLLOW` so kernel symlinks under
//!   `/sys/devices/system/cpu` remain readable while capping memory usage.

use std::collections::HashSet;
use std::fs::{self, OpenOptions};
use std::io::{BufRead, BufReader, Read};
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;

use serde::{Deserialize, Serialize};

use super::super::sanitize_single_line_text;
use super::cpulist::parse_linux_cpulist;
use super::read_virtual_file_bounded;

const MAX_CPUINFO_BYTES: usize = 512 * 1024;
const MAX_SYSFS_ATTR_BYTES: usize = 16 * 1024;
const MAX_CPU_DIRS: usize = 8192;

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

    // Fallback hybrid detection via max frequency spread (>= 200 MHz) when hybrid PMU sysfs is absent.
    let freq_cutoff_khz: Option<u32> = if !has_pmu_hybrid {
        let freqs: Vec<u32> = samples
            .iter()
            .filter(|s| s.online)
            .filter_map(|s| s.max_freq_khz)
            .collect();
        match (freqs.iter().copied().max(), freqs.iter().copied().min()) {
            (Some(hi), Some(lo)) if hi.saturating_sub(lo) >= 200_000 => {
                Some(hi.saturating_sub(150_000))
            }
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
        let primary_sib = sibs.first().copied().unwrap_or(s.cpu_id);
        let is_smt_sibling = sibs.len() >= 2 && s.cpu_id != primary_sib;

        let is_eff = if !pmu_e_set.is_empty() {
            // Propagate E-core classification to SMT siblings whether both PMU masks are present
            // or only E/LP-E masks (`cpu_atom`/`cpu_lowpower`) are populated.
            pmu_e_set.contains(&s.cpu_id) || (is_smt_sibling && pmu_e_set.contains(&primary_sib))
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

/// Read the first non-empty `model name` from `/proc/cpuinfo` using a bounded `O_NONBLOCK` scan
/// so multi-socket servers do not trigger large allocations or unbounded reads.
fn read_cpu_model_name(path: &Path) -> String {
    let Ok(file) = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK)
        .open(path)
    else {
        return "Linux CPU".to_string();
    };
    if !file.metadata().is_ok_and(|m| m.is_file()) {
        return "Linux CPU".to_string();
    }
    let reader = BufReader::new(file.take(MAX_CPUINFO_BYTES as u64));
    for line in reader.lines().map_while(Result::ok) {
        if let Some((k, v)) = line.split_once(':')
            && k.trim().eq_ignore_ascii_case("model name")
        {
            let val = sanitize_single_line_text(v.trim(), 128);
            if !val.is_empty() {
                return val;
            }
        }
    }
    "Linux CPU".to_string()
}

fn read_sysfs_cpulist(path: &Path) -> Vec<u32> {
    read_virtual_file_bounded(path, MAX_SYSFS_ATTR_BYTES)
        .map(|s| parse_linux_cpulist(&s))
        .unwrap_or_default()
}

/// Zero-spawn Linux sysfs detector for host CPU P-Cores, E-Cores, and Hyper-Threading (SMT) threads.
pub fn detect_cpu_topology() -> CpuTopologyInfo {
    detect_in(Path::new("/sys/devices"), Path::new("/proc/cpuinfo"))
}

// Keep the two kernel roots explicit so tests can exercise incomplete and
// hot-plugged layouts without requiring any particular host CPU or privileges.
pub(super) fn detect_in(devices: &Path, cpuinfo: &Path) -> CpuTopologyInfo {
    let model_name = read_cpu_model_name(cpuinfo);

    let pmu_p = read_sysfs_cpulist(&devices.join("cpu_core/cpus"));
    let mut pmu_e = read_sysfs_cpulist(&devices.join("cpu_atom/cpus"));
    let lp = read_sysfs_cpulist(&devices.join("cpu_lowpower/cpus"));
    if !lp.is_empty() {
        pmu_e.extend(lp);
        pmu_e.sort_unstable();
        pmu_e.dedup();
    }

    let mut samples = Vec::new();
    if let Ok(entries) = fs::read_dir(devices.join("system/cpu")) {
        for entry in entries.flatten().take(MAX_CPU_DIRS * 2) {
            if samples.len() >= MAX_CPU_DIRS {
                break;
            }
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
            let online = read_virtual_file_bounded(&dir.join("online"), MAX_SYSFS_ATTR_BYTES)
                .map(|s| s.trim() != "0")
                .unwrap_or(true);
            let physical_core_id =
                read_virtual_file_bounded(&dir.join("topology/core_id"), MAX_SYSFS_ATTR_BYTES)
                    .ok()
                    .and_then(|s| s.trim().parse::<u32>().ok())
                    .unwrap_or(cpu_id);
            let thread_siblings = read_virtual_file_bounded(
                &dir.join("topology/thread_siblings_list"),
                MAX_SYSFS_ATTR_BYTES,
            )
            .or_else(|_| {
                read_virtual_file_bounded(
                    &dir.join("topology/core_cpus_list"),
                    MAX_SYSFS_ATTR_BYTES,
                )
            })
            .map(|s| parse_linux_cpulist(&s))
            .unwrap_or_else(|_| vec![cpu_id]);
            let max_freq_khz = read_virtual_file_bounded(
                &dir.join("cpufreq/cpuinfo_max_freq"),
                MAX_SYSFS_ATTR_BYTES,
            )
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
