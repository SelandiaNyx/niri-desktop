//! Domain 1 Sub-tab 4 — User Account, Login Shell (`chsh`) & Greeter Wallpaper Card
//! (`"appearance-user-account"`).
//!
//! - **Owns**: `build_user_account_card` (identity/groups inset, `/etc/shells` switcher via
//!   Polkit, greeter wallpaper UI layout, and async `probe_user_account_info` refresh).
//!   Delegates greeter image resolution and sync handlers to `greeter_wallpaper`.
//! - **Does NOT own**: OS identity / hostname / dual timezones (`timezone_card.rs`,
//!   `timezone_controls.rs`).
//! - **Fault-isolation & safety boundaries**: Destructive `chsh` calls use `confirm_destructive`
//!   and skip cleanly in `runtime.read_only_mode`; missing `greetd` disables sync buttons calmly.

use std::cell::RefCell;
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    SystemOpsError, UserAccountInfo, probe_user_account_info, set_user_login_shell_via_polkit,
};

use super::greeter_wallpaper::{
    clear_box_children_flow, format_shell_display_label, wire_greeter_wallpaper_sync,
};
use crate::domains::{
    BadgeKind, DomainCoordinator, build_list, build_section_card, configure_ellipsize,
    confirm_destructive, set_badge_state, set_pointer,
};
use crate::runtime::{StudioInitialData, StudioRuntime};

/// Build Card `"appearance-user-account"` for user account info, login shell `chsh`, and
/// `greetd` login screen wallpaper sync.
pub(in crate::domains::appearance) fn build_user_account_card(
    runtime: &StudioRuntime,
    initial: &StudioInitialData,
    coord: &DomainCoordinator,
    loc: UiLocale,
) -> gtk4::Box {
    let (card, actions, body) = build_section_card(
        tr(
            loc,
            "账户、登录终端与登录界面壁纸",
            "User Account, Login Shell & Greeter Wallpaper",
        ),
        Some(tr(
            loc,
            "查看当前账户身份与用户组权限，切换默认登录终端，并将桌面壁纸或本地图片一键同步至 greetd 登录界面。",
            "Inspect current user identity and group memberships, switch your default login shell, and sync wallpaper to the greetd login screen.",
        )),
    );

    let ro_tip = tr(loc, "只读预览模式", "Read-only preview");
    let role_badge = gtk4::Label::new(Some(tr(loc, "读取中…", "Loading...")));
    role_badge.add_css_class("nd-badge");
    actions.append(&role_badge);

    // 1. Account identity & groups inset strip
    let id_pane = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
    id_pane.add_css_class("nd-inset");

    let id_grid = gtk4::Grid::builder()
        .column_spacing(12)
        .row_spacing(6)
        .column_homogeneous(true)
        .hexpand(true)
        .build();

    let make_cell = |cap_txt: &str| -> (gtk4::Box, gtk4::Label) {
        let cell = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
        let cap = gtk4::Label::new(Some(cap_txt));
        cap.add_css_class("nd-caption");
        cap.set_halign(gtk4::Align::Start);
        let val = gtk4::Label::new(Some("…"));
        val.add_css_class("nd-metric-sm");
        val.add_css_class("nd-user-content");
        val.set_halign(gtk4::Align::Start);
        configure_ellipsize(&val, 28);
        cell.append(&cap);
        cell.append(&val);
        (cell, val)
    };

    let (user_cell, user_val_lbl) = make_cell(tr(loc, "当前账户", "Username"));
    let (uid_cell, uid_val_lbl) = make_cell(tr(loc, "用户 UID", "User UID"));
    let (shell_cell, shell_val_lbl) = make_cell(tr(loc, "当前登录终端", "Current Login Shell"));
    id_grid.attach(&user_cell, 0, 0, 1, 1);
    id_grid.attach(&uid_cell, 1, 0, 1, 1);
    id_grid.attach(&shell_cell, 2, 0, 1, 1);
    id_pane.append(&id_grid);

    let groups_hdr = gtk4::Label::new(Some(tr(loc, "所属用户组：", "Group Memberships:")));
    groups_hdr.add_css_class("nd-caption");
    groups_hdr.set_halign(gtk4::Align::Start);

    let groups_flow = gtk4::FlowBox::builder()
        .selection_mode(gtk4::SelectionMode::None)
        .min_children_per_line(2)
        .max_children_per_line(10)
        .column_spacing(6)
        .row_spacing(6)
        .homogeneous(false)
        .hexpand(true)
        .build();

    let groups_row = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
    groups_row.append(&groups_hdr);
    groups_row.append(&groups_flow);
    id_pane.append(&groups_row);
    body.append(&id_pane);

    // 2. Login Shell & greetd Greeter Wallpaper Sync in one hairline `.nd-list`
    let account_list = build_list();

    let shell_pane = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    shell_pane.add_css_class("nd-row");

    let shell_title = gtk4::Label::new(Some(tr(loc, "默认登录终端切换", "Default Login Shell")));
    shell_title.add_css_class("nd-row-title");
    shell_title.set_halign(gtk4::Align::Start);
    let shell_sub = gtk4::Label::new(Some(tr(
        loc,
        "从 /etc/shells 已注册的合法终端中选择 Fish、Bash 或 Zsh，修改后将在下次登录会话生效。",
        "Choose Fish, Bash, Zsh, or any shell listed in /etc/shells; takes effect on your next login session.",
    )));
    shell_sub.add_css_class("nd-caption");
    shell_sub.set_halign(gtk4::Align::Start);
    shell_sub.set_xalign(0.0);
    shell_sub.set_wrap(true);
    shell_pane.append(&shell_title);
    shell_pane.append(&shell_sub);

    let shell_ctrl_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    shell_ctrl_row.set_hexpand(true);

    let shell_dropdown = gtk4::DropDown::from_strings(&["/bin/bash"]);
    shell_dropdown.add_css_class("nd-user-content");
    shell_dropdown.set_hexpand(true);
    shell_dropdown.set_sensitive(false);
    set_pointer(&shell_dropdown);
    shell_dropdown.set_tooltip_text(Some(tr(
        loc,
        "选择目标登录终端路径",
        "Select target login shell executable",
    )));

    let apply_shell_btn =
        gtk4::Button::with_label(tr(loc, "应用登录终端", "Apply Login Shell"));
    apply_shell_btn.add_css_class("nd-action-primary");
    apply_shell_btn.set_sensitive(false);
    set_pointer(&apply_shell_btn);
    if runtime.read_only_mode {
        apply_shell_btn.set_tooltip_text(Some(ro_tip));
    } else {
        apply_shell_btn.set_tooltip_text(Some(tr(
            loc,
            "通过 Polkit 鉴权更新用户默认登录终端",
            "Update your login shell via Polkit authentication",
        )));
    }

    shell_ctrl_row.append(&shell_dropdown);
    shell_ctrl_row.append(&apply_shell_btn);
    shell_pane.append(&shell_ctrl_row);
    account_list.append(&shell_pane);

    let greeter_pane = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    greeter_pane.add_css_class("nd-row");

    let greeter_hdr = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let greeter_title = gtk4::Label::new(Some(tr(
        loc,
        "greetd 登录界面壁纸同步",
        "greetd Login Screen Wallpaper Sync",
    )));
    greeter_title.add_css_class("nd-row-title");
    greeter_title.set_halign(gtk4::Align::Start);
    greeter_title.set_hexpand(true);

    let greetd_badge = gtk4::Label::new(Some(tr(loc, "检测中…", "Checking...")));
    greetd_badge.add_css_class("nd-badge");
    let greeter_bg_badge = gtk4::Label::new(Some(tr(loc, "检测中…", "Checking...")));
    greeter_bg_badge.add_css_class("nd-badge");

    greeter_hdr.append(&greeter_title);
    greeter_hdr.append(&greetd_badge);
    greeter_hdr.append(&greeter_bg_badge);

    let greeter_sub = gtk4::Label::new(Some(tr(
        loc,
        "将当前桌面静态壁纸（或工坊静态预览图）或自选 PNG / JPG / WEBP 图片复制到 /usr/share/backgrounds/niridesk-greeter.jpg，供登录器开机读取。",
        "Copy your active desktop wallpaper (or static preview) or a chosen PNG / JPG / WEBP image to /usr/share/backgrounds/niridesk-greeter.jpg for greetd.",
    )));
    greeter_sub.add_css_class("nd-caption");
    greeter_sub.set_halign(gtk4::Align::Start);
    greeter_sub.set_xalign(0.0);
    greeter_sub.set_wrap(true);

    let greeter_btn_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let sync_wp_btn = gtk4::Button::with_label(tr(
        loc,
        "同步当前壁纸到登录界面",
        "Sync Current Wallpaper to Login Screen",
    ));
    sync_wp_btn.add_css_class("nd-action-primary");
    set_pointer(&sync_wp_btn);

    let pick_wp_btn = gtk4::Button::with_label(tr(
        loc,
        "选择图片作为登录壁纸",
        "Choose Image for Login Screen",
    ));
    pick_wp_btn.add_css_class("nd-pill-btn");
    set_pointer(&pick_wp_btn);

    if runtime.read_only_mode {
        sync_wp_btn.set_sensitive(false);
        pick_wp_btn.set_sensitive(false);
        sync_wp_btn.set_tooltip_text(Some(ro_tip));
        pick_wp_btn.set_tooltip_text(Some(ro_tip));
    } else {
        sync_wp_btn.set_tooltip_text(Some(tr(
            loc,
            "自动读取当前桌面壁纸或工坊静态预览图并同步至登录界面",
            "Resolve active wallpaper image or static preview and sync to greetd",
        )));
        pick_wp_btn.set_tooltip_text(Some(tr(
            loc,
            "从本地文件选择 PNG / JPG / WEBP 图片作为登录壁纸",
            "Pick a PNG, JPG, or WEBP image file for the login screen",
        )));
    }

    greeter_btn_row.append(&sync_wp_btn);
    greeter_btn_row.append(&pick_wp_btn);
    greeter_pane.append(&greeter_hdr);
    greeter_pane.append(&greeter_sub);
    greeter_pane.append(&greeter_btn_row);
    account_list.append(&greeter_pane);
    body.append(&account_list);

    let status_lbl = gtk4::Label::new(Some(tr(
        loc,
        "修改登录终端或同步登录界面壁纸将弹出 Polkit 管理员鉴权窗口。",
        "Changing your login shell or syncing greeter wallpaper requests Polkit authentication.",
    )));
    status_lbl.add_css_class("nd-caption");
    status_lbl.set_halign(gtk4::Align::Start);
    status_lbl.set_xalign(0.0);
    status_lbl.set_wrap(true);
    body.append(&status_lbl);

    let account_username: Rc<RefCell<String>> = Rc::new(RefCell::new(String::new()));
    let available_shell_paths: Rc<RefCell<Vec<String>>> = Rc::new(RefCell::new(Vec::new()));

    let apply_account_info: Rc<dyn Fn(&UserAccountInfo)> = {
        let r_badge = role_badge;
        let u_lbl = user_val_lbl;
        let uid_lbl = uid_val_lbl;
        let sh_lbl = shell_val_lbl;
        let g_flow = groups_flow;
        let sh_dd = shell_dropdown.clone();
        let sh_btn = apply_shell_btn.clone();
        let gd_badge = greetd_badge;
        let bg_badge = greeter_bg_badge;
        let sw_btn = sync_wp_btn.clone();
        let pw_btn = pick_wp_btn.clone();
        let uname_ref = Rc::clone(&account_username);
        let shells_ref = Rc::clone(&available_shell_paths);
        let ro = runtime.read_only_mode;

        Rc::new(move |info: &UserAccountInfo| {
            *uname_ref.borrow_mut() = info.username.clone();
            *shells_ref.borrow_mut() = info.available_shells.clone();

            if info.is_admin_wheel {
                set_badge_state(
                    &r_badge,
                    BadgeKind::Accent,
                    tr(loc, "管理员权限", "Administrator"),
                );
            } else {
                set_badge_state(
                    &r_badge,
                    BadgeKind::Neutral,
                    tr(loc, "标准账户", "Standard User"),
                );
            }

            let user_disp = if !info.real_name.trim().is_empty() && info.real_name != info.username
            {
                format!("{} ({})", info.username, info.real_name)
            } else {
                info.username.clone()
            };
            u_lbl.set_text(&user_disp);
            u_lbl.set_tooltip_text(Some(&user_disp));
            uid_lbl.set_text(&info.uid.to_string());
            sh_lbl.set_text(&info.login_shell);
            sh_lbl.set_tooltip_text(Some(&info.login_shell));

            clear_box_children_flow(&g_flow);
            if info.groups.is_empty() {
                let empty_g = gtk4::Label::new(Some(tr(loc, "无附加组信息", "No groups")));
                empty_g.add_css_class("nd-caption");
                g_flow.insert(&empty_g, -1);
            } else {
                for g in &info.groups {
                    let chip = gtk4::Label::new(Some(g));
                    chip.add_css_class("nd-badge");
                    if g == "wheel" || g == "sudo" {
                        chip.add_css_class("nd-badge-accent");
                    }
                    chip.add_css_class("nd-user-content");
                    g_flow.insert(&chip, -1);
                }
            }
            let mut f_idx = 0;
            while let Some(child) = g_flow.child_at_index(f_idx) {
                child.set_focusable(false);
                f_idx += 1;
            }

            if info.available_shells.is_empty() {
                let empty_model = gtk4::StringList::new(&[info.login_shell.as_str()]);
                sh_dd.set_model(Some(&empty_model));
                sh_dd.set_selected(0);
                sh_dd.set_sensitive(false);
                sh_btn.set_sensitive(false);
            } else {
                let labels: Vec<String> = info
                    .available_shells
                    .iter()
                    .map(|p| format_shell_display_label(p))
                    .collect();
                let label_refs: Vec<&str> = labels.iter().map(String::as_str).collect();
                let model = gtk4::StringList::new(&label_refs);
                sh_dd.set_model(Some(&model));
                if let Some(pos) = info
                    .available_shells
                    .iter()
                    .position(|s| s == &info.login_shell)
                {
                    sh_dd.set_selected(pos as u32);
                } else {
                    sh_dd.set_selected(0);
                }
                sh_dd.set_sensitive(!ro);
                sh_btn.set_sensitive(!ro && !info.username.trim().is_empty());
            }

            if info.greetd_installed {
                set_badge_state(
                    &gd_badge,
                    BadgeKind::Ok,
                    tr(loc, "greetd 已配置", "greetd Configured"),
                );
                sw_btn.set_sensitive(!ro);
                pw_btn.set_sensitive(!ro);
                if !ro {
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
                    &gd_badge,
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
                    &bg_badge,
                    BadgeKind::Ok,
                    tr(loc, "已同步登录壁纸", "Greeter Wallpaper Synced"),
                );
                bg_badge.set_tooltip_text(Some("/usr/share/backgrounds/niridesk-greeter.jpg"));
            } else {
                set_badge_state(
                    &bg_badge,
                    BadgeKind::Neutral,
                    tr(loc, "未同步登录壁纸", "No Greeter Wallpaper"),
                );
                bg_badge.set_tooltip_text(Some(tr(
                    loc,
                    "尚未创建 /usr/share/backgrounds/niridesk-greeter.jpg",
                    "/usr/share/backgrounds/niridesk-greeter.jpg has not been created yet",
                )));
            }
        })
    };

    let refresh_account: Rc<dyn Fn()> = {
        let rt = runtime.clone();
        let coord_c = coord.clone();
        let applier = Rc::clone(&apply_account_info);
        Rc::new(move || {
            let applier_done = Rc::clone(&applier);
            coord_c.spawn_scoped(&rt, probe_user_account_info(), move |info| {
                applier_done(&info);
            });
        })
    };
    refresh_account();

    {
        let rt = runtime.clone();
        let coord_c = coord.clone();
        let uname_ref = Rc::clone(&account_username);
        let shells_ref = Rc::clone(&available_shell_paths);
        let dd_w = shell_dropdown;
        let st_lbl = status_lbl.clone();
        let applier = Rc::clone(&apply_account_info);

        apply_shell_btn.connect_clicked(move |btn| {
            if rt.read_only_mode {
                return;
            }
            let username = uname_ref.borrow().clone();
            let shell_path = {
                let list = shells_ref.borrow();
                list.get(dd_w.selected() as usize).cloned()
            };
            let Some(target_shell) = shell_path else {
                return;
            };
            if username.trim().is_empty() {
                return;
            }

            let heading = tr(loc, "确认更改默认登录终端", "Confirm Login Shell Change");
            let body = match loc {
                UiLocale::ZhCn => format!(
                    "将账户 {username} 的默认登录 Shell 更改为 {target_shell}？错误配置可能影响下次登录。"
                ),
                UiLocale::EnUs => format!(
                    "Change the default login shell for {username} to {target_shell}? A misconfigured shell may affect your next login."
                ),
            };
            let accept = tr(loc, "更改 Shell", "Change Shell");
            let btn_c = btn.clone();
            let rt_c = rt.clone();
            let coord_cf = coord_c.clone();
            let st_cf = st_lbl.clone();
            let applier_cf = Rc::clone(&applier);
            let username_cf = username.clone();
            let target_cf = target_shell.clone();
            confirm_destructive(Some(btn), heading, &body, accept, move || {
                btn_c.set_sensitive(false);
                st_cf.remove_css_class("error");
                st_cf.set_text(tr(
                    loc,
                    "正在请求 Polkit 鉴权并更改默认登录终端…",
                    "Requesting Polkit authentication to update login shell...",
                ));

                let btn_done = btn_c.clone();
                let rt_done = rt_c.clone();
                let coord_done = coord_cf.clone();
                let st_done = st_cf.clone();
                let applier_done = Rc::clone(&applier_cf);
                let shell_disp = target_cf.clone();

                coord_cf.spawn_scoped(
                    &rt_c,
                    async move {
                        let res = set_user_login_shell_via_polkit(&username_cf, &target_cf)
                            .await
                            .map_err(|e| {
                                (
                                    matches!(e, SystemOpsError::PermissionDenied(_)),
                                    e.to_string(),
                                )
                            });
                        let info = probe_user_account_info().await;
                        (res, info)
                    },
                    move |(res, info)| {
                        btn_done.set_sensitive(!rt_done.read_only_mode);
                        applier_done(&info);
                        match res {
                            Ok(()) => {
                                st_done.remove_css_class("error");
                                let msg = match loc {
                                    UiLocale::ZhCn => {
                                        format!("已将登录终端更改为 {shell_disp}，下次登录生效。")
                                    }
                                    UiLocale::EnUs => {
                                        format!("Login shell changed to {shell_disp}; takes effect on next login.")
                                    }
                                };
                                st_done.set_text(&msg);
                                coord_done.toast(&msg);
                            }
                            Err((true, _)) => {
                                st_done.remove_css_class("error");
                                let msg = tr(
                                    loc,
                                    "已取消管理员鉴权，登录终端保持不变。",
                                    "Polkit authorization cancelled; login shell unchanged.",
                                );
                                st_done.set_text(msg);
                                coord_done.toast(msg);
                            }
                            Err((false, err)) => {
                                st_done.add_css_class("error");
                                let msg = match loc {
                                    UiLocale::ZhCn => format!("更改登录终端失败：{err}"),
                                    UiLocale::EnUs => format!("Failed updating login shell: {err}"),
                                };
                                st_done.set_text(&msg);
                                coord_done.toast(&msg);
                            }
                        }
                    },
                );
            });
        });
    }

    wire_greeter_wallpaper_sync(
        runtime,
        initial,
        coord,
        &sync_wp_btn,
        &pick_wp_btn,
        &status_lbl,
        &apply_account_info,
        loc,
    );

    card
}
