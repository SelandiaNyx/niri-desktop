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

const GREETER_BG_PATH: &str = "/usr/share/backgrounds/niridesk-greeter.jpg";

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

pub(super) fn greeter(read_only: bool, loc: UiLocale, widgets: &UserAccountWidgets) -> Projection {
    let greetd = widgets.greetd_badge.downgrade();
    let background = widgets.greeter_bg_badge.downgrade();
    let sync = widgets.sync_wp_btn.downgrade();
    let pick = widgets.pick_wp_btn.downgrade();
    Rc::new(move |info| {
        let (Some(greetd), Some(background), Some(sync), Some(pick)) = (
            greetd.upgrade(),
            background.upgrade(),
            sync.upgrade(),
            pick.upgrade(),
        ) else {
            return;
        };
        update_greeter_status(&greetd, &background, &sync, &pick, info, read_only, loc);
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

fn update_greeter_status(
    gd_badge: &gtk4::Label,
    bg_badge: &gtk4::Label,
    sw_btn: &gtk4::Button,
    pw_btn: &gtk4::Button,
    info: &UserAccountInfo,
    read_only_mode: bool,
    loc: UiLocale,
) {
    if info.greetd_installed {
        set_badge_state(
            gd_badge,
            BadgeKind::Ok,
            tr(loc, "greetd 已配置", "greetd Configured"),
        );
        sw_btn.set_sensitive(!read_only_mode);
        pw_btn.set_sensitive(!read_only_mode);
        if !read_only_mode {
            sw_btn.set_tooltip_text(Some(tr(
                loc,
                "将当前活动壁纸复制为 greetd 登录背景",
                "Copy the active wallpaper to greetd login background",
            )));
            pw_btn.set_tooltip_text(Some(tr(
                loc,
                "手动选择 PNG / JPG / WEBP 图片作为登录壁纸",
                "Pick a PNG / JPG / WEBP image as the login wallpaper",
            )));
        }
    } else {
        set_badge_state(
            gd_badge,
            BadgeKind::Neutral,
            tr(loc, "未检测到 greetd", "greetd Not Found"),
        );
        sw_btn.set_sensitive(false);
        pw_btn.set_sensitive(false);
        let missing_tip = tr(
            loc,
            "当前系统未检测到 greetd 显示管理器，已禁用登录壁纸同步。",
            "greetd display manager was not detected on this system; login wallpaper sync is disabled.",
        );
        sw_btn.set_tooltip_text(Some(missing_tip));
        pw_btn.set_tooltip_text(Some(missing_tip));
    }

    if info.greeter_bg_synced {
        set_badge_state(
            bg_badge,
            BadgeKind::Ok,
            tr(loc, "已同步登录壁纸", "Greeter Wallpaper Synced"),
        );
        bg_badge.set_tooltip_text(Some(GREETER_BG_PATH));
    } else {
        set_badge_state(
            bg_badge,
            BadgeKind::Neutral,
            tr(loc, "未同步登录壁纸", "No Greeter Wallpaper"),
        );
        bg_badge.set_tooltip_text(Some(tr(
            loc,
            "尚未创建 /usr/share/backgrounds/niridesk-greeter.jpg",
            "/usr/share/backgrounds/niridesk-greeter.jpg has not been created yet",
        )));
    }
}
