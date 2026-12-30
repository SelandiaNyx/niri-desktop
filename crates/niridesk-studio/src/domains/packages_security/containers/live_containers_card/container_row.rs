//! Single live container row builder, metadata formatting, action buttons, and logs menu wiring.
//!
//! Only backend-verified targets carry action handlers. Unknown, paused and
//! transitional states never receive a default Start action. The controller
//! owns weak widget references and GTK owns the lazy log popover.

use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_sys::flatpak_containers::ContainerTarget;
use niridesk_sys::{ContainerAction, LiveContainerInfo};

use crate::domains::{configure_ellipsize, make_pill_button, set_badge_state, set_pointer};

use super::super::actions_and_logs::{
    RowActions, build_container_logs_popover, wire_container_action_button,
};
pub(super) use super::super::helpers::format_short_container_id;
#[cfg(test)]
pub(super) use super::super::helpers::sanitize_single_line as sanitize_container_display_text;
use super::super::helpers::{
    MAX_CONTAINER_NAME_CHARS, format_container_state_label, local_scope, sanitize_single_line,
};

const MAX_CONTAINER_IMAGE_CHARS: usize = 160;
const MAX_CONTAINER_STATUS_CHARS: usize = 120;
const MAX_CONTAINER_PORTS_CHARS: usize = 160;

/// Sanitize a container display name strictly for UI rendering.
pub(super) fn format_container_name(raw_name: &str) -> String {
    sanitize_single_line(raw_name, MAX_CONTAINER_NAME_CHARS)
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
pub(super) fn build_container_row(
    cont: &LiveContainerInfo,
    target: Option<&ContainerTarget>,
    ctx: &Rc<RowActions>,
) -> gtk4::Box {
    let loc = ctx.loc;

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

    let Some(target) = target else {
        let readonly = gtk4::Label::new(Some(tr(loc, "仅查看", "View only")));
        readonly.add_css_class("nd-caption");
        row.append(&readonly);
        return row;
    };
    let scope = local_scope(target.scope(), loc);
    rt_badge.set_tooltip_text(Some(scope));
    name_lbl.set_tooltip_text(Some(&format!(
        "{scope}\n{}\n{}",
        format_container_name(&cont.name),
        cont.id
    )));
    for action in [
        ContainerAction::Start,
        ContainerAction::Restart,
        ContainerAction::Stop,
    ] {
        if !target.permits(action) {
            continue;
        }
        let button = match action {
            ContainerAction::Start => make_pill_button(tr(loc, "启动", "Start"), false),
            ContainerAction::Restart => make_pill_button(tr(loc, "重启", "Restart"), false),
            ContainerAction::Stop => {
                let button = gtk4::Button::with_label(tr(loc, "停止", "Stop"));
                button.add_css_class("nd-action-danger");
                set_pointer(&button);
                button
            }
        };
        wire_container_action_button(&button, cont, target, action, ctx);
        row.append(&button);
    }
    if target.permits(ContainerAction::Stop) {
        row.append(&super::scheduling::button(cont, target, ctx));
    }
    row.append(&build_logs_menu_button(cont, target, ctx));
    row
}

fn build_logs_menu_button(
    cont: &LiveContainerInfo,
    target: &ContainerTarget,
    ctx: &Rc<RowActions>,
) -> gtk4::MenuButton {
    let loc = ctx.loc;
    let logs_btn = gtk4::MenuButton::builder()
        .label(tr(loc, "日志", "Logs"))
        .valign(gtk4::Align::Center)
        .build();
    logs_btn.add_css_class("nd-cpu-menu");
    set_pointer(&logs_btn);
    logs_btn.set_tooltip_text(Some(tr(
        loc,
        "查看最近 80 行日志，内容可能包含敏感信息。",
        "View the last 80 log lines. Logs can contain sensitive information.",
    )));
    let cont_owned = cont.clone();
    let ctx = ctx.clone();
    let target = target.clone();
    logs_btn.set_sensitive(ctx.active());
    // GtkMenuButton disposes its own popup before emitting destroy. A late
    // set_popover call would update accessibility on a freed toggle.
    logs_btn.set_create_popup_func(move |mb| {
        if !ctx.active() {
            return;
        }
        let pop = build_container_logs_popover(&cont_owned, &target, &ctx);
        mb.set_popover(Some(&pop));
    });
    logs_btn
}
