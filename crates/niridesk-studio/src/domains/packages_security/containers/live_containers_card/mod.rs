//! Live Docker/Podman container inventory card (`"pkg-live-containers"`).
//!
//! - **What this file owns**: Thin facade `build_live_containers_card` assembling the card header,
//!   runtime status chips, bounded container scroller, embedded `waydroid_section`, and delegated
//!   render/refresh/destroy wiring across cohesive leaf modules:
//!   - `runtime_status`: initial report builders and pure Docker/Podman status & empty-state copy.
//!   - `container_row`: single container row builder, metadata formatter, action & logs wiring.
//!   - `refresh`: weak-ref state/widget bundles, render closure, async probe loop, and hook cleanup.
//! - **Explicitly does NOT touch**: Daemon Polkit controls (`virt_overview_card.rs`), container
//!   logs popover internals (`actions_and_logs.rs`), or Waydroid tile rendering (`waydroid_section.rs`).

mod container_row;
mod refresh;
mod runtime_status;
#[cfg(test)]
mod tests;

use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;

use crate::domains::packages_security::shared::{AppControlShared, DomainSyncHooks};
use crate::domains::{DomainCoordinator, build_section_card, make_pill_button};
use crate::runtime::{StudioInitialData, StudioRuntime};

use super::waydroid_section::build_render_waydroid_ui;
use self::refresh::{
    LiveCardRenderers, LiveCardState, LiveCardWeakWidgets, build_refresh_all,
    build_render_containers_ui, wire_sync_and_destroy_hooks,
};

/// Build `"pkg-live-containers"` card: live Docker/Podman containers + Logs popover + Waydroid apps launcher.
pub(in crate::domains::packages_security) fn build_live_containers_card(
    runtime: &StudioRuntime,
    initial: &StudioInitialData,
    coord: &DomainCoordinator,
    shared: &AppControlShared,
    hooks: &DomainSyncHooks,
    loc: UiLocale,
) -> gtk4::Box {
    let (card, actions, body) = build_section_card(
        tr(
            loc,
            "实时容器管理与 Waydroid 应用启动器",
            "Live Containers & Waydroid Apps",
        ),
        Some(tr(
            loc,
            "启停或重启 Docker 与 Podman 容器、查看最近运行日志，并快速启动 Waydroid Android 应用。",
            "Start, stop, restart, and inspect logs for Docker/Podman containers, and launch Waydroid Android apps.",
        )),
    );

    let summary_badge = gtk4::Label::new(None);
    summary_badge.add_css_class("nd-badge");
    summary_badge.add_css_class("nd-tabular");

    let refresh_btn = make_pill_button(tr(loc, "刷新", "Refresh"), false);
    refresh_btn.set_tooltip_text(Some(tr(
        loc,
        "重新查询运行中及已停止的容器和 Waydroid 应用列表",
        "Refresh Docker/Podman containers and Waydroid Android apps",
    )));

    actions.append(&summary_badge);
    actions.append(&refresh_btn);

    let state = LiveCardState::new(initial);

    // Runtime pills bar
    let runtime_bar = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let docker_chip = gtk4::Label::new(None);
    let podman_chip = gtk4::Label::new(None);
    runtime_bar.append(&docker_chip);
    runtime_bar.append(&podman_chip);
    body.append(&runtime_bar);

    // Live Docker/Podman container rows (bounded height so many containers never push Waydroid offscreen)
    let containers_list_box = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    let containers_scroller = gtk4::ScrolledWindow::builder()
        .hscrollbar_policy(gtk4::PolicyType::Never)
        .vscrollbar_policy(gtk4::PolicyType::Automatic)
        .min_content_height(60)
        .max_content_height(360)
        .propagate_natural_height(true)
        .hexpand(true)
        .child(&containers_list_box)
        .build();
    body.append(&containers_scroller);

    // Waydroid launcher section
    let waydroid_section = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
    body.append(&waydroid_section);

    let widgets = LiveCardWeakWidgets {
        badge: summary_badge.downgrade(),
        docker_chip: docker_chip.downgrade(),
        podman_chip: podman_chip.downgrade(),
        list_box: containers_list_box.downgrade(),
        refresh_btn: refresh_btn.downgrade(),
    };

    let render_containers_ui = build_render_containers_ui(runtime, coord, &state, &widgets, loc);
    *state.render_containers_slot.borrow_mut() = Some(Rc::clone(&render_containers_ui));

    let render_waydroid_ui = build_render_waydroid_ui(
        runtime,
        coord,
        shared,
        &state.waydroid_state,
        &state.probed_once,
        &state.waydroid_query,
        &waydroid_section,
        loc,
    );

    let renderers = LiveCardRenderers {
        containers: Rc::clone(&render_containers_ui),
        waydroid: Rc::clone(&render_waydroid_ui),
    };
    let refresh_all = build_refresh_all(
        runtime,
        coord,
        &state,
        &widgets.refresh_btn,
        renderers,
        loc,
    );
    *state.refresh_all_fn.borrow_mut() = Some(Rc::clone(&refresh_all));

    wire_sync_and_destroy_hooks(&card, &state, hooks, &refresh_all);

    render_containers_ui();
    render_waydroid_ui();

    if !runtime.read_only_mode {
        refresh_all(false);
    }

    let ra = Rc::clone(&refresh_all);
    refresh_btn.connect_clicked(move |_| {
        ra(true);
    });

    card
}
