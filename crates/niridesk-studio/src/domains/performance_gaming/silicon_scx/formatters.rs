//! Read-only scheduler and processor measurements, governor and EPP
//! label helpers and sanitized PCIe/ReBAR descriptions. Typed control
//! outcomes are localized separately. Never infer a missing EPP value.

use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    CpuSiliconStatus, GpuHardwareDepthInfo, ScxRuntimeStatus,
    probe_cpu_silicon, probe_scx_runtime,
};

use crate::domains::BadgeKind;

/// Maximum characters preserved when rendering sysfs / PCI / driver tokens in labels or pills.
pub(super) const MAX_SYSFS_DISPLAY_CHARS: usize = 96;

/// Maximum characters preserved from an untrusted error payload in tooltips or toasts.
pub(super) const MAX_TOAST_ERR_CHARS: usize = 200;

/// Re-export the canonical single-line whitespace-first bounded 17-char Bidi/control sanitizer.
pub(super) use crate::domains::sanitize::sanitize_single_line as sanitize_display_text_bounded;

/// Sanitize a sysfs/PCI/driver display token with the canonical 17-char Bidi/BOM/ZWSP filter.
pub(super) fn sanitize_sysfs_display_token(raw: &str) -> String {
    sanitize_display_text_bounded(raw, MAX_SYSFS_DISPLAY_CHARS)
}

#[derive(Debug, Clone)]
pub(super) struct SiliconSnapshot {
    pub scx: ScxRuntimeStatus,
    pub cpu: CpuSiliconStatus,
    pub scaling_driver: Option<String>,
}

/// Use the same policy inventory as the other readings. A second lookup
/// could mix two different hotplug generations or miss a sparse policy.
pub(super) fn probe_silicon_snapshot() -> SiliconSnapshot {
    let cpu = probe_cpu_silicon();
    SiliconSnapshot {
        scx: probe_scx_runtime(),
        scaling_driver: cpu.scaling_driver.clone(),
        cpu,
    }
}

/// Report only the state exposed by the kernel. The ops string can be
/// chosen by a third-party scheduler and cannot identify its executable.
pub(super) fn scx_status(status: &ScxRuntimeStatus, loc: UiLocale) -> (crate::domains::BadgeKind, &'static str) {
    use crate::domains::BadgeKind::{Neutral, Ok, Warn};
    use ScxRuntimeStatus::*;
    match status {
        Attached { .. } => (Ok, tr(loc, "扩展调度运行中", "sched_ext active")),
        Disabled => (Neutral, tr(loc, "扩展调度已停用", "sched_ext inactive")),
        Transition => (Neutral, tr(loc, "调度切换中", "Scheduler changing")),
        NoInterface => (Warn, tr(loc, "无扩展调度接口", "No sched_ext interface")),
        Unknown => (Warn, tr(loc, "调度状态未知", "Scheduler unknown")),
    }
}

/// Pure single-language display label for common Linux `cpufreq` governors.
/// When `has_epp` denotes active Intel/AMD HWP/EPP scaling, `powersave` is actually full
/// dynamic frequency scaling governed by EPP, so we label it `"动态调频"` / `"Dynamic (Powersave)"`.
/// Unknown driver-specific governor strings return `None` so the caller renders the raw token
/// tagged with `.nd-user-content`.
pub fn localized_governor_label_for(raw: &str, has_epp: bool, loc: UiLocale) -> Option<&'static str> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "performance" => Some(tr(loc, "性能优先", "Performance")),
        "powersave" if has_epp => Some(tr(loc, "动态调频", "Dynamic (Powersave)")),
        "powersave" => Some(tr(loc, "节能模式", "Powersave")),
        "schedutil" => Some(tr(loc, "调度跟随", "Schedutil")),
        "ondemand" => Some(tr(loc, "按需变频", "Ondemand")),
        "conservative" => Some(tr(loc, "稳健平滑", "Conservative")),
        "userspace" => Some(tr(loc, "手动定频", "Userspace")),
        _ => None,
    }
}

/// Backward-compatible governor label helper.
pub fn localized_governor_label(raw: &str, loc: UiLocale) -> Option<&'static str> {
    localized_governor_label_for(raw, false, loc)
}

/// Display only the observed preference. A governor lock is a separate
/// condition and cannot prove any particular EPP readback.
pub fn effective_epp_for_ui(cpu: &CpuSiliconStatus) -> Option<&str> {
    cpu.epp.as_deref()
}

/// Pure single-language display label for common x86/ACPI Energy Performance Preferences (EPP).
pub fn localized_epp_label(raw: &str, loc: UiLocale) -> Option<&'static str> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "default" => Some(tr(loc, "驱动默认值", "Driver default")),
        "performance" => Some(tr(loc, "最高性能", "Performance")),
        "balance_performance" => Some(tr(loc, "均衡偏性能", "Favor performance")),
        "balance_power" => Some(tr(loc, "均衡偏节能", "Favor efficiency")),
        "power" => Some(tr(loc, "极致节能", "Power")),
        _ => None,
    }
}

/// Map Linux sysfs PCIe link speed strings (e.g. `"16.0 GT/s PCIe"`) to compact `GenX` notation.
/// Sanitizes Bidi/BOM/control characters and trims whitespace BEFORE prefix matching so leading
/// invisible characters cannot bypass `GenX` classification.
pub fn pcie_speed_to_gen(speed: &str) -> String {
    let cleaned = sanitize_sysfs_display_token(speed);
    if cleaned.starts_with("2.5") {
        "Gen1".to_string()
    } else if cleaned.starts_with("5.0") {
        "Gen2".to_string()
    } else if cleaned.starts_with("8.0") {
        "Gen3".to_string()
    } else if cleaned.starts_with("16.0") {
        "Gen4".to_string()
    } else if cleaned.starts_with("32.0") {
        "Gen5".to_string()
    } else if cleaned.starts_with("64.0") {
        "Gen6".to_string()
    } else {
        cleaned
    }
}

fn format_pcie_pair(speed: Option<&str>, width: Option<u8>) -> Option<String> {
    let pcie_gen = speed.map(pcie_speed_to_gen).filter(|s| !s.is_empty());
    match (pcie_gen, width) {
        (Some(pcie_gen), Some(w)) => Some(format!("{pcie_gen} x{w}")),
        (Some(pcie_gen), None) => Some(pcie_gen),
        (None, Some(w)) => Some(format!("x{w}")),
        (None, None) => None,
    }
}

/// Format PCIe link state (`Gen4 x8 (最高 Gen4 x8)` or integrated root fallback).
/// Returned string for discrete links contains `GenX xY` and should be marked `.nd-user-content`.
pub fn format_pcie_link_summary(info: &GpuHardwareDepthInfo, loc: UiLocale) -> (String, bool) {
    let cur = format_pcie_pair(info.pcie_current_speed.as_deref(), info.pcie_current_width);
    let max = format_pcie_pair(info.pcie_max_speed.as_deref(), info.pcie_max_width);
    match (cur, max) {
        (Some(c), Some(m)) if c != m => (
            match loc {
                UiLocale::ZhCn => format!("{c}（上限 {m}）"),
                UiLocale::EnUs => format!("{c} (Max {m})"),
            },
            true,
        ),
        (Some(c), Some(_)) | (Some(c), None) => (c, true),
        (None, Some(m)) => (
            match loc {
                UiLocale::ZhCn => format!("休眠（上限 {m}）"),
                UiLocale::EnUs => format!("Idle (Max {m})"),
            },
            true,
        ),
        (None, None) => (
            tr(loc, "核显直连总线", "Integrated Root").to_string(),
            false,
        ),
    }
}

/// Classify ReBAR status into `(BadgeKind, localized_text)` with graceful unavailable fallback.
pub fn format_rebar_badge(info: &GpuHardwareDepthInfo, loc: UiLocale) -> (BadgeKind, &'static str) {
    if info.rebar_likely_active {
        (BadgeKind::Ok, tr(loc, "ReBAR：已开启", "ReBAR: Enabled"))
    } else if info.pcie_current_width.is_none() && info.pcie_max_width.is_none() {
        (
            BadgeKind::Neutral,
            tr(loc, "ReBAR：不可用", "ReBAR: Unavailable"),
        )
    } else {
        (
            BadgeKind::Warn,
            tr(loc, "ReBAR：未开启", "ReBAR: Disabled"),
        )
    }
}
