//! Pure sysfs scaling-driver probe, single-language label helpers, canonical Bidi/control
//! display sanitizers, PCIe Gen/ReBAR formatters, and Polkit error copy formatter for `silicon_scx`.
//!
//! - **Owns**: `SiliconSnapshot`, `probe_cpu_scaling_driver_in`, `probe_silicon_snapshot`,
//!   `MAX_SYSFS_DISPLAY_CHARS`, `MAX_TOAST_ERR_CHARS`, `sanitize_display_text_bounded`,
//!   `sanitize_sysfs_display_token`, `scx_pill_label`, `format_scx_ops_short`, `scx_short_label`,
//!   `scx_full_tooltip`, `localized_governor_label[_for]`, `effective_epp_for_ui`,
//!   `localized_epp_label`, `pcie_speed_to_gen`, `format_pcie_link_summary`, `format_rebar_badge`,
//!   and `format_polkit_outcome_err`.
//! - **Safety invariant**: All untrusted sysfs/PCI/Polkit display strings pass through
//!   [`sanitize_display_text_bounded`] (whitespace-first collapsing, 17-char Bidi/BOM/ZWSP +
//!   control stripping, in-loop length bounding with `'…'` on truncation).

use std::path::Path;

use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    CpuSiliconStatus, GpuHardwareDepthInfo, ScxRuntimeStatus, ScxSchedulerChoice, SystemOpsError,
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

/// Pure read-only lookup of the active `cpufreq` scaling driver (e.g. `intel_pstate`,
/// `amd-pstate-epp`, `acpi-cpufreq`) with graceful `None` fallback on VMs.
fn probe_cpu_scaling_driver_in(cpu_root: &Path) -> Option<String> {
    let candidates = [
        cpu_root.join("cpu0/cpufreq/scaling_driver"),
        cpu_root.join("cpufreq/policy0/scaling_driver"),
    ];
    for path in candidates {
        if let Ok(raw) = niridesk_sys::fs_safe::read_string_bounded_strict(&path, 1024, false) {
            let trimmed = raw.trim();
            if !trimmed.is_empty() {
                return Some(trimmed.to_string());
            }
        }
    }
    None
}

pub(super) fn probe_silicon_snapshot() -> SiliconSnapshot {
    SiliconSnapshot {
        scx: probe_scx_runtime(),
        cpu: probe_cpu_silicon(),
        scaling_driver: probe_cpu_scaling_driver_in(Path::new("/sys/devices/system/cpu")),
    }
}

/// Pure single-language label for each of the 5 `sched_ext` / EEVDF segmented pill buttons.
pub fn scx_pill_label(choice: ScxSchedulerChoice, loc: UiLocale) -> &'static str {
    match choice {
        ScxSchedulerChoice::DefaultEevdf => tr(loc, "EEVDF (系统默认)", "EEVDF (Default)"),
        ScxSchedulerChoice::ScxLavd => tr(loc, "scx_lavd (游戏低延迟)", "scx_lavd (Gaming)"),
        ScxSchedulerChoice::ScxBpfland => tr(loc, "scx_bpfland (桌面响应)", "scx_bpfland (Desktop)"),
        ScxSchedulerChoice::ScxRusty => tr(loc, "scx_rusty (多核均衡)", "scx_rusty (Multi-Core)"),
        ScxSchedulerChoice::ScxFlash => tr(loc, "scx_flash (极速交互)", "scx_flash (Low Jitter)"),
    }
}

/// Compact human-readable badge text from a raw kernel `sched_ext` `ops` identifier such as
/// `"lavd_1.1.5_x86_64_unknown_linux_gnu"` -> `"scx_lavd 1.1.5"` (preserving full string in tooltip).
pub(super) fn format_scx_ops_short(raw: &str) -> String {
    let cleaned = sanitize_sysfs_display_token(raw);
    if cleaned.is_empty() {
        return String::new();
    }
    let parts: Vec<&str> = cleaned.split('_').collect();
    if parts.len() >= 2
        && !parts[0].is_empty()
        && parts[1].chars().next().is_some_and(|c| c.is_ascii_digit())
    {
        // Since `parts` was split on `'_'`, equality with `"scx"` enforces an underscore/end
        // boundary so identifiers like `"scxlavd"` still receive the `"scx_"` prefix.
        let name = if parts[0] == "scx" {
            parts[0].to_string()
        } else {
            format!("scx_{}", parts[0])
        };
        return format!("{name} {}", parts[1]);
    }
    cleaned
}

/// Compact segmented-button label (`EEVDF` / `scx_lavd` / `scx_bpfland` / `scx_rusty` / `scx_flash`);
/// full description is shown in tooltips and the caption line below.
pub(super) fn scx_short_label(choice: ScxSchedulerChoice) -> &'static str {
    match choice {
        ScxSchedulerChoice::DefaultEevdf => "EEVDF",
        ScxSchedulerChoice::ScxLavd => "scx_lavd",
        ScxSchedulerChoice::ScxBpfland => "scx_bpfland",
        ScxSchedulerChoice::ScxRusty => "scx_rusty",
        ScxSchedulerChoice::ScxFlash => "scx_flash",
    }
}

pub(super) fn scx_full_tooltip(choice: ScxSchedulerChoice, loc: UiLocale) -> String {
    format!("{} — {}", scx_pill_label(choice, loc), choice.desc(loc.is_zh()))
}

/// Pure single-language display label for common Linux `cpufreq` governors.
/// When `has_epp` is true (modern Intel/AMD HWP/EPP active scaling), `powersave` is actually full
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

/// Resolve the effective highlighted EPP token for UI display.
/// On `intel_pstate` active mode in `performance` governor, hardware locks EPP to peak performance
/// (`0x00`), which sysfs often reads back as `"default"` on Arrow Lake / Core Ultra CPUs where
/// `epp_default == 0`. Highlighting `"performance"` avoids misleading users into thinking clicking
/// peak performance had no effect.
pub fn effective_epp_for_ui(cpu: &CpuSiliconStatus) -> Option<&str> {
    if cpu.epp_locked_by_performance_governor
        && matches!(cpu.epp.as_deref(), Some("default") | Some("performance") | None)
        && cpu.available_epps.iter().any(|e| e == "performance")
    {
        return Some("performance");
    }
    cpu.epp.as_deref()
}

/// Pure single-language display label for common x86/ACPI Energy Performance Preferences (EPP).
pub fn localized_epp_label(raw: &str, loc: UiLocale) -> Option<&'static str> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "default" => Some(tr(loc, "默认平衡", "Default")),
        "performance" => Some(tr(loc, "最高性能", "Performance")),
        "balance_performance" => Some(tr(loc, "均衡偏性能", "Balance Perf")),
        "balance_power" => Some(tr(loc, "均衡偏节能", "Balance Power")),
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

pub(super) fn format_polkit_outcome_err(
    err: &SystemOpsError,
    cancel_zh: &'static str,
    cancel_en: &'static str,
    fail_zh: &'static str,
    fail_en: &'static str,
    loc: UiLocale,
) -> String {
    match err {
        SystemOpsError::PermissionDenied(_) => tr(loc, cancel_zh, cancel_en).to_string(),
        other => {
            let detail = sanitize_display_text_bounded(&other.to_string(), MAX_TOAST_ERR_CHARS);
            let prefix = tr(loc, fail_zh, fail_en);
            if detail.is_empty() {
                prefix.to_string()
            } else {
                match loc {
                    UiLocale::ZhCn => format!("{prefix}：{detail}"),
                    UiLocale::EnUs => format!("{prefix}: {detail}"),
                }
            }
        }
    }
}
