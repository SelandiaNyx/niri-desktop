//! Lifecycle for one "Live containers" card. Container and Android probes
//! complete independently, never blocking GTK or each other's render paths.
//! Busy generations invalidate stale confirmations, old rows and late reads.
//! The only backreferences to widgets and refresh slots are weak.

use std::cell::RefCell;
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::flatpak_containers::{
    ContainerInventory, ContainerIssue, probe_container_inventory,
};
use niridesk_sys::{ContainerRuntime, LiveContainersReport};

use crate::domains::packages_security::shared::DomainSyncHooks;
use crate::domains::{
    BadgeKind, DomainCoordinator, build_list, clear_box_children, make_pill_button, set_badge_state,
};
use crate::runtime::{StudioInitialData, StudioRuntime};

use super::super::actions_and_logs::RowActions;
use super::super::helpers::{
    RefreshContainersSlot, RefreshHandler, RefreshRequest, Revision, format_live_containers_badge,
    issue_message,
};
use super::container_row::build_container_row;
use super::runtime_status::{
    build_empty_containers_box, docker_chip_state, has_running_container,
    initial_containers_report, podman_chip_state,
};

pub(super) struct LiveCardState {
    seed: LiveContainersReport,
    containers: Rc<RefCell<Option<Rc<ContainerInventory>>>>,
    pub(super) revision: Rc<Revision>,
    pub refresh_all_fn: RefreshContainersSlot,
}

impl LiveCardState {
    pub(super) fn new(initial: &StudioInitialData) -> Self {
        Self {
            seed: initial_containers_report(initial),
            containers: Rc::default(),
            revision: Rc::default(),
            refresh_all_fn: Rc::default(),
        }
    }
}

#[derive(Clone)]
pub(super) struct LiveCardWeakWidgets {
    pub badge: glib::WeakRef<gtk4::Label>,
    pub docker_chip: glib::WeakRef<gtk4::Label>,
    pub podman_chip: glib::WeakRef<gtk4::Label>,
    pub list_box: glib::WeakRef<gtk4::Box>,
    pub refresh_btn: glib::WeakRef<gtk4::Button>,
}

impl LiveCardWeakWidgets {
    fn set_sensitive(&self, sensitive: bool) {
        if let Some(list) = self.list_box.upgrade() {
            list.set_sensitive(sensitive);
        }
        if let Some(btn) = self.refresh_btn.upgrade() {
            btn.set_sensitive(sensitive);
        }
    }
}

pub(super) struct LiveCardRenderers {
    pub containers: Rc<dyn Fn()>,
    pub waydroid: RefreshHandler,
}

fn render_warning(
    list: &gtk4::Box,
    runtime: ContainerRuntime,
    issue: ContainerIssue,
    loc: UiLocale,
) {
    if issue == ContainerIssue::Missing {
        return;
    }
    let message = format!("{} · {}", runtime.label(), issue_message(issue, loc));
    let label = gtk4::Label::new(Some(&message));
    label.add_css_class("nd-caption");
    label.set_wrap(true);
    label.set_xalign(0.0);
    list.append(&label);
}

/// Render at most one small group per interaction. A first load of two
/// engines with hundreds of rows should not allocate thousands of widgets
/// on the GTK thread. The load-more button only keeps a weak parent.
fn append_page(
    rows: &gtk4::Box,
    snapshot: Rc<ContainerInventory>,
    ctx: Rc<RowActions>,
    start: usize,
) {
    const PAGE: usize = 32;
    let containers = &snapshot.report().containers;
    let end = start.saturating_add(PAGE).min(containers.len());
    let Some(page) = containers.get(start..end) else {
        return;
    };
    for row in page {
        rows.append(&build_container_row(row, snapshot.target(row), &ctx));
    }
    if end == containers.len() {
        return;
    }
    let show_more = make_pill_button(tr(ctx.loc, "显示更多容器", "Show more containers"), false);
    show_more.set_halign(gtk4::Align::Center);
    let parent = rows.downgrade();
    show_more.connect_clicked(move |button| {
        if !ctx.active() || button.parent().is_none() {
            return;
        }
        if let Some(list) = parent.upgrade() {
            list.remove(button);
            append_page(&list, snapshot.clone(), ctx.clone(), end);
        }
    });
    rows.append(&show_more);
}

fn inventory_badge(
    rep: &LiveContainersReport,
    probed: bool,
    preview: bool,
    loc: UiLocale,
) -> String {
    if !probed {
        return if preview {
            tr(loc, "只读预览", "Preview")
        } else {
            tr(loc, "未查询", "Not queried")
        }
        .to_owned();
    }
    if !rep.docker_daemon_reachable && !rep.podman_reachable {
        return tr(loc, "未连接", "Unavailable").to_owned();
    }
    if rep.docker_installed && !rep.docker_daemon_reachable
        || rep.podman_installed && !rep.podman_reachable
    {
        return format!(
            "{} · {}",
            tr(loc, "部分可用", "Partial"),
            rep.containers.len()
        );
    }
    format_live_containers_badge(&rep.containers, loc)
}

pub(super) fn build_render_containers_ui(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    state: &LiveCardState,
    widgets: &LiveCardWeakWidgets,
    loc: UiLocale,
) -> Rc<dyn Fn()> {
    let runtime = runtime.clone();
    let coord = coord.clone();
    let seed = state.seed.clone();
    let inventory = state.containers.clone();
    let revision = state.revision.clone();
    let refresh = Rc::downgrade(&state.refresh_all_fn);
    let widgets = widgets.clone();

    Rc::new(move || {
        let (Some(badge), Some(docker), Some(podman), Some(list)) = (
            widgets.badge.upgrade(),
            widgets.docker_chip.upgrade(),
            widgets.podman_chip.upgrade(),
            widgets.list_box.upgrade(),
        ) else {
            return;
        };
        let view = inventory.borrow();
        let rep = view.as_deref().map_or(&seed, ContainerInventory::report);
        let probed = view.is_some();
        badge.set_text(&inventory_badge(rep, probed, runtime.read_only_mode, loc));
        if has_running_container(&rep.containers) {
            badge.add_css_class("nd-badge-accent");
        } else {
            badge.remove_css_class("nd-badge-accent");
        }
        if probed {
            let (kind, text) = docker_chip_state(rep, loc);
            set_badge_state(&docker, kind, text);
            let (kind, text) = podman_chip_state(rep, true, loc);
            set_badge_state(&podman, kind, text);
        } else {
            for (chip, engine) in [
                (&docker, ContainerRuntime::Docker),
                (&podman, ContainerRuntime::Podman),
            ] {
                let installed = match engine {
                    ContainerRuntime::Docker => rep.docker_installed,
                    ContainerRuntime::Podman => rep.podman_installed,
                };
                let state = if installed {
                    tr(loc, "已安装", "Installed")
                } else {
                    tr(loc, "未检测到", "Not detected")
                };
                let label = format!("{} · {}", engine.label(), state);
                set_badge_state(chip, BadgeKind::Neutral, &label);
            }
        }
        clear_box_children(&list);
        if let Some(snapshot) = view.as_ref() {
            // A working second engine must never hide why the first was skipped.
            for engine in [ContainerRuntime::Docker, ContainerRuntime::Podman] {
                if let Some(reason) = snapshot.issue(engine) {
                    render_warning(&list, engine, reason, loc);
                }
            }
        }
        if rep.containers.is_empty() {
            // If installed engines are unavailable, the precise issue labels
            // above replace any blanket claim that no containers exist.
            if !probed
                || rep.docker_daemon_reachable
                || rep.podman_reachable
                || (!rep.docker_installed && !rep.podman_installed)
            {
                list.append(&build_empty_containers_box(
                    rep,
                    probed,
                    runtime.read_only_mode,
                    loc,
                ));
            }
            return;
        }
        let ctx = Rc::new(RowActions {
            runtime: runtime.clone(),
            coord: coord.clone(),
            generation: revision.current(),
            revision: revision.clone(),
            refresh: refresh.clone(),
            list: widgets.list_box.clone(),
            refresh_btn: widgets.refresh_btn.clone(),
            loc,
        });
        if let Some(snapshot) = view.as_ref() {
            let rows = build_list();
            append_page(&rows, snapshot.clone(), ctx, 0);
            list.append(&rows);
        }
    })
}

pub(super) fn build_refresh_all(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    state: &LiveCardState,
    widgets: &LiveCardWeakWidgets,
    renderers: LiveCardRenderers,
    loc: UiLocale,
) -> RefreshHandler {
    let rt = runtime.clone();
    let coord = coord.clone();
    let inventory = state.containers.clone();
    let revision = state.revision.clone();
    let widgets = widgets.clone();
    Rc::new(move |request| {
        if rt.read_only_mode || widgets.list_box.upgrade().is_none() {
            return;
        }
        if request == RefreshRequest::Synchronize {
            (renderers.waydroid)(request);
        }
        let Some(job) = revision.begin(revision.current()) else {
            return;
        };
        if !request.probes_containers() {
            // Initial construction and service changes only invalidate rows.
            // Do not open docker.socket or create a Podman store implicitly.
            inventory.borrow_mut().take();
            if revision.finish(job) {
                (renderers.containers)();
                widgets.set_sensitive(true);
            }
            return;
        }
        widgets.set_sensitive(false);
        if let Some(badge) = widgets.badge.upgrade() {
            badge.set_text(tr(loc, "查询中…", "Checking…"));
        }
        // Detach old popovers now. Do not leave sensitive text visible during
        // a slow daemon read or let an old menu revive after a failed refresh.
        if let Some(list) = widgets.list_box.upgrade() {
            clear_box_children(&list);
        }
        let revision = revision.clone();
        let controls = widgets.clone();
        let view = inventory.clone();
        let render = renderers.containers.clone();
        let feedback = coord.feedback();
        coord.spawn_scoped(&rt, probe_container_inventory(), move |snapshot| {
            if !revision.finish(job) {
                return;
            }
            let unavailable =
                !snapshot.report().docker_daemon_reachable && !snapshot.report().podman_reachable;
            *view.borrow_mut() = Some(Rc::new(snapshot));
            render();
            controls.set_sensitive(true);
            if request == RefreshRequest::Manual {
                feedback.toast(if unavailable {
                    tr(
                        loc,
                        "没有可访问的本机容器引擎。",
                        "No local container engine is available.",
                    )
                } else {
                    tr(
                        loc,
                        "已刷新本机容器列表。",
                        "Local container list refreshed.",
                    )
                });
            }
        });
    })
}

pub(super) fn wire_sync_and_destroy_hooks(
    card: &gtk4::Box,
    state: &LiveCardState,
    hooks: &DomainSyncHooks,
    refresh_all: &RefreshHandler,
) {
    let refresh = Rc::downgrade(refresh_all);
    let callback: Rc<dyn Fn()> = Rc::new(move || {
        if let Some(refresh) = refresh.upgrade() {
            refresh(RefreshRequest::Synchronize);
        }
    });
    let owner = Rc::downgrade(&callback);
    let slot = hooks.refresh_live_containers_ui.clone();
    *slot.borrow_mut() = Some(callback);
    let local = state.refresh_all_fn.clone();
    let revision = state.revision.clone();
    card.connect_destroy(move |_| {
        revision.retire();
        local.borrow_mut().take();
        // A rebuilt card may already own the hook when GTK destroys its predecessor.
        let belongs = slot
            .borrow()
            .as_ref()
            .is_some_and(|current| owner.upgrade().is_some_and(|old| Rc::ptr_eq(current, &old)));
        if belongs {
            slot.borrow_mut().take();
        }
    });
}

#[cfg(test)]
mod tests;
