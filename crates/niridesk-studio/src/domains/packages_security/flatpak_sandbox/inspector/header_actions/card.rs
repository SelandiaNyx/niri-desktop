//! Selected-app summary card, override status badge, and action button bar for
//! `"pkg-flatpak-sandbox"`.
//!
//! - **What this file owns**: `HeaderWidgets`, `build_app_header_card`, and pure display/state
//!   helpers (`format_app_detail_line`, `resolve_override_badge`, `compute_button_sensitivities`).
//! - **Explicitly does NOT touch**: Async click handlers live in `launch_and_reset.rs` and
//!   `uninstall.rs`; permission switches live in `../permissions_grid.rs`.
//! - **Safety & degradation boundaries**: Respects `read_only_mode` and `busy_flag`, marks user
//!   content labels with `.nd-user-content`, and keeps `Reset Overrides` disabled until
//!   permissions load with active user overrides.

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{FlatpakAppInfo, FlatpakPermissions};

use super::launch_and_reset::{wire_launch_button, wire_reset_button};
use super::uninstall::wire_uninstall_button;
use crate::domains::packages_security::flatpak_sandbox::helpers::{
    FlatpakSandboxState, MAX_FLATPAK_LABEL_CHARS, sanitize_flatpak_single_line,
};
use crate::domains::{
    BadgeKind, app_icon_widget, configure_ellipsize, make_pill_button, set_badge_state, set_pointer,
};

pub(in crate::domains::packages_security::flatpak_sandbox::inspector) struct HeaderWidgets {
    pub(in crate::domains::packages_security::flatpak_sandbox::inspector) card: gtk4::Box,
    pub(in crate::domains::packages_security::flatpak_sandbox::inspector) ovr_badge: gtk4::Label,
    pub(in crate::domains::packages_security::flatpak_sandbox::inspector) reset_btn: gtk4::Button,
    pub(in crate::domains::packages_security::flatpak_sandbox::inspector) uninstall_btn: gtk4::Button,
}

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
        Some(_) => (BadgeKind::Ok, tr(loc, "默认权限", "Default")),
        None => (BadgeKind::Neutral, tr(loc, "读取中…", "Loading...")),
    }
}

/// Compute `(launch, reset, uninstall)` sensitivities for the header action bar.
pub(super) fn compute_button_sensitivities(
    read_only_mode: bool,
    busy_now: bool,
    perms_opt: Option<&FlatpakPermissions>,
) -> (bool, bool, bool) {
    if read_only_mode {
        return (false, false, false);
    }
    let can_reset = !busy_now && perms_opt.is_some_and(|p| p.has_user_overrides);
    (!busy_now, can_reset, !busy_now)
}

pub(in crate::domains::packages_security::flatpak_sandbox::inspector) fn build_app_header_card(
    state: &FlatpakSandboxState,
    app_info: &FlatpakAppInfo,
    perms_opt: Option<&FlatpakPermissions>,
    loc: UiLocale,
) -> HeaderWidgets {
    let head_card = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    head_card.add_css_class("nd-inset");

    let top_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let icon_w = app_icon_widget(
        Some(app_info.app_id.as_str()),
        "application-x-executable-symbolic",
        28,
    );
    top_row.append(&icon_w);

    let meta_col = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
    meta_col.add_css_class("nd-user-content");
    meta_col.set_hexpand(true);

    let safe_name = sanitize_flatpak_single_line(&app_info.name, MAX_FLATPAK_LABEL_CHARS);
    let title_lbl = gtk4::Label::new(Some(&safe_name));
    title_lbl.add_css_class("nd-row-title");
    title_lbl.add_css_class("nd-user-content");
    title_lbl.set_halign(gtk4::Align::Start);
    configure_ellipsize(&title_lbl, 34);

    let detail_line = format_app_detail_line(app_info);
    let sub_lbl = gtk4::Label::new(Some(&detail_line));
    sub_lbl.add_css_class("nd-caption");
    sub_lbl.add_css_class("nd-user-content");
    sub_lbl.set_halign(gtk4::Align::Start);
    configure_ellipsize(&sub_lbl, 48);

    meta_col.append(&title_lbl);
    meta_col.append(&sub_lbl);
    top_row.append(&meta_col);

    let ovr_badge = gtk4::Label::new(None);
    let (badge_kind, badge_text) = resolve_override_badge(perms_opt, loc);
    set_badge_state(&ovr_badge, badge_kind, badge_text);
    ovr_badge.set_valign(gtk4::Align::Center);
    top_row.append(&ovr_badge);
    head_card.append(&top_row);

    let btn_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    let launch_btn = gtk4::Button::with_label(tr(loc, "启动", "Launch"));
    launch_btn.add_css_class("nd-action-primary");
    set_pointer(&launch_btn);

    let reset_btn = make_pill_button(tr(loc, "重置权限", "Reset Overrides"), false);
    let uninstall_btn = gtk4::Button::with_label(tr(loc, "卸载", "Uninstall"));
    uninstall_btn.add_css_class("nd-action-danger");
    set_pointer(&uninstall_btn);

    let ro = state.runtime.read_only_mode;
    let busy_now = state.busy_flag.get();
    let (launch_on, reset_on, uninstall_on) = compute_button_sensitivities(ro, busy_now, perms_opt);
    launch_btn.set_sensitive(launch_on);
    reset_btn.set_sensitive(reset_on);
    uninstall_btn.set_sensitive(uninstall_on);
    if ro {
        for b in [&launch_btn, &reset_btn, &uninstall_btn] {
            b.set_tooltip_text(Some(tr(loc, "只读预览模式", "Read-only preview")));
        }
    }

    wire_launch_button(&launch_btn, state, app_info, loc);
    wire_reset_button(&reset_btn, state, app_info, loc);
    wire_uninstall_button(&uninstall_btn, state, app_info, loc);

    btn_row.append(&launch_btn);
    btn_row.append(&reset_btn);
    btn_row.append(&uninstall_btn);
    head_card.append(&btn_row);

    HeaderWidgets {
        card: head_card,
        ovr_badge,
        reset_btn,
        uninstall_btn,
    }
}
