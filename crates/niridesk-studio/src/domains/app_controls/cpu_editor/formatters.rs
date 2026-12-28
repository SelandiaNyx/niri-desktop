//! Pure single-language formatters for CPU topology badges, binding buttons, frequencies,
//! selection counts, and core-group headers.
//!
//! - **Owns**: locale-pure `zh_CN`/`en_US` string formatting driven strictly by dynamic
//!   `CpuTopologyInfo` (no hardcoded core counts or layouts).
//! - **Does NOT own**: GTK widget creation or state mutation.
//! - **Safety**: Pure, side-effect-free, zero `unsafe`, zero panicking paths.

use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{CpuCoreClass, CpuTopologyInfo, LogicalCpuInfo, format_linux_cpulist};

use super::sanitize::sorted_unique_ids;

pub(crate) fn format_cpu_topology_badge(topo: &CpuTopologyInfo, locale: UiLocale) -> String {
    let p = topo.p_core_ids.len();
    let e = topo.e_core_ids.len();
    let ht = topo.ht_thread_ids.len();
    match locale {
        UiLocale::ZhCn => {
            if topo.is_hybrid && topo.has_smt {
                format!("{p} P 核 · {e} E 核 · {ht} 超线程")
            } else if topo.is_hybrid {
                format!("{p} P 核 · {e} E 核")
            } else if topo.has_smt {
                format!("{p} 物理核 · {ht} 超线程")
            } else {
                format!("{} 物理核", topo.all_online_ids.len())
            }
        }
        UiLocale::EnUs => {
            if topo.is_hybrid && topo.has_smt {
                format!("{p} P · {e} E · {ht} HT")
            } else if topo.is_hybrid {
                format!("{p} P-Cores · {e} E-Cores")
            } else if topo.has_smt {
                format!("{p} Physical · {ht} HT")
            } else {
                let n = topo.all_online_ids.len();
                let unit = if n == 1 { "Core" } else { "Cores" };
                format!("{n} {unit}")
            }
        }
    }
}

pub(crate) fn format_cpu_binding_button_label(
    bound: Option<&[u32]>,
    topo: &CpuTopologyInfo,
    locale: UiLocale,
) -> String {
    let Some(cpus) = bound.filter(|v| !v.is_empty()) else {
        return tr(locale, "CPU：自动", "CPU: Auto").to_string();
    };
    let sorted = sorted_unique_ids(cpus);
    let online_sorted = sorted_unique_ids(&topo.all_online_ids);

    if !online_sorted.is_empty() && sorted == online_sorted {
        return tr(locale, "CPU：自动", "CPU: Auto").to_string();
    }
    let compact = format_linux_cpulist(&sorted);

    // Only match P/E preset labels on genuinely hybrid topologies so homogeneous+SMT hosts fall
    // through to the "Physical" / "物理核" label instead of mislabeling cores as P-Cores.
    let p_sorted = sorted_unique_ids(&topo.p_core_ids);
    if topo.is_hybrid && !p_sorted.is_empty() && sorted == p_sorted {
        return match locale {
            UiLocale::ZhCn => format!("P 核 ({compact})"),
            UiLocale::EnUs => format!("P-Cores ({compact})"),
        };
    }
    let e_sorted = sorted_unique_ids(&topo.e_core_ids);
    if topo.is_hybrid && !e_sorted.is_empty() && sorted == e_sorted {
        return match locale {
            UiLocale::ZhCn => format!("E 核 ({compact})"),
            UiLocale::EnUs => format!("E-Cores ({compact})"),
        };
    }
    let ht_sorted = sorted_unique_ids(&topo.ht_thread_ids);
    if topo.has_smt && !ht_sorted.is_empty() && sorted == ht_sorted {
        return match locale {
            UiLocale::ZhCn => format!("超线程 ({compact})"),
            UiLocale::EnUs => format!("HT ({compact})"),
        };
    }
    if topo.is_hybrid
        && topo.has_smt
        && !p_sorted.is_empty()
        && sorted == topo.p_cores_with_ht_ids()
    {
        return match locale {
            UiLocale::ZhCn => format!("P 核 + 超线程 ({compact})"),
            UiLocale::EnUs => format!("P+HT ({compact})"),
        };
    }
    if topo.has_smt && sorted == topo.physical_core_ids() {
        return match locale {
            UiLocale::ZhCn => format!("物理核 ({})", sorted.len()),
            UiLocale::EnUs => format!("Physical ({})", sorted.len()),
        };
    }
    if compact.len() <= 11 {
        match locale {
            UiLocale::ZhCn => format!("CPU：{compact}"),
            UiLocale::EnUs => format!("CPU: {compact}"),
        }
    } else {
        match locale {
            UiLocale::ZhCn => format!("CPU：{} 核", sorted.len()),
            UiLocale::EnUs => format!("CPU: {} cores", sorted.len()),
        }
    }
}

pub(super) fn format_freq_ghz(khz_opt: Option<u32>) -> Option<String> {
    let khz = khz_opt?;
    if khz == 0 {
        return None;
    }
    Some(format!("{:.1} GHz", f64::from(khz) / 1_000_000.0))
}

pub(super) fn format_selection_badge(
    selected_count: usize,
    total_online: usize,
    loc: UiLocale,
) -> String {
    match loc {
        UiLocale::ZhCn => format!("已选 {selected_count} / {total_online} 核"),
        UiLocale::EnUs => format!("{selected_count} / {total_online} CPUs"),
    }
}

pub(super) fn format_core_count_freq_badge(
    count: usize,
    max_freq_khz: Option<u32>,
    loc: UiLocale,
) -> String {
    let freq = format_freq_ghz(max_freq_khz);
    match (loc, freq.as_deref()) {
        (UiLocale::ZhCn, Some(f)) => format!("{count} 核 · {f}"),
        (UiLocale::ZhCn, None) => format!("{count} 核"),
        (UiLocale::EnUs, Some(f)) => format!("{count} Cores · {f}"),
        (UiLocale::EnUs, None) => format!("{count} Cores"),
    }
}

pub(super) fn format_ht_group_badge(count: usize, loc: UiLocale) -> String {
    match loc {
        UiLocale::ZhCn => format!("{count} 逻辑核"),
        UiLocale::EnUs => format!("{count} Threads"),
    }
}

pub(super) fn format_core_chip_label(info: &LogicalCpuInfo, is_hybrid: bool) -> String {
    match info.class {
        CpuCoreClass::Performance | CpuCoreClass::Efficiency => {
            format!("CPU {}", info.cpu_id)
        }
        CpuCoreClass::HyperThread => {
            if is_hybrid {
                let parent_tag = if info.parent_is_efficiency { "E" } else { "P" };
                format!(
                    "CPU {} ({}{})",
                    info.cpu_id, parent_tag, info.sibling_primary_cpu
                )
            } else {
                format!("CPU {} (HT{})", info.cpu_id, info.sibling_primary_cpu)
            }
        }
    }
}

pub(super) fn format_core_chip_tooltip(
    info: &LogicalCpuInfo,
    is_hybrid: bool,
    loc: UiLocale,
) -> String {
    let freq_tip = format_freq_ghz(info.max_freq_khz).unwrap_or_default();
    let tip = match (info.class, is_hybrid, loc) {
        (CpuCoreClass::Performance, true, UiLocale::ZhCn) => format!(
            "P 核主线程 · 逻辑核 CPU {} · 物理核 #{} {}",
            info.cpu_id, info.physical_core_id, freq_tip
        ),
        (CpuCoreClass::Performance, true, UiLocale::EnUs) => format!(
            "P-Core primary · Logical CPU {} · Core #{} {}",
            info.cpu_id, info.physical_core_id, freq_tip
        ),
        (CpuCoreClass::Performance, false, UiLocale::ZhCn) => format!(
            "物理核主线程 · 逻辑核 CPU {} · 物理核 #{} {}",
            info.cpu_id, info.physical_core_id, freq_tip
        ),
        (CpuCoreClass::Performance, false, UiLocale::EnUs) => format!(
            "Core primary · Logical CPU {} · Core #{} {}",
            info.cpu_id, info.physical_core_id, freq_tip
        ),
        (CpuCoreClass::Efficiency, _, UiLocale::ZhCn) => format!(
            "E 核主线程 · 逻辑核 CPU {} · 物理核 #{} {}",
            info.cpu_id, info.physical_core_id, freq_tip
        ),
        (CpuCoreClass::Efficiency, _, UiLocale::EnUs) => format!(
            "E-Core primary · Logical CPU {} · Core #{} {}",
            info.cpu_id, info.physical_core_id, freq_tip
        ),
        (CpuCoreClass::HyperThread, _, UiLocale::ZhCn) => format!(
            "超线程 SMT 逻辑核 · CPU {}（共享 CPU {} 物理核）{}",
            info.cpu_id, info.sibling_primary_cpu, freq_tip
        ),
        (CpuCoreClass::HyperThread, _, UiLocale::EnUs) => format!(
            "Hyper-Threading SMT · CPU {} (sibling of CPU {}) {}",
            info.cpu_id, info.sibling_primary_cpu, freq_tip
        ),
    };
    tip.trim().to_string()
}

pub(super) fn format_waydroid_container_note(live_eff: Option<&str>, loc: UiLocale) -> String {
    let eff = live_eff.map(str::trim).filter(|s| !s.is_empty());
    match (loc, eff) {
        (UiLocale::ZhCn, Some(eff)) => format!(
            "Waydroid 容器当前可用核心为 {eff}。这里的选择只影响下次启动的桌面入口。"
        ),
        (UiLocale::ZhCn, None) => {
            "当前无法读取 Waydroid 容器的可用核心。这里的选择只影响下次启动的桌面入口。"
                .to_string()
        }
        (UiLocale::EnUs, Some(eff)) => format!(
            "Waydroid can use CPUs {eff}. This setting only affects the next desktop launcher process."
        ),
        (UiLocale::EnUs, None) => {
            "Waydroid CPU availability is unknown. This setting only affects the next desktop launcher process."
                .to_string()
        }
    }
}
