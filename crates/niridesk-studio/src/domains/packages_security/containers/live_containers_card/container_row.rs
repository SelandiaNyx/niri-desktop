//! Single live container row builder, metadata formatting, action buttons, and logs menu wiring.
//!
//! - **What this file owns**: `ContainerRowCtx`, `format_container_meta`, and `build_container_row`
//!   (runtime badge, ellipsized name/metadata, state badge, Start/Stop/Restart controls, and lazy
//!   logs popover trigger with GTK-managed ownership).
//! - **Explicitly does NOT touch**: Popover contents (`actions_and_logs.rs`), container list
//!   refresh orchestration (`refresh.rs`), or Waydroid apps (`waydroid_section.rs`).
//! - **Safety & cycle discipline**: Uses `WeakRefreshContainersSlot`, `WeakRenderContainersSlot`,
//!   and `glib::WeakRef` for button wiring. GTK disposes its own popover.

use std::cell::Cell;
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{ContainerAction, ContainerState, LiveContainerInfo};

use crate::domains::{
    DomainCoordinator, configure_ellipsize, make_pill_button, set_badge_state, set_pointer,
};
use crate::runtime::StudioRuntime;

use super::super::actions_and_logs::{build_container_logs_popover, wire_container_action_button};
pub(super) use super::super::helpers::format_short_container_id;
#[cfg(test)]
pub(super) use super::super::helpers::sanitize_single_line as sanitize_container_display_text;
use super::super::helpers::{
    MAX_CONTAINER_NAME_CHARS, WeakRefreshContainersSlot, WeakRenderContainersSlot,
    format_container_state_label, sanitize_single_line,
};

const MAX_CONTAINER_IMAGE_CHARS: usize = 160;
const MAX_CONTAINER_STATUS_CHARS: usize = 120;
const MAX_CONTAINER_PORTS_CHARS: usize = 160;

/// Sanitize a container display name strictly for UI rendering.
pub(super) fn format_container_name(raw_name: &str) -> String {
    sanitize_single_line(raw_name, MAX_CONTAINER_NAME_CHARS)
}

/// Shared borrowed context passed to each container row builder without inflating parameter lists.
pub(super) struct ContainerRowCtx<'a> {
    pub runtime: &'a StudioRuntime,
    pub coord: &'a DomainCoordinator,
    pub busy_flag: &'a Rc<Cell<bool>>,
    pub refresh_slot: &'a WeakRefreshContainersSlot,
    pub render_slot: &'a WeakRenderContainersSlot,
    pub refresh_btn_weak: &'a glib::WeakRef<gtk4::Button>,
    pub is_busy: bool,
    pub loc: UiLocale,
}

/// Format the sanitized secondary metadata line (`short_id · image · status [· ports]`).
pub(super) fn format_container_meta(cont: &LiveContainerInfo) -> String {
    let mut meta_parts: Vec<String> = Vec::with_capacity(4);
    let id = format_short_container_id(&cont.id);
    if !id.is_empty() {
        meta_parts.push(id);
    }
    let image = sanitize_single_line(&cont.image, MAX_CONTAINER_IMAGE_CHARS);
    if !image.is_empty() {
        meta_parts.push(image);
    }
    let status = sanitize_single_line(&cont.status, MAX_CONTAINER_STATUS_CHARS);
    if !status.is_empty() {
        meta_parts.push(status);
    }
    let ports = sanitize_single_line(&cont.ports, MAX_CONTAINER_PORTS_CHARS);
    if !ports.is_empty() {
        meta_parts.push(ports);
    }
    meta_parts.join(" · ")
}

/// Build one compact horizontal row representing a Docker or Podman container instance.
pub(super) fn build_container_row(cont: &LiveContainerInfo, ctx: &ContainerRowCtx<'_>) -> gtk4::Box {
    let loc = ctx.loc;
    let ro = ctx.runtime.read_only_mode;

    let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    row.add_css_class("nd-row");
    row.add_css_class("compact");

    let rt_badge = gtk4::Label::new(Some(cont.runtime.label()));
    rt_badge.add_css_class("nd-badge");
    rt_badge.add_css_class("nd-badge-accent");
    rt_badge.set_valign(gtk4::Align::Center);
    row.append(&rt_badge);

    let info_col = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
    info_col.add_css_class("nd-user-content");
    info_col.set_hexpand(true);

    let name_lbl = gtk4::Label::new(Some(&format_container_name(&cont.name)));
    name_lbl.add_css_class("nd-row-title");
    name_lbl.add_css_class("nd-user-content");
    name_lbl.set_halign(gtk4::Align::Start);
    configure_ellipsize(&name_lbl, 28);

    let meta_lbl = gtk4::Label::new(Some(&format_container_meta(cont)));
    meta_lbl.add_css_class("nd-caption");
    meta_lbl.add_css_class("nd-user-content");
    meta_lbl.set_halign(gtk4::Align::Start);
    configure_ellipsize(&meta_lbl, 56);

    info_col.append(&name_lbl);
    info_col.append(&meta_lbl);
    row.append(&info_col);

    let (state_kind, state_txt) = format_container_state_label(cont.state, loc);
    let state_badge = gtk4::Label::new(None);
    set_badge_state(&state_badge, state_kind, state_txt);
    state_badge.set_valign(gtk4::Align::Center);
    row.append(&state_badge);

    // Action buttons: Start or Stop + Restart
    if cont.state == ContainerState::Running {
        let restart_btn = make_pill_button(tr(loc, "重启", "Restart"), false);
        let stop_btn = gtk4::Button::with_label(tr(loc, "停止", "Stop"));
        stop_btn.add_css_class("nd-action-danger");
        set_pointer(&stop_btn);

        if ro || ctx.is_busy {
            restart_btn.set_sensitive(false);
            stop_btn.set_sensitive(false);
            if ro {
                restart_btn.set_tooltip_text(Some(tr(loc, "只读预览模式", "Read-only preview")));
                stop_btn.set_tooltip_text(Some(tr(loc, "只读预览模式", "Read-only preview")));
            }
        }

        wire_container_action_button(
            &restart_btn,
            cont,
            ContainerAction::Restart,
            ctx.runtime,
            ctx.coord,
            ctx.busy_flag,
            ctx.refresh_slot,
            ctx.render_slot,
            ctx.refresh_btn_weak,
            loc,
        );
        wire_container_action_button(
            &stop_btn,
            cont,
            ContainerAction::Stop,
            ctx.runtime,
            ctx.coord,
            ctx.busy_flag,
            ctx.refresh_slot,
            ctx.render_slot,
            ctx.refresh_btn_weak,
            loc,
        );
        row.append(&restart_btn);
        row.append(&stop_btn);
    } else {
        let start_btn = make_pill_button(tr(loc, "启动", "Start"), false);
        if ro || ctx.is_busy {
            start_btn.set_sensitive(false);
            if ro {
                start_btn.set_tooltip_text(Some(tr(loc, "只读预览模式", "Read-only preview")));
            }
        }
        wire_container_action_button(
            &start_btn,
            cont,
            ContainerAction::Start,
            ctx.runtime,
            ctx.coord,
            ctx.busy_flag,
            ctx.refresh_slot,
            ctx.render_slot,
            ctx.refresh_btn_weak,
            loc,
        );
        row.append(&start_btn);
    }

    row.append(&build_logs_menu_button(cont, ctx.runtime, ctx.coord, loc));
    row
}

/// Build the lazy logs popover trigger and clear its popover on widget destruction.
fn build_logs_menu_button(
    cont: &LiveContainerInfo,
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    loc: UiLocale,
) -> gtk4::MenuButton {
    let logs_btn = gtk4::MenuButton::builder()
        .label(tr(loc, "日志", "Logs"))
        .valign(gtk4::Align::Center)
        .build();
    logs_btn.add_css_class("nd-cpu-menu");
    set_pointer(&logs_btn);
    logs_btn.set_tooltip_text(Some(tr(
        loc,
        "查看该容器最近 80 行运行日志",
        "Inspect the last 80 lines of container logs",
    )));
    let cont_owned = cont.clone();
    let rt_log = runtime.clone();
    let coord_log = coord.clone();
    // GtkMenuButton disposes its own popup before emitting destroy. A late
    // set_popover call would update accessibility on a freed toggle.
    logs_btn.set_create_popup_func(move |mb| {
        let pop = build_container_logs_popover(&cont_owned, &rt_log, &coord_log, loc);
        mb.set_popover(Some(&pop));
    });
    logs_btn
}
