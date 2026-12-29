//! Shared module state and count labels for
//! `configs_audit::kernel_modules`.

use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::KernelModuleState;

use crate::domains::BadgeKind;

pub(super) const MAX_RENDERED_MODULES: usize = 120;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ModuleSortMode {
    Name,
    MemoryDesc,
}

pub(in crate::domains::configs_audit) fn format_loaded_modules_badge(
    count: usize,
    loc: UiLocale,
) -> String {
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
