//! Compact selected-deployment header. Names and refs remain separate so
//! an identical display name never hides a branch or installation change.
//! Every action passes through the same review and cancellation path.

use super::super::super::helpers::{
    MAX_FLATPAK_LABEL_CHARS, note, sanitize_flatpak_single_line, target_label,
};
use super::super::{Details, View};
use crate::domains::{
    BadgeKind, app_icon_widget, configure_ellipsize, make_pill_button, set_badge_state, set_pointer,
};
use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{FlatpakAction as Action, FlatpakAppInfo, FlatpakPermissions};
use std::rc::Rc;

/// Join sanitized non-empty app metadata fields into the single-line summary subtitle.
pub(super) fn format_app_detail_line(app_info: &FlatpakAppInfo) -> String {
    let mut detail_parts = Vec::with_capacity(4);
    for raw in [
        app_info.app_id.as_str(),
        app_info.version.as_str(),
        app_info.origin.as_str(),
        app_info.size.as_str(),
    ] {
        let clean = sanitize_flatpak_single_line(raw, MAX_FLATPAK_LABEL_CHARS);
        if !clean.is_empty() {
            detail_parts.push(clean);
        }
    }
    detail_parts.join(" · ")
}

/// Resolve semantic badge tone and localized text for the current permission snapshot.
pub(super) fn resolve_override_badge(
    perms_opt: Option<&FlatpakPermissions>,
    loc: UiLocale,
) -> (BadgeKind, &'static str) {
    match perms_opt {
        Some(p) if p.has_user_overrides => (BadgeKind::Warn, tr(loc, "已覆写", "Overridden")),
        Some(_) => (BadgeKind::Ok, tr(loc, "未单独设置", "Inherited")),
        None => (BadgeKind::Neutral, tr(loc, "仅查看", "View only")),
    }
}

pub(in crate::domains::packages_security::flatpak_sandbox::inspector) fn build_app_header_card(
    view: &Rc<View>,
    data: &Details<'_>,
) -> gtk4::Box {
    let loc = view.loc;
    let app = data.app;
    let card = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    card.add_css_class("nd-inset");
    let top = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    top.append(&app_icon_widget(
        Some(&app.app_id),
        "application-x-executable-symbolic",
        28,
    ));
    let meta = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
    meta.set_hexpand(true);
    let title = sanitize_flatpak_single_line(&app.name, MAX_FLATPAK_LABEL_CHARS);
    let detail = format_app_detail_line(app);
    for (text, class) in [
        (title.as_str(), "nd-row-title"),
        (detail.as_str(), "nd-caption"),
    ] {
        let label = gtk4::Label::new(Some(text));
        label.add_css_class(class);
        label.add_css_class("nd-user-content");
        label.set_xalign(0.0);
        configure_ellipsize(&label, 36);
        label.set_tooltip_text(Some(text));
        meta.append(&label);
    }
    top.append(&meta);
    let badge = gtk4::Label::new(None);
    let (kind, text) = resolve_override_badge(data.editable.then_some(data.permissions), loc);
    set_badge_state(&badge, kind, text);
    badge.set_valign(gtk4::Align::Center);
    top.append(&badge);
    card.append(&top);
    let ident = note(&format!("{} · {}", target_label(app, loc), app.active));
    ident.add_css_class("nd-user-content");
    ident.set_selectable(true);
    card.append(&ident);
    let actions = gtk4::Grid::builder()
        .column_spacing(6)
        .row_spacing(6)
        .column_homogeneous(true)
        .hexpand(true)
        .build();
    let undo_label = if data.redo == Some(true) {
        tr(loc, "重做", "Redo")
    } else {
        tr(loc, "撤销", "Undo")
    };
    for (idx, (action, text, enabled)) in [
        (Action::Launch, tr(loc, "启动", "Launch"), true),
        (Action::Uninstall, tr(loc, "卸载", "Uninstall"), true),
        (
            Action::Reset,
            tr(loc, "重置权限", "Reset permissions"),
            data.can_reset,
        ),
        (Action::Undo, undo_label, data.redo.is_some()),
    ]
    .into_iter()
    .enumerate()
    {
        let button = match action {
            Action::Launch | Action::Uninstall => {
                let button = gtk4::Button::with_label(text);
                button.add_css_class(if action == Action::Launch {
                    "nd-action-primary"
                } else {
                    "nd-action-danger"
                });
                set_pointer(&button);
                button
            }
            _ => make_pill_button(text, false),
        };
        button.set_hexpand(true);
        button.set_sensitive(!view.runtime.read_only_mode && enabled);
        let weak = Rc::downgrade(view);
        let epoch = view.epoch.get();
        button.connect_clicked(move |button| {
            if button.is_mapped()
                && button.is_sensitive()
                && let Some(v) = weak.upgrade()
            {
                v.confirm(Some(action), epoch);
            }
        });
        actions.attach(&button, (idx % 2) as i32, (idx / 2) as i32, 1, 1);
    }
    card.append(&actions);
    card
}
