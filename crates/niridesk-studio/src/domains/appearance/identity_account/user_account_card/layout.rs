//! GTK widget layout construction for Card `"appearance-user-account"`.
//!
//! - **Owns**: `UserAccountWidgets` and `build_card_layout` (card header, identity/groups inset,
//!   `/etc/shells` dropdown & apply button, `greetd` wallpaper sync controls, and status label).
//! - **Does NOT own**: Async probing or `UserAccountInfo` projection (`apply.rs`), Polkit `chsh`
//!   wiring (`wiring.rs`), or greeter wallpaper resolution (`greeter_wallpaper.rs`).
//! - **Fault-isolation & safety boundaries**: Applies read-only initial button
//!   sensitivity and tooltips, attaches `.nd-user-content` to all user-derived value widgets, and
//!   keeps all static labels pure single-language via `niridesk_design::tr`.

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;

use super::super::greeter_wallpaper::Widgets;
use crate::domains::{build_list, build_section_card, configure_ellipsize, set_pointer};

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
    pub(super) undo_shell_btn: gtk4::Button,
    pub(super) reload_shell_btn: gtk4::Button,
    pub(super) shell_status: gtk4::Label,
    pub(super) greeter: Widgets,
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
pub(super) fn build_card_layout(read_only: bool, loc: UiLocale) -> UserAccountWidgets {
    let (card, actions, body) = build_section_card(
        tr(
            loc,
            "账户、登录终端与登录界面壁纸",
            "User Account, Login Shell & Greeter Wallpaper",
        ),
        Some(tr(
            loc,
            "查看账户和用户组，切换登录终端，或为登录界面选择公开背景。",
            "Review your account and groups, change your login shell or choose a public sign-in background.",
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
    let (shell_cell, shell_val_lbl) =
        make_identity_cell(tr(loc, "当前登录终端", "Current Login Shell"));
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
    let (shell_dropdown, apply_shell_btn, undo_shell_btn, reload_shell_btn, shell_status) =
        build_shell_row(&account_list, read_only, loc, ro_tip);
    let greeter = build_greeter_row(&account_list, loc);
    body.append(&account_list);

    UserAccountWidgets {
        card,
        role_badge,
        user_val_lbl,
        uid_val_lbl,
        shell_val_lbl,
        groups_flow,
        shell_dropdown,
        apply_shell_btn,
        undo_shell_btn,
        reload_shell_btn,
        shell_status,
        greeter,
    }
}

fn build_shell_row(
    account_list: &gtk4::Box,
    read_only: bool,
    loc: UiLocale,
    ro_tip: &str,
) -> (
    gtk4::DropDown,
    gtk4::Button,
    gtk4::Button,
    gtk4::Button,
    gtk4::Label,
) {
    let shell_pane = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    shell_pane.add_css_class("nd-row");

    let shell_title = gtk4::Label::new(Some(tr(loc, "默认登录终端切换", "Default Login Shell")));
    shell_title.add_css_class("nd-row-title");
    shell_title.set_halign(gtk4::Align::Start);
    let shell_sub = gtk4::Label::new(Some(tr(
        loc,
        "仅修改当前账户。选择系统已注册并通过检查的程序，下次登录生效。",
        "Choose a verified system shell for your account. The change takes effect on your next login.",
    )));
    shell_sub.add_css_class("nd-caption");
    shell_sub.set_halign(gtk4::Align::Start);
    shell_sub.set_xalign(0.0);
    shell_sub.set_wrap(true);
    shell_pane.append(&shell_title);
    shell_pane.append(&shell_sub);

    let shell_ctrl_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    shell_ctrl_row.set_hexpand(true);

    let shell_dropdown = gtk4::DropDown::from_strings(&["…"]);
    shell_dropdown.add_css_class("nd-user-content");
    shell_dropdown.set_hexpand(true);
    shell_dropdown.set_sensitive(false);
    set_pointer(&shell_dropdown);
    shell_dropdown.set_tooltip_text(Some(tr(
        loc,
        "选择目标登录终端路径",
        "Select target login shell executable",
    )));

    let apply_shell_btn = gtk4::Button::with_label(tr(loc, "应用", "Apply"));
    apply_shell_btn.add_css_class("nd-action-primary");
    apply_shell_btn.set_sensitive(false);
    set_pointer(&apply_shell_btn);
    if read_only {
        apply_shell_btn.set_tooltip_text(Some(ro_tip));
    } else {
        apply_shell_btn.set_tooltip_text(Some(tr(
            loc,
            "通过 Polkit 鉴权更新用户默认登录终端",
            "Update your login shell via Polkit authentication",
        )));
    }

    let undo_shell_btn = gtk4::Button::with_label(tr(loc, "撤销", "Undo"));
    undo_shell_btn.add_css_class("nd-pill-btn");
    undo_shell_btn.set_tooltip_text(Some(tr(
        loc,
        "撤销本次会话中最近一次登录终端修改",
        "Undo the last login shell change in this session",
    )));
    undo_shell_btn.set_visible(false);
    undo_shell_btn.set_sensitive(false);
    set_pointer(&undo_shell_btn);
    let reload_shell_btn = gtk4::Button::from_icon_name("view-refresh-symbolic");
    let refresh = tr(
        loc,
        "重新读取账户和可用登录终端",
        "Reload account and login shells",
    );
    reload_shell_btn.set_tooltip_text(Some(refresh));
    reload_shell_btn.update_property(&[gtk4::accessible::Property::Label(refresh)]);
    reload_shell_btn.add_css_class("nd-pill-btn");
    set_pointer(&reload_shell_btn);
    shell_ctrl_row.append(&shell_dropdown);
    shell_ctrl_row.append(&reload_shell_btn);
    shell_ctrl_row.append(&undo_shell_btn);
    shell_ctrl_row.append(&apply_shell_btn);
    shell_pane.append(&shell_ctrl_row);
    let shell_status = gtk4::Label::builder()
        .label(tr(loc, "正在核对当前账户…", "Checking your account…"))
        .xalign(0.)
        .wrap(true)
        .wrap_mode(gtk4::pango::WrapMode::WordChar)
        .build();
    shell_status.add_css_class("nd-caption");
    shell_status.add_css_class("nd-user-content");
    shell_pane.append(&shell_status);
    account_list.append(&shell_pane);
    (
        shell_dropdown,
        apply_shell_btn,
        undo_shell_btn,
        reload_shell_btn,
        shell_status,
    )
}

fn build_greeter_row(list: &gtk4::Box, loc: UiLocale) -> Widgets {
    let pane = gtk4::Box::new(gtk4::Orientation::Vertical, 7);
    pane.add_css_class("nd-row");
    let header = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let title = gtk4::Label::builder()
        .label(tr(loc, "登录界面备用背景", "Sign-in background"))
        .hexpand(true)
        .xalign(0.)
        .wrap(true)
        .build();
    title.add_css_class("nd-row-title");
    let badge = gtk4::Label::new(Some(tr(loc, "待核实", "Not checked")));
    badge.add_css_class("nd-badge");
    let refresh = gtk4::Button::from_icon_name("view-refresh-symbolic");
    let caption = tr(
        loc,
        "重新核对登录器和公开背景",
        "Check the greeter and its public background",
    );
    refresh.set_tooltip_text(Some(caption));
    refresh.update_property(&[gtk4::accessible::Property::Label(caption)]);
    refresh.add_css_class("nd-pill-btn");
    set_pointer(&refresh);
    header.append(&title);
    header.append(&badge);
    header.append(&refresh);
    let intro = gtk4::Label::builder().xalign(0.).wrap(true)
        .wrap_mode(gtk4::pango::WrapMode::WordChar)
        .label(tr(loc, "登录前和本机所有账户都可能看到这张图片。发布前会先预览，已有的自定义设置优先。", "Anyone at sign-in and all local accounts can see this image. Review it first. Custom overrides still take priority.")).build();
    intro.add_css_class("nd-caption");
    let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let action = |caption, class| {
        let button = gtk4::Button::with_label(caption);
        button.add_css_class(class);
        button.set_sensitive(false);
        set_pointer(&button);
        row.append(&button);
        button
    };
    let sync = action(
        tr(loc, "预览当前壁纸", "Preview wallpaper"),
        "nd-action-primary",
    );
    let pick = action(tr(loc, "选择图片", "Choose image"), "nd-pill-btn");
    let undo = action(tr(loc, "撤销发布", "Undo"), "nd-pill-btn");
    undo.set_visible(false);
    let status = gtk4::Label::builder()
        .xalign(0.)
        .wrap(true)
        .wrap_mode(gtk4::pango::WrapMode::WordChar)
        .build();
    status.add_css_class("nd-caption");
    pane.append(&header);
    pane.append(&intro);
    pane.append(&row);
    pane.append(&status);
    list.append(&pane);
    Widgets {
        pane,
        badge,
        status,
        sync,
        pick,
        undo,
        refresh,
    }
}
