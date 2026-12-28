//! Pure CPU affinity presets, autostart metadata helpers, and browser summary formatters for
//! `packages_security::installed_autostart`.

use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{AutostartEntry, CpuTopologyInfo, DesktopAppEntry};
use crate::domains::DesktopAppIndex;

pub(in crate::domains::packages_security) fn format_compact_cpu_pin_badge(
    cpus: &[u32],
    topo: &CpuTopologyInfo,
    locale: UiLocale,
) -> String {
    let mut sorted = cpus.to_vec();
    sorted.sort_unstable();
    sorted.dedup();
    if topo.is_hybrid && !topo.p_core_ids.is_empty() && sorted == topo.p_core_ids {
        tr(locale, "仅 P 核", "P-Cores").to_string()
    } else if topo.is_hybrid && !topo.e_core_ids.is_empty() && sorted == topo.e_core_ids {
        tr(locale, "仅 E 核", "E-Cores").to_string()
    } else if topo.has_smt && sorted == topo.physical_core_ids() {
        tr(locale, "物理核", "Physical").to_string()
    } else {
        match locale {
            UiLocale::ZhCn => format!("{} 核", sorted.len()),
            UiLocale::EnUs => format!("{} CPUs", sorted.len()),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::domains::packages_security) enum CpuPresetKind {
    Auto,
    PCores,
    ECores,
    Physical,
}

pub(in crate::domains::packages_security) fn cpu_preset_label(kind: CpuPresetKind, locale: UiLocale) -> &'static str {
    match kind {
        CpuPresetKind::Auto => tr(locale, "自动调度", "Auto"),
        CpuPresetKind::PCores => tr(locale, "仅 P 核", "P-Cores"),
        CpuPresetKind::ECores => tr(locale, "仅 E 核", "E-Cores"),
        CpuPresetKind::Physical => tr(locale, "物理核", "Physical"),
    }
}

/// Build non-duplicate CPU affinity presets for any `x86_64` CPU topology (hybrid P/E or uniform SMT).
pub(in crate::domains::packages_security) fn build_cpu_presets_for_topology(
    topo: &CpuTopologyInfo,
) -> Vec<(CpuPresetKind, Option<Vec<u32>>)> {
    let mut presets: Vec<(CpuPresetKind, Option<Vec<u32>>)> =
        vec![(CpuPresetKind::Auto, None)];
    if topo.is_hybrid && !topo.p_core_ids.is_empty() {
        presets.push((CpuPresetKind::PCores, Some(topo.p_core_ids.clone())));
    }
    if topo.is_hybrid && !topo.e_core_ids.is_empty() {
        presets.push((CpuPresetKind::ECores, Some(topo.e_core_ids.clone())));
    }
    if topo.has_smt {
        let phys = topo.physical_core_ids();
        if !phys.is_empty() && phys != topo.all_online_ids {
            presets.push((CpuPresetKind::Physical, Some(phys)));
        }
    }
    presets
}

pub(in crate::domains::packages_security) fn matching_cpu_preset(
    cpus: Option<&[u32]>,
    topo: &CpuTopologyInfo,
) -> Option<CpuPresetKind> {
    let Some(list) = cpus.filter(|v| !v.is_empty()) else {
        return Some(CpuPresetKind::Auto);
    };
    let mut sorted = list.to_vec();
    sorted.sort_unstable();
    sorted.dedup();
    if !topo.all_online_ids.is_empty() && sorted == topo.all_online_ids {
        Some(CpuPresetKind::Auto)
    } else if topo.is_hybrid && !topo.p_core_ids.is_empty() && sorted == topo.p_core_ids {
        Some(CpuPresetKind::PCores)
    } else if topo.is_hybrid && !topo.e_core_ids.is_empty() && sorted == topo.e_core_ids {
        Some(CpuPresetKind::ECores)
    } else if topo.has_smt && sorted == topo.physical_core_ids() {
        Some(CpuPresetKind::Physical)
    } else {
        None
    }
}


pub(in crate::domains::packages_security) fn autostart_status_caption(
    entry: Option<&AutostartEntry>,
    locale: UiLocale,
) -> &'static str {
    if let Some(reason) = entry.and_then(|e| e.restriction) {
        return super::autostart_controls::restriction_caption(reason, locale);
    }
    match entry {
        Some(e) if e.enabled && e.user_override_path.is_some() => {
            tr(locale, "已启用个人设置", "Enabled by user override")
        }
        Some(e) if e.enabled && e.is_system_provided => {
            tr(locale, "已启用（系统默认自启）", "Enabled (System Autostart)")
        }
        Some(e) if e.enabled => {
            tr(locale, "已启用（用户自启配置）", "Enabled (User Autostart)")
        }
        Some(e) if e.is_system_provided && e.user_override_path.is_none() => {
            tr(locale, "系统默认停用", "Disabled by default")
        }
        Some(e) if e.is_system_provided => {
            tr(locale, "已通过用户覆盖屏蔽系统自启", "System Autostart Masked by User")
        }
        Some(_) => tr(locale, "用户自启已禁用", "User Autostart Disabled"),
        None => tr(locale, "未开启开机自启", "Not configured for autostart"),
    }
}

pub(super) fn resolve_autostart_icon(
    entry: &AutostartEntry,
    desktop_apps: &[DesktopAppEntry],
    app_index: &DesktopAppIndex,
) -> Option<String> {
    if let Some(ref ic) = entry.icon
        && !ic.trim().is_empty()
    {
        return Some(ic.clone());
    }
    if let Some(app) = desktop_apps.iter().find(|a| a.desktop_id == entry.desktop_id)
        && app.icon.is_some()
    {
        return app.icon.clone();
    }
    let stem = entry
        .desktop_id
        .strip_suffix(".desktop")
        .unwrap_or(&entry.desktop_id);
    let pkg_guess = app_index.resolve_icon_for_package(stem);
    if pkg_guess != "package-x-generic-symbolic" {
        Some(pkg_guess)
    } else {
        None
    }
}

fn shown_range(page: std::ops::Range<usize>) -> String {
    if page.is_empty() { "0".to_owned() } else { format!("{}–{}", page.start + 1, page.end) }
}

pub(in crate::domains::packages_security) fn format_browser_summary(
    page: std::ops::Range<usize>,
    matched: usize,
    total_pool: usize,
    is_desktop_apps: bool,
    locale: UiLocale,
) -> String {
    let shown = shown_range(page);
    match (is_desktop_apps, locale) {
        (true, UiLocale::ZhCn) => {
            format!("当前显示 {shown} / {matched} 款桌面应用（系统共扫描到 {total_pool} 款）")
        }
        (true, UiLocale::EnUs) => {
            format!("Showing {shown} of {matched} desktop apps ({total_pool} scanned)")
        }
        (false, UiLocale::ZhCn) => {
            format!("当前显示 {shown} / {matched} 个软件包（系统总计 {total_pool} 个）")
        }
        (false, UiLocale::EnUs) => {
            format!("Showing {shown} of {matched} packages ({total_pool} total installed)")
        }
    }
}

pub(in crate::domains::packages_security) fn format_autostart_summary(
    page: std::ops::Range<usize>,
    matched: usize,
    enabled_total: usize,
    total_pool: usize,
    locale: UiLocale,
) -> String {
    let shown = shown_range(page);
    match locale {
        UiLocale::ZhCn => format!(
            "当前显示 {shown} / {matched} 项开机自启（已启用 {enabled_total} / 共 {total_pool} 项）"
        ),
        UiLocale::EnUs => format!(
            "Showing {shown} of {matched} autostart entries ({enabled_total} enabled of {total_pool})"
        ),
    }
}
