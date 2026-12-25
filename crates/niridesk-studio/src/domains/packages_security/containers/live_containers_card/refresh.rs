//! State bundles, container list renderer, async refresh loop, and hook lifecycle cleanup.
//!
//! - **What this file owns**: `LiveCardState`, `LiveCardWeakWidgets`, `LiveCardRenderers`,
//!   `build_render_containers_ui`, `build_refresh_all`, and `wire_sync_and_destroy_hooks`.
//! - **Explicitly does NOT touch**: Individual container row markup (`container_row.rs`), pure
//!   runtime status copy (`runtime_status.rs`), or Waydroid tile rendering (`waydroid_section.rs`).
//! - **Cycle-free ownership invariant**: `render_containers_ui` captures only individual state
//!   `Rc`s plus **weak** slot/widget references (never strong handles to `refresh_all_fn` or
//!   `render_containers_slot`), and `connect_destroy` clears both slots and the shared domain hook.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    LiveContainersReport, WaydroidAppsReport, probe_live_containers, probe_waydroid_apps,
};

use crate::domains::packages_security::shared::DomainSyncHooks;
use crate::domains::{DomainCoordinator, build_list, clear_box_children, set_badge_state};
use crate::runtime::{StudioInitialData, StudioRuntime};

use super::super::helpers::{
    RefreshContainersSlot, RenderContainersSlot, format_live_containers_badge,
};
use super::container_row::{ContainerRowCtx, build_container_row};
use super::runtime_status::{
    build_empty_containers_box, docker_chip_state, has_running_container,
    initial_containers_report, initial_waydroid_report, podman_chip_state,
};

/// Shared mutable state owned by the live containers & Waydroid card.
pub(super) struct LiveCardState {
    pub containers_state: Rc<RefCell<LiveContainersReport>>,
    pub waydroid_state: Rc<RefCell<WaydroidAppsReport>>,
    pub waydroid_query: Rc<RefCell<String>>,
    pub probed_once: Rc<Cell<bool>>,
    pub busy_flag: Rc<Cell<bool>>,
    pub refresh_all_fn: RefreshContainersSlot,
    pub render_containers_slot: RenderContainersSlot,
}

impl LiveCardState {
    pub(super) fn new(initial: &StudioInitialData) -> Self {
        Self {
            containers_state: Rc::new(RefCell::new(initial_containers_report(initial))),
            waydroid_state: Rc::new(RefCell::new(initial_waydroid_report(initial))),
            waydroid_query: Rc::new(RefCell::new(String::new())),
            probed_once: Rc::new(Cell::new(false)),
            busy_flag: Rc::new(Cell::new(false)),
            refresh_all_fn: Rc::new(RefCell::new(None)),
            render_containers_slot: Rc::new(RefCell::new(None)),
        }
    }
}

/// Weak widget handles captured by the container list renderer and refresh coordinator.
pub(super) struct LiveCardWeakWidgets {
    pub badge: glib::WeakRef<gtk4::Label>,
    pub docker_chip: glib::WeakRef<gtk4::Label>,
    pub podman_chip: glib::WeakRef<gtk4::Label>,
    pub list_box: glib::WeakRef<gtk4::Box>,
    pub refresh_btn: glib::WeakRef<gtk4::Button>,
}

/// Paired render closures invoked together whenever background probes complete.
pub(super) struct LiveCardRenderers {
    pub containers: Rc<dyn Fn()>,
    pub waydroid: Rc<dyn Fn()>,
}

/// Build the closure that re-renders the summary badge, runtime chips, and container rows.
pub(super) fn build_render_containers_ui(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    state: &LiveCardState,
    widgets: &LiveCardWeakWidgets,
    loc: UiLocale,
) -> Rc<dyn Fn()> {
    let rt_c = runtime.clone();
    let coord_c = coord.clone();
    // Clone individual Rc handles instead of the whole state bundle so the callback slots stay weak.
    let state_ref = Rc::clone(&state.containers_state);
    let probed_ref = Rc::clone(&state.probed_once);
    let busy_ref = Rc::clone(&state.busy_flag);
    let refresh_slot = Rc::downgrade(&state.refresh_all_fn);
    let render_slot = Rc::downgrade(&state.render_containers_slot);
    let badge_w = widgets.badge.clone();
    let d_chip_w = widgets.docker_chip.clone();
    let p_chip_w = widgets.podman_chip.clone();
    let list_w = widgets.list_box.clone();
    let ref_btn_w = widgets.refresh_btn.clone();

    Rc::new(move || {
        let (Some(badge), Some(d_chip), Some(p_chip), Some(list)) = (
            badge_w.upgrade(),
            d_chip_w.upgrade(),
            p_chip_w.upgrade(),
            list_w.upgrade(),
        ) else {
            return;
        };

        let rep = state_ref.borrow().clone();
        let probed = probed_ref.get();
        badge.set_text(&format_live_containers_badge(&rep.containers, loc));
        if has_running_container(&rep.containers) {
            badge.add_css_class("nd-badge-accent");
        } else {
            badge.remove_css_class("nd-badge-accent");
        }

        let (d_kind, d_txt) = docker_chip_state(&rep, loc);
        set_badge_state(&d_chip, d_kind, d_txt);

        let (p_kind, p_txt) = podman_chip_state(&rep, probed, loc);
        set_badge_state(&p_chip, p_kind, p_txt);

        clear_box_children(&list);

        if rep.containers.is_empty() {
            list.append(&build_empty_containers_box(
                &rep,
                probed,
                rt_c.read_only_mode,
                loc,
            ));
            return;
        }

        let row_ctx = ContainerRowCtx {
            runtime: &rt_c,
            coord: &coord_c,
            busy_flag: &busy_ref,
            refresh_slot: &refresh_slot,
            render_slot: &render_slot,
            refresh_btn_weak: &ref_btn_w,
            is_busy: busy_ref.get(),
            loc,
        };
        let cont_list = build_list();
        for cont in &rep.containers {
            cont_list.append(&build_container_row(cont, &row_ctx));
        }
        list.append(&cont_list);
    })
}

/// Build the async refresh closure probing Docker/Podman containers and Waydroid apps concurrently.
pub(super) fn build_refresh_all(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    state: &LiveCardState,
    refresh_btn_weak: &glib::WeakRef<gtk4::Button>,
    renderers: LiveCardRenderers,
    loc: UiLocale,
) -> Rc<dyn Fn(bool)> {
    let rt_c = runtime.clone();
    let coord_c = coord.clone();
    let cont_ref = Rc::clone(&state.containers_state);
    let wd_ref = Rc::clone(&state.waydroid_state);
    let probed_ref = Rc::clone(&state.probed_once);
    let busy_ref = Rc::clone(&state.busy_flag);
    let ref_btn = refresh_btn_weak.clone();

    Rc::new(move |show_toast: bool| {
        // Read-only probes stay functional in `read_only_mode` (only mutating actions are blocked).
        if busy_ref.get() {
            return;
        }
        if let Some(b) = ref_btn.upgrade() {
            b.set_sensitive(false);
        }
        let btn_done = ref_btn.clone();
        let cont_done = Rc::clone(&cont_ref);
        let wd_done = Rc::clone(&wd_ref);
        let probed_done = Rc::clone(&probed_ref);
        let rc_done = Rc::clone(&renderers.containers);
        let rw_done = Rc::clone(&renderers.waydroid);
        let coord_done = coord_c.clone();

        coord_c.spawn_scoped(
            &rt_c,
            async move { tokio::join!(probe_live_containers(), probe_waydroid_apps()) },
            move |(cont_rep, wd_rep)| {
                if let Some(b) = btn_done.upgrade() {
                    b.set_sensitive(true);
                }
                *cont_done.borrow_mut() = cont_rep;
                *wd_done.borrow_mut() = wd_rep;
                probed_done.set(true);
                rc_done();
                rw_done();
                if show_toast {
                    coord_done.toast(tr(
                        loc,
                        "已刷新实时容器与 Waydroid 应用列表。",
                        "Refreshed live containers and Waydroid apps.",
                    ));
                }
            },
        );
    })
}

/// Register the card's cross-domain refresh hook and clear all callback slots on destroy.
pub(super) fn wire_sync_and_destroy_hooks(
    card: &gtk4::Box,
    state: &LiveCardState,
    hooks: &DomainSyncHooks,
    refresh_all: &Rc<dyn Fn(bool)>,
) {
    let ra = Rc::clone(refresh_all);
    *hooks.refresh_live_containers_ui.borrow_mut() = Some(Rc::new(move || {
        ra(false);
    }));

    let ra_clear = Rc::clone(&state.refresh_all_fn);
    let rc_clear = Rc::clone(&state.render_containers_slot);
    let hook_clear = Rc::clone(&hooks.refresh_live_containers_ui);
    card.connect_destroy(move |_| {
        ra_clear.borrow_mut().take();
        rc_clear.borrow_mut().take();
        hook_clear.borrow_mut().take();
    });
}
