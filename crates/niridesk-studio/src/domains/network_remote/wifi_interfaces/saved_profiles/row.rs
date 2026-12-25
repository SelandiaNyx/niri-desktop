//! Row builders for Card `"net-profiles"` (probing placeholder, empty state, and individual
//! saved NetworkManager connection rows).
//!
//! - **Owns**: Constructing row layout, badges, accessible relations, read-only tooltip/sensitivity
//!   states, and wiring per-row actions via `actions.rs`.
//! - **Does NOT own**: Card container lifecycle (`mod.rs`), pure sanitization/copy formatting
//!   (`format.rs`), or async NetworkManager D-Bus calls (`actions.rs`).
//! - **Safety & fault-isolation boundaries**: Displays only sanitized profile names, UUID tooltips,
//!   and device names (tagging real user-controlled strings with `.nd-user-content`), while passing
//!   raw `conn.uuid` and `conn.name` strictly to `actions.rs`. Disables mutating controls when
//!   `read_only_mode` is active and refuses deletion on active profiles.

use std::rc::Weak;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::NmSavedConnection;

use super::super::super::NetSyncHooks;
use super::super::helpers::{connection_icon_name, connection_type_label};
use super::actions::{
    ProfileActionContext, wire_autoconnect_switch, wire_delete_button, wire_toggle_button,
};
use super::format::{
    format_profile_device_display, format_profile_name_display, format_profile_uuid_tooltip,
};
use crate::domains::{BadgeKind, DomainCoordinator, configure_ellipsize, safe_icon, set_badge_state, set_pointer};
use crate::runtime::StudioRuntime;

/// Shared runtime context captured when rebuilding rows in Card `"net-profiles"`.
pub(super) struct ProfileRowContext {
    pub(super) runtime: StudioRuntime,
    pub(super) coord: DomainCoordinator,
    pub(super) sync_hooks: NetSyncHooks,
    pub(super) refresh_profiles: Weak<dyn Fn()>,
    pub(super) loc: UiLocale,
}

/// Build the initial placeholder row displayed while saved profiles are probed asynchronously.
pub(super) fn build_probing_profiles_row(loc: UiLocale) -> gtk4::Box {
    let probe_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    probe_row.add_css_class("nd-row");
    let probe_lbl = gtk4::Label::new(Some(tr(
        loc,
        "正在读取已保存的网络配置…",
        "Probing saved NetworkManager profiles...",
    )));
    probe_lbl.add_css_class("nd-caption");
    probe_lbl.set_halign(gtk4::Align::Start);
    probe_row.append(&probe_lbl);
    probe_row
}

/// Build the empty-state row shown when no saved profiles exist or NetworkManager is unavailable.
pub(super) fn build_empty_profiles_row(loc: UiLocale) -> gtk4::Box {
    let empty = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    empty.add_css_class("nd-row");
    let lbl = gtk4::Label::new(Some(tr(
        loc,
        "未检测到已保存的 NetworkManager 配置（或 NetworkManager 服务未运行）。",
        "No saved NetworkManager profiles found (or NetworkManager is unavailable).",
    )));
    lbl.add_css_class("nd-caption");
    lbl.set_xalign(0.0);
    lbl.set_wrap(true);
    empty.append(&lbl);
    empty
}

/// Build one interactive row representing a saved NetworkManager profile.
pub(super) fn build_profile_row(conn: &NmSavedConnection, ctx: &ProfileRowContext) -> gtk4::Box {
    let loc = ctx.loc;
    let read_only = ctx.runtime.read_only_mode;
    let (display_name, is_real_name) = format_profile_name_display(&conn.name, loc);
    let display_uuid = format_profile_uuid_tooltip(&conn.uuid);

    let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    row.add_css_class("nd-row");
    if conn.is_active {
        row.add_css_class("selected");
    }

    let icon_name = connection_icon_name(&conn.conn_type);
    let icon = safe_icon(Some(icon_name), "network-wired-activated-symbolic");
    icon.set_pixel_size(16);
    icon.add_css_class("nd-nav-icon");

    let info_col = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
    info_col.set_hexpand(true);

    let top = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    let name_lbl = gtk4::Label::new(Some(&display_name));
    name_lbl.add_css_class("nd-row-title");
    if is_real_name {
        name_lbl.add_css_class("nd-user-content");
    }
    name_lbl.set_halign(gtk4::Align::Start);
    if !display_uuid.is_empty() {
        name_lbl.set_tooltip_text(Some(&display_uuid));
    }
    configure_ellipsize(&name_lbl, 30);

    let type_badge = gtk4::Label::new(Some(connection_type_label(&conn.conn_type, loc)));
    type_badge.add_css_class("nd-badge");

    let state_badge = gtk4::Label::new(None);
    if conn.is_active {
        set_badge_state(&state_badge, BadgeKind::Ok, tr(loc, "已激活", "Active"));
    } else {
        set_badge_state(
            &state_badge,
            BadgeKind::Neutral,
            tr(loc, "未激活", "Inactive"),
        );
    }

    top.append(&name_lbl);
    top.append(&type_badge);
    top.append(&state_badge);

    let sub_row = build_device_subtitle_row(conn.device.as_deref(), loc);
    info_col.append(&top);
    info_col.append(&sub_row);
    row.append(&icon);
    row.append(&info_col);

    let action_ctx = ProfileActionContext {
        runtime: ctx.runtime.clone(),
        coord: ctx.coord.clone(),
        sync_hooks: ctx.sync_hooks.clone(),
        refresh_profiles: ctx.refresh_profiles.clone(),
        raw_uuid: conn.uuid.clone(),
        display_name,
        loc,
    };

    // Autoconnect switch
    let ac_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 5);
    let ac_lbl = gtk4::Label::new(Some(tr(loc, "自动连接", "Autoconnect")));
    ac_lbl.add_css_class("nd-caption");
    let ac_sw = gtk4::Switch::builder()
        .active(conn.autoconnect)
        .state(conn.autoconnect)
        .sensitive(!read_only)
        .valign(gtk4::Align::Center)
        .build();
    ac_sw.update_relation(&[gtk4::accessible::Relation::LabelledBy(&[
        ac_lbl.upcast_ref()
    ])]);
    ac_sw.set_tooltip_text(Some(if read_only {
        tr(loc, "只读预览模式", "Read-only preview")
    } else {
        tr(
            loc,
            "控制开机或网络可用时是否自动启用此配置",
            "Toggle automatic connection activation",
        )
    }));
    set_pointer(&ac_sw);
    wire_autoconnect_switch(&ac_sw, &action_ctx);
    ac_box.append(&ac_lbl);
    ac_box.append(&ac_sw);
    row.append(&ac_box);

    // Connect / Disconnect button
    let toggle_btn = gtk4::Button::with_label(if conn.is_active {
        tr(loc, "断开", "Disconnect")
    } else {
        tr(loc, "连接", "Connect")
    });
    toggle_btn.add_css_class(if conn.is_active {
        "nd-action-danger"
    } else {
        "nd-pill-btn"
    });
    toggle_btn.set_valign(gtk4::Align::Center);
    toggle_btn.set_sensitive(!read_only);
    toggle_btn.set_tooltip_text(Some(if read_only {
        tr(loc, "只读预览模式", "Read-only preview")
    } else if conn.is_active {
        tr(loc, "断开此活跃网络连接", "Disconnect this active network profile")
    } else {
        tr(loc, "激活并连接此网络配置", "Activate and connect this saved profile")
    }));
    set_pointer(&toggle_btn);
    wire_toggle_button(&toggle_btn, !conn.is_active, &action_ctx);
    row.append(&toggle_btn);

    // Delete button (refuses active profiles cleanly)
    let del_btn = gtk4::Button::with_label(tr(loc, "删除", "Delete"));
    del_btn.add_css_class("nd-action-danger");
    del_btn.set_valign(gtk4::Align::Center);
    del_btn.set_sensitive(!read_only && !conn.is_active);
    del_btn.set_tooltip_text(Some(if read_only {
        tr(loc, "只读预览模式", "Read-only preview")
    } else if conn.is_active {
        tr(
            loc,
            "请先断开当前活跃配置，再执行删除",
            "Disconnect this active profile before deleting",
        )
    } else {
        tr(
            loc,
            "删除该已保存的网络配置",
            "Delete this saved NetworkManager profile",
        )
    }));
    set_pointer(&del_btn);
    wire_delete_button(&del_btn, &action_ctx);
    row.append(&del_btn);

    row
}

fn build_device_subtitle_row(raw_device: Option<&str>, loc: UiLocale) -> gtk4::Box {
    let sub_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    let sanitized_dev = raw_device
        .map(format_profile_device_display)
        .filter(|s| !s.is_empty());

    if let Some(dev) = sanitized_dev {
        let dev_prefix = gtk4::Label::new(Some(tr(loc, "绑定接口：", "Device:")));
        dev_prefix.add_css_class("nd-caption");
        let dev_val = gtk4::Label::new(Some(&dev));
        dev_val.add_css_class("nd-caption");
        dev_val.add_css_class("nd-tabular");
        dev_val.add_css_class("nd-user-content");
        sub_row.append(&dev_prefix);
        sub_row.append(&dev_val);
    } else {
        let unbound_lbl = gtk4::Label::new(Some(tr(
            loc,
            "暂未分配活动网络接口",
            "No active device bound",
        )));
        unbound_lbl.add_css_class("nd-caption");
        sub_row.append(&unbound_lbl);
    }
    sub_row
}
