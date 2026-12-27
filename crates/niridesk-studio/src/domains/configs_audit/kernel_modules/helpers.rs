//! Shared badge formatters, sorting enum, and module-list normalization helpers for
//! `configs_audit::kernel_modules`.

use std::rc::Rc;

use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{KernelModuleState, KernelTunablesSnapshot};

use crate::domains::BadgeKind;


pub(super) const MAX_RENDERED_MODULES: usize = 120;

pub(super) type ApplyModuleListFn =
    Rc<dyn Fn(&gtk4::Widget, Vec<String>, String, Option<glib::WeakRef<gtk4::Entry>>)>;

pub(super) fn thp_mode_label(mode: &str, loc: UiLocale) -> &'static str {
    match mode {
        "madvise" => tr(loc, "按需推荐", "madvise"),
        "always" => tr(loc, "全局常开", "always"),
        "never" => tr(loc, "已关闭", "never"),
        _ => tr(loc, "未知", "unknown"),
    }
}

/// Build the THP confirmation message naming the actual selected mode alongside `THP_TMPFILES_PATH`
/// (which is the single fixed tmpfiles drop-in written by `niridesk-sys` for all three modes).
pub(super) fn format_thp_confirm_body(mode: &str, loc: UiLocale) -> String {
    let label = thp_mode_label(mode, loc);
    if loc.is_zh() {
        format!(
            "将向 {} 写入透明大页“{label}”策略并立即刷新生效，系统会先自动备份原有配置。是否继续？",
            niridesk_sys::THP_TMPFILES_PATH
        )
    } else {
        format!(
            "Write THP mode \"{label}\" to {} and apply Transparent Huge Pages policy immediately via Polkit? A backup will be saved first.",
            niridesk_sys::THP_TMPFILES_PATH
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ModuleSortMode {
    Name,
    MemoryDesc,
}

pub(in crate::domains::configs_audit) fn thp_badge_copy(mode: &str, loc: UiLocale) -> (&'static str, BadgeKind) {
    match mode {
        "madvise" => (tr(loc, "透明大页：按需推荐", "THP: madvise"), BadgeKind::Ok),
        "always" => (tr(loc, "透明大页：全局常开", "THP: always"), BadgeKind::Warn),
        "never" => (tr(loc, "透明大页：已关闭", "THP: never"), BadgeKind::Neutral),
        _ => (tr(loc, "透明大页：未启用", "THP: unavailable"), BadgeKind::Neutral),
    }
}

pub(in crate::domains::configs_audit) fn format_vm_readout(snap: &KernelTunablesSnapshot, loc: UiLocale) -> String {
    let unknown = tr(loc, "未知", "unknown");
    let sw = snap
        .vm_swappiness
        .map_or_else(|| unknown.to_string(), |v| v.to_string());
    let mm = snap
        .vm_max_map_count
        .map_or_else(|| unknown.to_string(), |v| v.to_string());
    let vfs = snap
        .vm_vfs_cache_pressure
        .map_or_else(|| unknown.to_string(), |v| v.to_string());
    if loc.is_zh() {
        format!(
            "当前生效：vm.swappiness {sw}，vm.max_map_count {mm}，vm.vfs_cache_pressure {vfs}"
        )
    } else {
        format!(
            "Active: vm.swappiness={sw} · vm.max_map_count={mm} · vm.vfs_cache_pressure={vfs}"
        )
    }
}

pub(in crate::domains::configs_audit) fn format_loaded_modules_badge(count: usize, loc: UiLocale) -> String {
    if loc.is_zh() {
        format!("已加载 {count} 个")
    } else {
        format!("{count} Loaded")
    }
}

pub(in crate::domains::configs_audit) fn format_module_state_badge(
    state: &KernelModuleState,
    loc: UiLocale,
) -> (&'static str, BadgeKind) {
    match state {
        KernelModuleState::Live => (tr(loc, "运行中", "Live"), BadgeKind::Ok),
        KernelModuleState::Loading => (tr(loc, "加载中", "Loading"), BadgeKind::Accent),
        KernelModuleState::Unloading => (tr(loc, "卸载中", "Unloading"), BadgeKind::Warn),
        KernelModuleState::Unknown(_) => (tr(loc, "未知", "Unknown"), BadgeKind::Neutral),
    }
}

fn clean_module_name(raw: &str) -> String {
    raw.chars()
        .filter(|&ch| {
            !crate::domains::sanitize::is_bidi_or_invisible_format(ch)
                && (!ch.is_control() || ch.is_whitespace())
        })
        .collect::<String>()
        .trim()
        .to_string()
}

fn normalize_module_key(raw: &str) -> String {
    clean_module_name(raw).to_ascii_lowercase().replace('-', "_")
}

pub(super) fn contains_module_norm(list: &[String], candidate: &str) -> bool {
    let key = normalize_module_key(candidate);
    if key.is_empty() {
        return false;
    }
    list.iter().any(|m| normalize_module_key(m) == key)
}

pub(super) fn toggle_module_in_list(list: &[String], module_name: &str, add: bool) -> Vec<String> {
    let cleaned = clean_module_name(module_name);
    let key = cleaned.to_ascii_lowercase().replace('-', "_");
    if key.is_empty() {
        return list.to_vec();
    }
    let mut out: Vec<String> = list
        .iter()
        .filter(|m| normalize_module_key(m) != key)
        .cloned()
        .collect();
    if add {
        out.push(cleaned);
    }
    out
}
