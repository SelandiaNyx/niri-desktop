//! Live Docker/Podman container inventory card (`"pkg-live-containers"`).
//!
//! - **What this file owns**: Thin facade `build_live_containers_card` assembling the card header,
//!   runtime status chips, bounded container scroller, embedded `waydroid_section`, and delegated
//!   render/refresh/destroy wiring across cohesive leaf modules:
//!   - `runtime_status`: initial report builders and pure Docker/Podman status & empty-state copy.
//!   - `container_row`: single container row builder, metadata formatter, action & logs wiring.
//!   - `scheduling`: explicitly reviewed CPU limits on one running container.
//!   - `refresh`: weak-ref state/widget bundles, render closure, async probe loop, and hook cleanup.
//! - **Explicitly does NOT touch**: Daemon Polkit controls (`virt_overview_card.rs`), container
//!   logs popover internals (`actions_and_logs.rs`), or Waydroid tile rendering (`waydroid_section.rs`).

mod container_row;
mod refresh;
mod runtime_status;
mod scheduling;
#[cfg(test)]
mod tests;

use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;

use crate::domains::packages_security::shared::{AppControlShared, DomainSyncHooks};
use crate::domains::{DomainCoordinator, build_section_card, confirm_action, make_pill_button};
use crate::runtime::{StudioInitialData, StudioRuntime};

use self::refresh::{
    LiveCardRenderers, LiveCardState, LiveCardWeakWidgets, build_refresh_all,
    build_render_containers_ui, wire_sync_and_destroy_hooks,
};
use super::helpers::RefreshRequest;
use super::waydroid_section::build_waydroid_section;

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
            "管理本机 Docker 与 Podman 容器、查看近期日志，并启动 Waydroid 应用。",
            "Manage local Docker and Podman containers, inspect recent logs, and launch Waydroid apps.",
        )),
    );

    let summary_badge = gtk4::Label::new(None);
    summary_badge.add_css_class("nd-badge");
    summary_badge.add_css_class("nd-tabular");

    let refresh_btn = make_pill_button(tr(loc, "查询容器", "Load containers"), false);
    refresh_btn.set_sensitive(!runtime.read_only_mode);
    refresh_btn.set_tooltip_text(Some(tr(
        loc,
        "仅读取本机容器，连接时可能启动本机服务。",
        "Read local containers. Connecting can start a local service.",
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

    let renderers = LiveCardRenderers {
        containers: Rc::clone(&render_containers_ui),
        waydroid: build_waydroid_section(runtime, coord, shared, &waydroid_section, loc),
    };
    let refresh_all = build_refresh_all(runtime, coord, &state, &widgets, renderers, loc);
    *state.refresh_all_fn.borrow_mut() = Some(Rc::clone(&refresh_all));

    wire_sync_and_destroy_hooks(&card, &state, hooks, &refresh_all);

    render_containers_ui();

    if !runtime.read_only_mode {
        refresh_all(RefreshRequest::Synchronize);
    }

    // Opening a socket-activated Docker service may start containers with
    // restart policies. Even a read-only Podman query can create storage.
    // Do not carry approval across a service change or a rebuilt card.
    let ra = Rc::downgrade(&refresh_all);
    let revision = state.revision.clone();
    refresh_btn.connect_clicked(move |button| {
        let token = revision.current();
        if !revision.valid(token) || !button.is_sensitive() {
            return;
        }
        let ra = ra.clone();
        let revision = revision.clone();
        confirm_action(
            Some(button),
            tr(loc, "查询本机容器？", "Load local containers?"),
            tr(
                loc,
                "连接可能启动本机 Docker 服务及设为自动启动的容器，或初始化 Podman 存储。不会连接远程引擎。",
                "Connecting may start Docker and containers configured to restart, or initialize Podman storage. Only local engines will be queried.",
            ),
            tr(loc, "查询", "Load"),
            move || {
                if revision.valid(token) && let Some(run) = ra.upgrade() {
                    run(RefreshRequest::Manual);
                }
            },
        );
    });

    card
}
