//! Shared constants, slot aliases, state formatters, and Waydroid search filter for containers UI.
//!
//! - **What this file owns**: `CONTAINER_LOG_TAIL_LINES`, callback slot type aliases,
//!   `short_container_id`, `format_container_state_label`, `format_live_containers_badge`,
//!   `format_waydroid_count_badge`, and `filter_waydroid_apps`.
//! - **Explicitly does NOT touch**: Never spawns container CLI probes or constructs GTK widgets.

use std::cell::RefCell;
use std::rc::Rc;

use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{ContainerState, LiveContainerInfo, WaydroidAppInfo};

use crate::domains::{BadgeKind, score_search_match};

pub(super) const CONTAINER_LOG_TAIL_LINES: usize = 80;

pub(super) type RefreshContainersSlot = Rc<RefCell<Option<Rc<dyn Fn(bool)>>>>;
pub(super) type WeakRefreshContainersSlot = std::rc::Weak<RefCell<Option<Rc<dyn Fn(bool)>>>>;
pub(super) type RenderContainersSlot = Rc<RefCell<Option<Rc<dyn Fn()>>>>;
pub(super) type WeakRenderContainersSlot = std::rc::Weak<RefCell<Option<Rc<dyn Fn()>>>>;

#[cfg(test)]
pub(in crate::domains::packages_security) fn short_container_id(id: &str) -> &str {
    if id.len() > 12 && id.is_char_boundary(12) {
        &id[..12]
    } else {
        id
    }
}

pub(in crate::domains::packages_security) fn format_container_state_label(
    state: ContainerState,
    loc: UiLocale,
) -> (BadgeKind, &'static str) {
    match state {
        ContainerState::Running => (BadgeKind::Ok, tr(loc, "运行中", "Running")),
        ContainerState::Paused => (BadgeKind::Warn, tr(loc, "已暂停", "Paused")),
        ContainerState::Exited | ContainerState::Other => {
            (BadgeKind::Neutral, tr(loc, "已停止", "Exited"))
        }
    }
}

pub(in crate::domains::packages_security) fn format_live_containers_badge(
    containers: &[LiveContainerInfo],
    loc: UiLocale,
) -> String {
    if containers.is_empty() {
        return tr(loc, "暂无容器", "No Containers").to_string();
    }
    let running = containers
        .iter()
        .filter(|c| c.state == ContainerState::Running)
        .count();
    let total = containers.len();
    match loc {
        UiLocale::ZhCn => format!("{running} 运行中 · 共 {total} 个"),
        UiLocale::EnUs => format!("{running} Running · {total} Total"),
    }
}

pub(in crate::domains::packages_security) fn format_waydroid_count_badge(
    count: usize,
    loc: UiLocale,
) -> String {
    match loc {
        UiLocale::ZhCn => format!("{count} 款应用"),
        UiLocale::EnUs => format!("{count} Apps"),
    }
}

pub(in crate::domains::packages_security) fn filter_waydroid_apps<'a>(
    apps: &'a [WaydroidAppInfo],
    query: &str,
) -> Vec<&'a WaydroidAppInfo> {
    let trimmed = query.trim();
    if trimmed.is_empty() {
        return apps.iter().collect();
    }
    let mut scored: Vec<(u32, usize, &'a WaydroidAppInfo)> = apps
        .iter()
        .enumerate()
        .filter_map(|(idx, app)| {
            let score = score_search_match(trimmed, &[&app.name, &app.package_name], &[])?;
            Some((score, idx, app))
        })
        .collect();
    scored.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    scored.into_iter().map(|(_, _, app)| app).collect()
}
