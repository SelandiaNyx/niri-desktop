//! `glib::WeakRef`-backed `UserAccountInfo` projection into Card `"appearance-user-account"`.
//!
//! - **Owns**: `build_apply_account_info` updating role/greetd/wallpaper badges, identity inset,
//!   group membership chips, and the `/etc/shells` dropdown model.
//! - **Does NOT own**: Widget construction (`layout.rs`), Polkit `chsh` execution (`wiring.rs`),
//!   or greeter wallpaper resolution (`greeter_wallpaper.rs`).
//! - **Fault-isolation & safety boundaries**: Captures `glib::WeakRef` handles for every GTK
//!   widget so destroyed cards skip updates cleanly without leaks or reference cycles. Stores raw
//!   username and shell paths in `UserAccountState` for Polkit execution while sanitizing all
//!   rendered labels, tooltips, chips, and dropdown items via `sanitize`.

use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::UserAccountInfo;

use super::super::greeter_wallpaper::clear_box_children_flow;
use super::super::set_flow_children_unfocusable;
use super::UserAccountState;
use super::layout::UserAccountWidgets;
use super::sanitize::{
    format_shell_option_label, format_user_display_name, is_admin_group_name, sanitize_group_chip,
    sanitize_shell_path_display,
};
use crate::domains::{BadgeKind, set_badge_state};

const GREETER_BG_PATH: &str = "/usr/share/backgrounds/niridesk-greeter.jpg";

/// Build a reusable closure projecting a fresh `UserAccountInfo` snapshot onto the card widgets.
pub(super) fn build_apply_account_info(
    state: &Rc<UserAccountState>,
    widgets: &UserAccountWidgets,
) -> Rc<dyn Fn(&UserAccountInfo)> {
    let state_ref = Rc::clone(state);
    let r_badge_w = widgets.role_badge.downgrade();
    let u_lbl_w = widgets.user_val_lbl.downgrade();
    let uid_lbl_w = widgets.uid_val_lbl.downgrade();
    let sh_lbl_w = widgets.shell_val_lbl.downgrade();
    let g_flow_w = widgets.groups_flow.downgrade();
    let sh_dd_w = widgets.shell_dropdown.downgrade();
    let sh_btn_w = widgets.apply_shell_btn.downgrade();
    let gd_badge_w = widgets.greetd_badge.downgrade();
    let bg_badge_w = widgets.greeter_bg_badge.downgrade();
    let sw_btn_w = widgets.sync_wp_btn.downgrade();
    let pw_btn_w = widgets.pick_wp_btn.downgrade();

    Rc::new(move |info: &UserAccountInfo| {
        let (
            Some(r_badge),
            Some(u_lbl),
            Some(uid_lbl),
            Some(sh_lbl),
            Some(g_flow),
            Some(sh_dd),
            Some(sh_btn),
            Some(gd_badge),
            Some(bg_badge),
            Some(sw_btn),
            Some(pw_btn),
        ) = (
            r_badge_w.upgrade(),
            u_lbl_w.upgrade(),
            uid_lbl_w.upgrade(),
            sh_lbl_w.upgrade(),
            g_flow_w.upgrade(),
            sh_dd_w.upgrade(),
            sh_btn_w.upgrade(),
            gd_badge_w.upgrade(),
            bg_badge_w.upgrade(),
            sw_btn_w.upgrade(),
            pw_btn_w.upgrade(),
        )
        else {
            return;
        };

        let loc = state_ref.loc;
        let ro = state_ref.read_only_mode;
        *state_ref.account_username.borrow_mut() = info.username.clone();
        *state_ref.available_shell_paths.borrow_mut() = info.available_shells.clone();

        apply_role_badge(&r_badge, info.is_admin_wheel, loc);

        let user_disp = format_user_display_name(&info.username, &info.real_name);
        u_lbl.set_text(&user_disp);
        u_lbl.set_tooltip_text(Some(&user_disp));
        uid_lbl.set_text(&info.uid.to_string());

        let shell_disp = sanitize_shell_path_display(&info.login_shell);
        sh_lbl.set_text(&shell_disp);
        sh_lbl.set_tooltip_text(Some(&shell_disp));

        populate_groups_flow(&g_flow, &info.groups, loc);
        update_shell_dropdown(&sh_dd, &sh_btn, info, ro);
        update_greeter_status(&gd_badge, &bg_badge, &sw_btn, &pw_btn, info, ro, loc);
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
    for raw_g in groups {
        if let Some(safe_g) = sanitize_group_chip(raw_g) {
            let chip = gtk4::Label::new(Some(&safe_g));
            chip.add_css_class("nd-badge");
            if is_admin_group_name(raw_g) {
                chip.add_css_class("nd-badge-accent");
            }
            chip.add_css_class("nd-user-content");
            g_flow.insert(&chip, -1);
            rendered += 1;
        }
    }
    if rendered == 0 {
        let empty_g = gtk4::Label::new(Some(tr(loc, "无附加组信息", "No groups")));
        empty_g.add_css_class("nd-caption");
        g_flow.insert(&empty_g, -1);
    }
    set_flow_children_unfocusable(g_flow);
}

fn update_shell_dropdown(
    sh_dd: &gtk4::DropDown,
    sh_btn: &gtk4::Button,
    info: &UserAccountInfo,
    read_only_mode: bool,
) {
    if info.available_shells.is_empty() {
        let fallback = sanitize_shell_path_display(&info.login_shell);
        let empty_model = gtk4::StringList::new(&[fallback.as_str()]);
        sh_dd.set_model(Some(&empty_model));
        sh_dd.set_selected(0);
        sh_dd.set_sensitive(false);
        sh_btn.set_sensitive(false);
        return;
    }

    let labels: Vec<String> = info
        .available_shells
        .iter()
        .map(|p| format_shell_option_label(p))
        .collect();
    let label_refs: Vec<&str> = labels.iter().map(String::as_str).collect();
    let model = gtk4::StringList::new(&label_refs);
    sh_dd.set_model(Some(&model));
    let selected = info
        .available_shells
        .iter()
        .position(|s| s == &info.login_shell)
        .unwrap_or(0);
    sh_dd.set_selected(selected as u32);
    sh_dd.set_sensitive(!read_only_mode);
    sh_btn.set_sensitive(!read_only_mode && !info.username.trim().is_empty());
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
