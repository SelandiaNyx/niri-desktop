//! Individual search result row renderer for `"pkg-repo-search"`, handling official repo
//! Polkit install/uninstall and AUR terminal helper launches.

use std::cell::RefCell;
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    RepoSearchResult, build_terminal_install_command, install_official_packages_via_polkit,
    is_protected_core_package, uninstall_packages_via_polkit,
};

use super::super::shared::{
    AppControlShared, DomainSyncHooks, spawn_terminal_command_with_refresh,
    sync_after_package_mutation, toast_polkit_package_error,
};
use crate::domains::{
    DesktopAppIndex, DomainCoordinator, app_icon_widget, confirm_destructive, configure_ellipsize,
    set_pointer,
};
use crate::runtime::StudioRuntime;

// Single internal call site (`repo_search::search_section`); passes 9 distinct item/runtime/hook/state handles directly.
#[allow(clippy::too_many_arguments)]
pub(super) fn build_repo_result_row(
    item: &RepoSearchResult,
    app_index: &DesktopAppIndex,
    has_aur_helper: bool,
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    shared: &AppControlShared,
    hooks: &DomainSyncHooks,
    res_ref: &Rc<RefCell<Vec<RepoSearchResult>>>,
    loc: UiLocale,
) -> gtk4::Box {
    let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
    row.add_css_class("nd-row");
    row.add_css_class("compact");

    let resolved_icon = app_index.resolve_icon_for_package(&item.name);
    let icon_w = app_icon_widget(Some(&resolved_icon), "package-x-generic-symbolic", 24);
    row.append(&icon_w);

    let col = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
    col.add_css_class("nd-user-content");
    col.set_hexpand(true);

    let top = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    let repo_badge = gtk4::Label::new(Some(&item.repo));
    repo_badge.add_css_class("nd-badge");
    repo_badge.add_css_class("nd-user-content");
    if item.is_aur {
        repo_badge.add_css_class("nd-badge-accent");
    }
    top.append(&repo_badge);

    let name_lbl = gtk4::Label::new(Some(&item.name));
    name_lbl.add_css_class("nd-row-title");
    name_lbl.add_css_class("nd-user-content");
    name_lbl.set_halign(gtk4::Align::Start);
    configure_ellipsize(&name_lbl, 28);
    top.append(&name_lbl);

    if !item.version.is_empty() {
        let ver_lbl = gtk4::Label::new(Some(&item.version));
        ver_lbl.add_css_class("nd-caption");
        ver_lbl.add_css_class("nd-tabular");
        ver_lbl.add_css_class("nd-user-content");
        configure_ellipsize(&ver_lbl, 18);
        top.append(&ver_lbl);
    }

    if item.installed {
        let inst_badge = gtk4::Label::new(Some(tr(loc, "已安装", "Installed")));
        inst_badge.add_css_class("nd-badge");
        inst_badge.add_css_class("nd-badge-ok");
        top.append(&inst_badge);
    }
    col.append(&top);

    if !item.description.is_empty() {
        let desc_lbl = gtk4::Label::new(Some(&item.description));
        desc_lbl.add_css_class("nd-caption");
        desc_lbl.add_css_class("nd-user-content");
        desc_lbl.set_halign(gtk4::Align::Start);
        configure_ellipsize(&desc_lbl, 66);
        col.append(&desc_lbl);
    }
    row.append(&col);

    if item.installed {
        let protected = is_protected_core_package(&item.name);
        let uninstall_btn = gtk4::Button::with_label(tr(loc, "卸载", "Uninstall"));
        uninstall_btn.add_css_class("nd-action-danger");
        set_pointer(&uninstall_btn);

        if runtime.read_only_mode {
            uninstall_btn.set_sensitive(false);
            uninstall_btn.set_tooltip_text(Some(tr(loc, "只读预览模式", "Read-only preview")));
        } else if protected {
            uninstall_btn.set_sensitive(false);
            uninstall_btn.set_tooltip_text(Some(tr(
                loc,
                "核心系统软件包已受保护，不可在此卸载。",
                "Protected core system package cannot be uninstalled here.",
            )));
        } else {
            let pkg_owned = item.name.clone();
            let rt_c = runtime.clone();
            let coord_c = coord.clone();
            let shared_c = shared.clone();
            let hooks_c = hooks.clone();
            let res_c = Rc::clone(res_ref);

            uninstall_btn.connect_clicked(move |btn| {
                if rt_c.read_only_mode {
                    return;
                }
                if shared_c.pkg_op_busy.get() {
                    coord_c.toast(tr(
                        loc,
                        "当前已有软件包维护任务正在执行，请稍候完成。",
                        "Another package operation is already running; please wait.",
                    ));
                    return;
                }
                let heading = match loc {
                    UiLocale::ZhCn => format!("卸载 {pkg_owned}？"),
                    UiLocale::EnUs => format!("Uninstall {pkg_owned}?"),
                };
                let body = match loc {
                    UiLocale::ZhCn => format!(
                        "将通过 Polkit 弹窗请求管理员权限安全移除软件包 {pkg_owned}。"
                    ),
                    UiLocale::EnUs => format!(
                        "Requests Polkit authorization to cleanly remove package {pkg_owned}."
                    ),
                };

                let btn_run = btn.clone();
                let pkg_run = pkg_owned.clone();
                let rt_run = rt_c.clone();
                let coord_run = coord_c.clone();
                let shared_run = shared_c.clone();
                let hooks_run = hooks_c.clone();
                let res_run = Rc::clone(&res_c);

                confirm_destructive(
                    Some(btn),
                    &heading,
                    &body,
                    tr(loc, "授权卸载", "Uninstall"),
                    move || {
                        if shared_run.pkg_op_busy.replace(true) {
                            coord_run.toast(tr(
                                loc,
                                "当前已有软件包维护任务正在执行，请稍候完成。",
                                "Another package operation is already running; please wait.",
                            ));
                            return;
                        }
                        btn_run.set_sensitive(false);
                        btn_run.set_label(tr(loc, "卸载中…", "Removing…"));

                        let btn_done = btn_run.clone();
                        let pkg_arg = vec![pkg_run.clone()];
                        let rt_done = rt_run.clone();
                        let coord_done = coord_run.clone();
                        let shared_done = shared_run.clone();
                        let hooks_done = hooks_run.clone();
                        let res_done = Rc::clone(&res_run);

                        coord_run.spawn_scoped(
                            &rt_run,
                            async move { uninstall_packages_via_polkit(&pkg_arg).await },
                            move |res| {
                                shared_done.pkg_op_busy.set(false);
                                btn_done.set_sensitive(true);
                                btn_done.set_label(tr(loc, "卸载", "Uninstall"));
                                match res {
                                    Ok(outcome) if outcome.success => {
                                        for r in res_done.borrow_mut().iter_mut() {
                                            if r.name == pkg_run {
                                                r.installed = false;
                                            }
                                        }
                                        let msg = match loc {
                                            UiLocale::ZhCn => format!("已卸载：{pkg_run}"),
                                            UiLocale::EnUs => format!("Uninstalled {pkg_run}"),
                                        };
                                        coord_done.toast(&msg);
                                        sync_after_package_mutation(
                                            &rt_done,
                                            &coord_done,
                                            &shared_done,
                                            &hooks_done,
                                            loc,
                                            false,
                                        );
                                    }
                                    Ok(outcome) => {
                                        let msg = match loc {
                                            UiLocale::ZhCn => {
                                                format!("卸载失败：{}", outcome.summary)
                                            }
                                            UiLocale::EnUs => {
                                                format!("Uninstall failed: {}", outcome.summary)
                                            }
                                        };
                                        coord_done.toast(&msg);
                                    }
                                    Err(err) => toast_polkit_package_error(
                                        &coord_done,
                                        &err,
                                        "卸载软件包",
                                        "uninstall package",
                                        loc,
                                    ),
                                }
                            },
                        );
                    },
                );
            });
        }
        row.append(&uninstall_btn);
    } else if !item.is_aur {
        let install_btn = gtk4::Button::with_label(tr(loc, "安装", "Install"));
        install_btn.add_css_class("nd-action-primary");
        set_pointer(&install_btn);

        if runtime.read_only_mode {
            install_btn.set_sensitive(false);
            install_btn.set_tooltip_text(Some(tr(loc, "只读预览模式", "Read-only preview")));
        } else {
            let pkg_owned = item.name.clone();
            let rt_c = runtime.clone();
            let coord_c = coord.clone();
            let shared_c = shared.clone();
            let hooks_c = hooks.clone();
            let res_c = Rc::clone(res_ref);

            install_btn.connect_clicked(move |btn| {
                if rt_c.read_only_mode {
                    return;
                }
                if shared_c.pkg_op_busy.replace(true) {
                    coord_c.toast(tr(
                        loc,
                        "当前已有软件包维护任务正在执行，请稍候完成。",
                        "Another package operation is already running; please wait.",
                    ));
                    return;
                }
                btn.set_sensitive(false);
                btn.set_label(tr(loc, "安装中…", "Installing…"));

                let btn_done = btn.clone();
                let pkg_run = pkg_owned.clone();
                let pkg_arg = vec![pkg_owned.clone()];
                let rt_done = rt_c.clone();
                let coord_done = coord_c.clone();
                let shared_done = shared_c.clone();
                let hooks_done = hooks_c.clone();
                let res_done = Rc::clone(&res_c);

                coord_c.spawn_scoped(
                    &rt_c,
                    async move { install_official_packages_via_polkit(&pkg_arg).await },
                    move |res| {
                        shared_done.pkg_op_busy.set(false);
                        btn_done.set_sensitive(true);
                        btn_done.set_label(tr(loc, "安装", "Install"));
                        match res {
                            Ok(outcome) if outcome.success => {
                                for r in res_done.borrow_mut().iter_mut() {
                                    if r.name == pkg_run {
                                        r.installed = true;
                                    }
                                }
                                let msg = match loc {
                                    UiLocale::ZhCn => format!("已安装：{pkg_run}"),
                                    UiLocale::EnUs => format!("Installed {pkg_run}"),
                                };
                                coord_done.toast(&msg);
                                sync_after_package_mutation(
                                    &rt_done,
                                    &coord_done,
                                    &shared_done,
                                    &hooks_done,
                                    loc,
                                    false,
                                );
                            }
                            Ok(outcome) => {
                                let msg = match loc {
                                    UiLocale::ZhCn => format!("安装失败：{}", outcome.summary),
                                    UiLocale::EnUs => format!("Install failed: {}", outcome.summary),
                                };
                                coord_done.toast(&msg);
                            }
                            Err(err) => toast_polkit_package_error(
                                &coord_done,
                                &err,
                                "安装软件包",
                                "install package",
                                loc,
                            ),
                        }
                    },
                );
            });
        }
        row.append(&install_btn);
    } else {
        let aur_btn = gtk4::Button::with_label(if has_aur_helper {
            tr(loc, "终端安装", "Install in Terminal")
        } else {
            tr(loc, "需 AUR 助手", "Needs AUR Helper")
        });
        aur_btn.add_css_class("nd-pill-btn");
        set_pointer(&aur_btn);

        if runtime.read_only_mode {
            aur_btn.set_sensitive(false);
            aur_btn.set_tooltip_text(Some(tr(loc, "只读预览模式", "Read-only preview")));
        } else if !has_aur_helper {
            aur_btn.set_sensitive(false);
            aur_btn.set_tooltip_text(Some(tr(
                loc,
                "未检测到 paru 或 yay，请先在终端安装 AUR 助手后再构建 AUR 包。",
                "No paru or yay helper detected; install an AUR helper before building AUR packages.",
            )));
        } else {
            aur_btn.set_tooltip_text(Some(tr(
                loc,
                "在外部终端通过 paru / yay 交互构建并安装此 AUR 软件包",
                "Open interactive terminal to build and install this AUR package with paru / yay",
            )));
            let pkg_owned = item.name.clone();
            let rt_c = runtime.clone();
            let coord_c = coord.clone();
            let shared_c = shared.clone();
            let hooks_c = hooks.clone();
            aur_btn.connect_clicked(move |_| {
                spawn_terminal_command_with_refresh(
                    build_terminal_install_command(&[pkg_owned.as_str()], true),
                    tr(
                        loc,
                        "已启动终端 AUR 安装会话，请在终端中审阅 PKGBUILD 并确认。",
                        "Launched interactive terminal AUR install session.",
                    ),
                    tr(loc, "启动终端安装失败", "Failed launching terminal installer"),
                    tr(
                        loc,
                        "未检测到可用终端模拟器或软件包名非法。",
                        "No supported terminal emulator found or invalid package name.",
                    ),
                    None,
                    &rt_c,
                    &coord_c,
                    &shared_c,
                    &hooks_c,
                    loc,
                );
            });
        }
        row.append(&aur_btn);
    }

    row
}

