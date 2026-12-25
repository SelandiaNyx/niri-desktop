//! GTK widget layout construction for Card `"appearance-user-account"`.
//!
//! - **Owns**: `UserAccountWidgets` and `build_card_layout` (card header, identity/groups inset,
//!   `/etc/shells` dropdown & apply button, `greetd` wallpaper sync controls, and status label).
//! - **Does NOT own**: Async probing or `UserAccountInfo` projection (`apply.rs`), Polkit `chsh`
//!   wiring (`wiring.rs`), or greeter wallpaper resolution (`greeter_wallpaper.rs`).
//! - **Fault-isolation & safety boundaries**: Applies `runtime.read_only_mode` initial button
//!   sensitivity and tooltips, attaches `.nd-user-content` to all user-derived value widgets, and
//!   keeps all static labels pure single-language via `niridesk_design::tr`.

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;

use crate::domains::{build_list, build_section_card, configure_ellipsize, set_pointer};
use crate::runtime::StudioRuntime;

/// Handles to every interactive or dynamically updated widget in the user account card.
pub(super) struct UserAccountWidgets {
    pub(super) card: gtk4::Box,
    pub(super) role_badge: gtk4::Label,
    pub(super) user_val_lbl: gtk4::Label,
    pub(super) uid_val_lbl: gtk4::Label,
    pub(super) shell_val_lbl: gtk4::Label,
    pub(super) groups_flow: gtk4::FlowBox,
    pub(super) shell_dropdown: gtk4::DropDown,
    pub(super) apply_shell_btn: gtk4::Button,
    pub(super) greetd_badge: gtk4::Label,
    pub(super) greeter_bg_badge: gtk4::Label,
    pub(super) sync_wp_btn: gtk4::Button,
    pub(super) pick_wp_btn: gtk4::Button,
    pub(super) status_lbl: gtk4::Label,
}

fn make_identity_cell(cap_txt: &str) -> (gtk4::Box, gtk4::Label) {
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
}

/// Build the full widget hierarchy for Card `"appearance-user-account"`.
pub(super) fn build_card_layout(runtime: &StudioRuntime, loc: UiLocale) -> UserAccountWidgets {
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

    let (user_cell, user_val_lbl) = make_identity_cell(tr(loc, "当前账户", "Username"));
    let (uid_cell, uid_val_lbl) = make_identity_cell(tr(loc, "用户 UID", "User UID"));
    let (shell_cell, shell_val_lbl) = make_identity_cell(tr(loc, "当前登录终端", "Current Login Shell"));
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
    let (shell_dropdown, apply_shell_btn) = build_shell_row(&account_list, runtime, loc, ro_tip);
    let (greetd_badge, greeter_bg_badge, sync_wp_btn, pick_wp_btn) =
        build_greeter_row(&account_list, runtime, loc, ro_tip);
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

    UserAccountWidgets {
        card,
        role_badge,
        user_val_lbl,
        uid_val_lbl,
        shell_val_lbl,
        groups_flow,
        shell_dropdown,
        apply_shell_btn,
        greetd_badge,
        greeter_bg_badge,
        sync_wp_btn,
        pick_wp_btn,
        status_lbl,
    }
}

fn build_shell_row(
    account_list: &gtk4::Box,
    runtime: &StudioRuntime,
    loc: UiLocale,
    ro_tip: &str,
) -> (gtk4::DropDown, gtk4::Button) {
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
    (shell_dropdown, apply_shell_btn)
}

fn build_greeter_row(
    account_list: &gtk4::Box,
    runtime: &StudioRuntime,
    loc: UiLocale,
    ro_tip: &str,
) -> (gtk4::Label, gtk4::Label, gtk4::Button, gtk4::Button) {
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

    (greetd_badge, greeter_bg_badge, sync_wp_btn, pick_wp_btn)
}
