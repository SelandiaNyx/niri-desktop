//! Read-only, D3cold-safe hardware & kernel topology prober for `niridesk-ctl doctor`.
//!
//! - **Owns**: [`probe_topology_in`] and sysfs/procfs/`os-release` parsers.
//! - **Does NOT own**: Async command/IPC probes (`collect.rs`), health check synthesis
//!   (`checks.rs`), redaction (`redact.rs`), or archive serialization (`archive.rs`).
//! - **Safety & hardware boundaries**:
//!   - Performs a single `read_dir` pass over `class/drm` and sorts `card<N>` entries numerically
//!     (`card0`, `card1`, `card2`, ..., `card10`).
//!   - Strictly checks `device/power/runtime_status` BEFORE inspecting DRM connector `status`
//!     files so D3cold-suspended secondary GPUs are NEVER woken up.

use std::env;
use std::fs;
use std::path::Path;

use super::types::{DoctorGpuEntry, DoctorTopology};

fn read_trimmed(path: &Path) -> Option<String> {
    fs::read_to_string(path)
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

fn read_meminfo_mib(proc_root: &Path, key: &str) -> u64 {
    let Ok(raw) = fs::read_to_string(proc_root.join("meminfo")) else {
        return 0;
    };
    for line in raw.lines() {
        if let Some(rest) = line.strip_prefix(key)
            && let Some(kib) = rest
                .split_whitespace()
                .next()
                .and_then(|v| v.parse::<u64>().ok())
        {
            return kib / 1024;
        }
    }
    0
}

fn read_cpu_model(proc_root: &Path) -> String {
    let Ok(raw) = fs::read_to_string(proc_root.join("cpuinfo")) else {
        return "unknown".to_string();
    };
    for line in raw.lines() {
        if let Some(rest) = line.strip_prefix("model name")
            && let Some((_, val)) = rest.split_once(':')
        {
            let clean = val.trim();
            if !clean.is_empty() {
                return clean.to_string();
            }
        }
    }
    "unknown".to_string()
}

fn parse_os_pretty_name(path: &Path) -> Option<String> {
    let raw = fs::read_to_string(path).ok()?;
    for line in raw.lines() {
        if let Some(val) = line.trim().strip_prefix("PRETTY_NAME=") {
            let clean = val.trim().trim_matches('"').trim_matches('\'');
            if !clean.is_empty() {
                return Some(clean.to_string());
            }
        }
    }
    None
}

fn parse_uevent_driver(dev_dir: &Path) -> String {
    if let Ok(raw) = fs::read_to_string(dev_dir.join("uevent")) {
        for line in raw.lines() {
            if let Some(drv) = line.strip_prefix("DRIVER=") {
                let clean = drv.trim();
                if !clean.is_empty() {
                    return clean.to_string();
                }
            }
        }
    }
    "unknown".to_string()
}

fn parse_drm_card_index(name: &str) -> Option<u32> {
    let rest = name.strip_prefix("card")?;
    if rest.is_empty() || !rest.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    rest.parse::<u32>().ok()
}

/// Probe hardware & kernel topology from arbitrary sysfs/procfs roots (unit-test friendly).
///
/// Performs a single `class/drm` directory scan with numeric `card<N>` sorting and strictly
/// checks `device/power/runtime_status` before inspecting DRM connector `status` files so
/// D3cold-suspended secondary GPUs are NEVER woken up.
pub fn probe_topology_in(
    sys_root: &Path,
    proc_root: &Path,
    os_release_path: &Path,
) -> DoctorTopology {
    let os_pretty_name = parse_os_pretty_name(os_release_path)
        .or_else(|| parse_os_pretty_name(Path::new("/usr/lib/os-release")))
        .unwrap_or_else(|| "Arch Linux".to_string());
    let kernel_release =
        read_trimmed(&proc_root.join("sys/kernel/osrelease")).unwrap_or_else(|| "unknown".into());
    let mem_total_mib = read_meminfo_mib(proc_root, "MemTotal:");
    let mem_available_mib = read_meminfo_mib(proc_root, "MemAvailable:");
    let zram_active = fs::read_to_string(proc_root.join("swaps"))
        .map(|s| s.contains("/dev/zram"))
        .unwrap_or(false);

    let cpu_root = sys_root.join("devices/system/cpu");
    let cpu_online = read_trimmed(&cpu_root.join("online")).unwrap_or_else(|| "unknown".into());
    let cpu_core_list = read_trimmed(&sys_root.join("devices/cpu_core/cpus"));
    let cpu_atom_list = read_trimmed(&sys_root.join("devices/cpu_atom/cpus"));
    let cpu_lowpower_list = read_trimmed(&sys_root.join("devices/cpu_lowpower/cpus"));
    let scaling_governor = read_trimmed(&cpu_root.join("cpu0/cpufreq/scaling_governor"));

    let sched_ext_state =
        read_trimmed(&sys_root.join("kernel/sched_ext/state")).unwrap_or_else(|| "disabled".into());
    let sched_ext_ops = read_trimmed(&sys_root.join("kernel/sched_ext/root/ops"));

    let drm_dir = sys_root.join("class/drm");
    let mut gpus = Vec::new();
    if let Ok(entries) = fs::read_dir(&drm_dir) {
        // Single directory pass shared across card enumeration and active connector counting.
        let all_entries: Vec<String> = entries
            .flatten()
            .filter_map(|e| e.file_name().to_str().map(ToOwned::to_owned))
            .collect();
        let mut cards: Vec<(u32, &str)> = all_entries
            .iter()
            .filter_map(|n| parse_drm_card_index(n).map(|idx| (idx, n.as_str())))
            .collect();
        cards.sort_by_key(|(idx, name)| (*idx, *name));
        for (_idx, card) in cards {
            let card_dir = drm_dir.join(card);
            let dev_dir = card_dir.join("device");
            let vendor_id =
                read_trimmed(&dev_dir.join("vendor")).unwrap_or_else(|| "unknown".into());
            let device_id =
                read_trimmed(&dev_dir.join("device")).unwrap_or_else(|| "unknown".into());
            let driver = parse_uevent_driver(&dev_dir);
            let runtime_status = read_trimmed(&dev_dir.join("power/runtime_status"))
                .unwrap_or_else(|| "unknown".into());
            // D3cold guard: NEVER touch connector status sysfs nodes on a suspended GPU.
            let connected_connectors = if runtime_status.eq_ignore_ascii_case("suspended") {
                None
            } else {
                let prefix = format!("{card}-");
                let mut count = 0_usize;
                for name in &all_entries {
                    if name.starts_with(&prefix)
                        && read_trimmed(&drm_dir.join(name).join("status")).as_deref()
                            == Some("connected")
                    {
                        count += 1;
                    }
                }
                Some(count)
            };
            gpus.push(DoctorGpuEntry {
                card: card.to_string(),
                vendor_id,
                device_id,
                driver,
                runtime_status,
                connected_connectors,
            });
        }
    }

    DoctorTopology {
        os_pretty_name,
        kernel_release,
        arch: env::consts::ARCH.to_string(),
        mem_total_mib,
        mem_available_mib,
        zram_active,
        cpu_model: read_cpu_model(proc_root),
        cpu_online,
        cpu_core_list,
        cpu_atom_list,
        cpu_lowpower_list,
        scaling_governor,
        sched_ext_state,
        sched_ext_ops,
        gpus,
    }
}
