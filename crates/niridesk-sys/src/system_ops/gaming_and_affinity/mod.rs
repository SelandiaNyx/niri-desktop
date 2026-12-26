//! Zero-spawn `/proc` process & DRM GPU task sampler, per-app GPU/CPU routing preferences,
//! universal `x86_64` CPU topology classification, per-thread `sched_setaffinity`, Waydroid LXC
//! cgroup v2 `cpuset` pinning, `sched_ext`/`gamemoded` probing, and MangoHud 4-preset manager.
//!
//! - **What this file owns**: Thin facade declaring submodules and re-exporting the full public API.
//! - **Managed paths & APIs**: `/proc/<pid>/*`, `/sys/devices/system/cpu`, `/sys/kernel/sched_ext`,
//!   `/sys/fs/cgroup/lxc.{payload,monitor}.waydroid/cpuset.cpus`, `gpu_app_prefs.json`,
//!   `cpu_affinity_prefs.json`, and `$XDG_CONFIG_HOME/MangoHud/MangoHud.conf`.
//! - **Explicitly does NOT touch**: `nice`/`SIGSTOP`/`SIGCONT` process control (`process_ctrl.rs`),
//!   Niri KDL files, or unrelated `/etc` drop-in configs.

mod cpu_gpu_affinity;
mod mangohud;
mod proc_sampler;
mod waydroid_scx;

#[cfg(test)]
mod tests;

/// Canonical 17-character Bidi / invisible format character predicate.
pub(super) fn is_bidi_or_format_char(c: char) -> bool {
    matches!(
        c,
        '\u{061C}'
            | '\u{200B}'..='\u{200F}'
            | '\u{202A}'..='\u{202E}'
            | '\u{2060}'
            | '\u{2066}'..='\u{2069}'
            | '\u{FEFF}'
    )
}

pub(super) fn has_control_or_bidi(s: &str) -> bool {
    s.chars().any(|c| c.is_control() || is_bidi_or_format_char(c))
}

pub(super) fn sanitize_single_line_text(raw: &str, max_bytes: usize) -> String {
    let mut out = String::with_capacity(raw.len().min(max_bytes));
    for ch in raw.chars() {
        if ch.is_control() || is_bidi_or_format_char(ch) {
            continue;
        }
        if out.len().saturating_add(ch.len_utf8()) > max_bytes {
            break;
        }
        out.push(ch);
    }
    out
}

pub use cpu_gpu_affinity::{
    CpuCoreClass, CpuTopologyInfo, LogicalCpuInfo, RawCpuTopologySample, apply_cpu_affinity_to_pid,
    apply_cpu_affinity_to_pids, build_libc_cpu_set, classify_cpu_topology_entries,
    detect_cpu_topology, format_linux_cpulist, load_cpu_affinity_prefs,
    load_gpu_app_routing_prefs, parse_linux_cpulist, set_cpu_affinity_pref,
    set_gpu_app_routing_pref,
};
pub use mangohud::{
    MangoHudPosition, MangoHudPreset, MangoHudStatus, apply_mangohud_preset,
    apply_mangohud_preset_at, default_mangohud_config_path, parse_mangohud_config,
    probe_mangohud_status, probe_mangohud_status_at, render_mangohud_config,
};
pub use proc_sampler::{
    ProcessEntry, ProcessSampler, parse_proc_smaps_rollup_pss_kib, terminate_user_process,
};
pub use waydroid_scx::{
    GamingSchedulerStatus, WaydroidAffinityOutcome, apply_privileged_pids_cpu_affinity,
    apply_waydroid_container_cpu_affinity, is_waydroid_container_desktop_id,
    probe_scx_and_gamemode, read_waydroid_effective_cpuset, update_waydroid_lxc_cpuset_text,
    waydroid_subapp_android_package,
};
