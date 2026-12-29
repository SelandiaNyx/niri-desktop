//! `glib::WeakRef`-backed `UserAccountInfo` projection into Card `"appearance-user-account"`.
//!
//! Identity and greeter refreshes have separate write sets. A late
//! wallpaper callback must never change the login shell selection or
//! re-enable a pending action. Every GTK handle here is weak.

use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::UserAccountInfo;

use super::super::greeter_wallpaper::clear_box_children_flow;
use super::super::set_flow_children_unfocusable;
use super::layout::UserAccountWidgets;
use super::sanitize::{
    format_user_display_name, is_admin_group_name, sanitize_group_chip, sanitize_shell_path_display,
};
use crate::domains::{BadgeKind, configure_ellipsize, set_badge_state};

pub(super) type Projection = Rc<dyn Fn(&UserAccountInfo)>;

pub(super) fn identity(loc: UiLocale, widgets: &UserAccountWidgets) -> Projection {
    let role = widgets.role_badge.downgrade();
    let name = widgets.user_val_lbl.downgrade();
    let uid = widgets.uid_val_lbl.downgrade();
    let shell = widgets.shell_val_lbl.downgrade();
    let groups = widgets.groups_flow.downgrade();
    Rc::new(move |info| {
        let (Some(role), Some(name), Some(uid), Some(shell), Some(groups)) = (
            role.upgrade(),
            name.upgrade(),
            uid.upgrade(),
            shell.upgrade(),
            groups.upgrade(),
        ) else {
            return;
        };
        if info.groups.is_empty() {
            set_badge_state(
                &role,
                BadgeKind::Neutral,
                tr(loc, "权限未核实", "Access unverified"),
            );
        } else {
            apply_role_badge(&role, info.is_admin_wheel, loc);
        }
        let display = format_user_display_name(&info.username, &info.real_name);
        name.set_text(&display);
        name.set_tooltip_text(Some(&display));
        uid.set_text(&info.uid.to_string());
        let current = sanitize_shell_path_display(&info.login_shell);
        shell.set_text(&current);
        shell.set_tooltip_text(Some(&current));
        populate_groups_flow(&groups, &info.groups, loc);
    })
}

fn apply_role_badge(r_badge: &gtk4::Label, is_admin_wheel: bool, loc: UiLocale) {
    if is_admin_wheel {
        set_badge_state(
            r_badge,
            BadgeKind::Accent,
            tr(loc, "管理员权限", "Administrator"),
        );
    } else {
        set_badge_state(
            r_badge,
            BadgeKind::Neutral,
            tr(loc, "标准账户", "Standard User"),
        );
    }
}

fn populate_groups_flow(g_flow: &gtk4::FlowBox, groups: &[String], loc: UiLocale) {
    clear_box_children_flow(g_flow);
    let mut rendered = 0_usize;
    // A valid local database may still contain thousands of memberships.
    // Keep GTK construction bounded. The backend retains the complete
    // set for the role badge and all account authorization decisions.
    const MAX_CHIPS: usize = 32;
    for raw_g in groups.iter().take(MAX_CHIPS) {
        if let Some(safe_g) = sanitize_group_chip(raw_g) {
            let chip = gtk4::Label::new(Some(&safe_g));
            chip.add_css_class("nd-badge");
            if is_admin_group_name(raw_g) {
                chip.add_css_class("nd-badge-accent");
            }
            chip.add_css_class("nd-user-content");
            configure_ellipsize(&chip, 20);
            chip.set_tooltip_text(Some(&safe_g));
            g_flow.insert(&chip, -1);
            rendered += 1;
        }
    }
    if groups.len() > MAX_CHIPS {
        let count = gtk4::Label::new(Some(&format!("+{}", groups.len() - MAX_CHIPS)));
        count.add_css_class("nd-caption");
        g_flow.insert(&count, -1);
    } else if rendered == 0 {
        let empty_g = gtk4::Label::new(Some(tr(loc, "无附加组信息", "No groups")));
        empty_g.add_css_class("nd-caption");
        g_flow.insert(&empty_g, -1);
    }
    set_flow_children_unfocusable(g_flow);
}
