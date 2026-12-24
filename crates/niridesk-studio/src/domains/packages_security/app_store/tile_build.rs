//! Curated app tile builder for `app_store` with weak button handles and RO guards.
//!
//! # Responsibilities
//! - Renders each curated app tile (icon, original upstream brand name marked `.nd-user-content`,
//!   package/AUR/status badges, 2-line description, and contextual action footer).
//! - Wires Polkit uninstall (with confirmation), AUR interactive terminal launch, and one-click
//!   official Polkit install.
//!
//! # Safety & Invariants
//! - All async/confirmation closures hold `glib::WeakRef<gtk4::Button>` so filtering or searching
//!   while Polkit is open never pins detached tile widgets in memory.
//! - Every mutating click handler checks `rt_c.read_only_mode` upfront.

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    CuratedAppEntry, build_terminal_install_command, install_official_packages_via_polkit,
    is_protected_core_package, uninstall_packages_via_polkit,
};

use crate::domains::packages_security::shared::{
    AppControlShared, DomainSyncHooks, spawn_terminal_command_with_refresh,
    sync_after_package_mutation, toast_polkit_package_error,
};
use crate::domains::{DomainCoordinator, confirm_destructive, safe_icon, set_pointer};
use crate::runtime::StudioRuntime;

pub(super) fn build_curated_app_tile(
    entry: &CuratedAppEntry,
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    shared: &AppControlShared,
    hooks: &DomainSyncHooks,
    loc: UiLocale,
) -> gtk4::Box {
    let tile = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    tile.add_css_class("nd-tile");
    tile.set_hexpand(true);

    let top = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let icon = safe_icon(
        Some(&entry.icon_name),
        "application-x-executable-symbolic",
    );
    icon.set_pixel_size(24);
    icon.set_valign(gtk4::Align::Center);
    top.append(&icon);

    let title_col = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
    title_col.set_hexpand(true);

    let title_lbl = gtk4::Label::new(Some(entry.title(loc.is_zh())));
    title_lbl.add_css_class("nd-row-title");
    // Upstream software brand names (e.g. `Firefox`, `Chromium`, `GIMP`, `OBS Studio`, `Yazi`)
    // are intentionally preserved verbatim rather than awkwardly translated.
    title_lbl.add_css_class("nd-user-content");
    title_lbl.set_halign(gtk4::Align::Fill);
    title_lbl.set_xalign(0.0);
    title_lbl.set_hexpand(true);
    title_lbl.set_ellipsize(gtk4::pango::EllipsizeMode::End);
    title_lbl.set_max_width_chars(22);
    title_lbl.set_tooltip_text(Some(entry.title(loc.is_zh())));
    title_col.append(&title_lbl);

    let badges_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 4);
    let pkg_badge = gtk4::Label::new(Some(&entry.package_name));
    pkg_badge.add_css_class("nd-badge");
    pkg_badge.add_css_class("nd-user-content");
    pkg_badge.set_ellipsize(gtk4::pango::EllipsizeMode::End);
    pkg_badge.set_max_width_chars(14);
    badges_row.append(&pkg_badge);

    let status_badge = gtk4::Label::new(Some(if entry.installed {
        tr(loc, "已安装", "Installed")
    } else if entry.is_aur {
        "AUR"
    } else {
        tr(loc, "未安装", "Available")
    }));
    status_badge.add_css_class("nd-badge");
    if entry.installed {
        status_badge.add_css_class("nd-badge-ok");
    } else if entry.is_aur {
        status_badge.add_css_class("nd-badge-accent");
    }
    badges_row.append(&status_badge);

    title_col.append(&badges_row);
    top.append(&title_col);
    tile.append(&top);

    let desc_lbl = gtk4::Label::new(Some(entry.desc(loc.is_zh())));
    desc_lbl.add_css_class("nd-caption");
    desc_lbl.set_halign(gtk4::Align::Fill);
    desc_lbl.set_xalign(0.0);
    desc_lbl.set_hexpand(true);
    desc_lbl.set_wrap(true);
    desc_lbl.set_lines(2);
    desc_lbl.set_ellipsize(gtk4::pango::EllipsizeMode::End);
    desc_lbl.set_max_width_chars(24);
    desc_lbl.set_vexpand(true);
    desc_lbl.set_tooltip_text(Some(entry.desc(loc.is_zh())));
    tile.append(&desc_lbl);

    let footer = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    footer.set_halign(gtk4::Align::End);

    if entry.installed {
        let protected = is_protected_core_package(&entry.package_name);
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
            uninstall_btn.set_tooltip_text(Some(tr(
                loc,
                "通过 Polkit 授权安全卸载此软件包",
                "Safely uninstall this package via Polkit",
            )));
            let pkg_owned = entry.package_name.clone();
            let title_owned = entry.title(loc.is_zh()).to_string();
            let rt_c = runtime.clone();
            let coord_c = coord.clone();
            let shared_c = shared.clone();
            let hooks_c = hooks.clone();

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
                    UiLocale::ZhCn => format!("卸载 {title_owned}？"),
                    UiLocale::EnUs => format!("Uninstall {title_owned}?"),
                };
                let body = match loc {
                    UiLocale::ZhCn => format!(
                        "将通过 Polkit 弹窗请求管理员权限安全移除软件包 {pkg_owned}（不会级联删除其他无关软件）。"
                    ),
                    UiLocale::EnUs => format!(
                        "Requests Polkit authorization to cleanly remove package {pkg_owned} without cascade removals."
                    ),
                };

                let btn_w = btn.downgrade();
                let pkg_run = pkg_owned.clone();
                let title_run = title_owned.clone();
                let rt_run = rt_c.clone();
                let coord_run = coord_c.clone();
                let shared_run = shared_c.clone();
                let hooks_run = hooks_c.clone();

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
                        if let Some(btn_run) = btn_w.upgrade() {
                            btn_run.set_sensitive(false);
                            btn_run.set_label(tr(loc, "卸载中…", "Removing…"));
                        }

                        let btn_done_w = btn_w.clone();
                        let pkg_arg = vec![pkg_run.clone()];
                        let rt_done = rt_run.clone();
                        let coord_done = coord_run.clone();
                        let shared_done = shared_run.clone();
                        let hooks_done = hooks_run.clone();

                        coord_run.spawn_scoped(
                            &rt_run,
                            async move { uninstall_packages_via_polkit(&pkg_arg).await },
                            move |res| {
                                shared_done.pkg_op_busy.set(false);
                                if let Some(btn_done) = btn_done_w.upgrade() {
                                    btn_done.set_sensitive(true);
                                    btn_done.set_label(tr(loc, "卸载", "Uninstall"));
                                }
                                match res {
                                    Ok(outcome) if outcome.success => {
                                        let msg = match loc {
                                            UiLocale::ZhCn => {
                                                format!("已卸载：{title_run} ({pkg_run})")
                                            }
                                            UiLocale::EnUs => {
                                                format!("Uninstalled {title_run} ({pkg_run})")
                                            }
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
                                            UiLocale::ZhCn => format!(
                                                "卸载 {pkg_run} 未成功：{}",
                                                outcome.summary
                                            ),
                                            UiLocale::EnUs => format!(
                                                "Uninstall failed for {pkg_run}: {}",
                                                outcome.summary
                                            ),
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
        footer.append(&uninstall_btn);
    } else if entry.is_aur {
        let has_helper = shared.aur_helper.borrow().is_some();
        let install_btn = gtk4::Button::with_label(tr(loc, "终端安装", "Install in Terminal"));
        install_btn.add_css_class("nd-pill-btn");
        set_pointer(&install_btn);

        if runtime.read_only_mode {
            install_btn.set_sensitive(false);
            install_btn.set_tooltip_text(Some(tr(loc, "只读预览模式", "Read-only preview")));
        } else if !has_helper {
            install_btn.set_sensitive(false);
            install_btn.set_tooltip_text(Some(tr(
                loc,
                "未检测到 paru 或 yay，请先安装 AUR 助手。",
                "No paru or yay helper detected.",
            )));
        } else {
            let pkg_owned = entry.package_name.clone();
            let rt_c = runtime.clone();
            let coord_c = coord.clone();
            let shared_c = shared.clone();
            let hooks_c = hooks.clone();
            install_btn.connect_clicked(move |_| {
                if rt_c.read_only_mode {
                    return;
                }
                spawn_terminal_command_with_refresh(
                    build_terminal_install_command(&[pkg_owned.as_str()], true),
                    tr(
                        loc,
                        "已启动终端 AUR 安装会话，请在终端中确认。",
                        "Launched interactive AUR terminal installation.",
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
        footer.append(&install_btn);
    } else {
        let install_btn = gtk4::Button::with_label(tr(loc, "一键安装", "Install"));
        install_btn.add_css_class("nd-action-primary");
        set_pointer(&install_btn);

        if runtime.read_only_mode {
            install_btn.set_sensitive(false);
            install_btn.set_tooltip_text(Some(tr(loc, "只读预览模式", "Read-only preview")));
        } else {
            install_btn.set_tooltip_text(Some(tr(
                loc,
                "通过 Polkit 授权同步安装此官方仓库软件",
                "Install this official package safely via Polkit",
            )));
            let pkg_owned = entry.package_name.clone();
            let title_owned = entry.title(loc.is_zh()).to_string();
            let rt_c = runtime.clone();
            let coord_c = coord.clone();
            let shared_c = shared.clone();
            let hooks_c = hooks.clone();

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

                let btn_w = btn.downgrade();
                let pkg_run = pkg_owned.clone();
                let title_run = title_owned.clone();
                let pkg_arg = vec![pkg_owned.clone()];
                let rt_done = rt_c.clone();
                let coord_done = coord_c.clone();
                let shared_done = shared_c.clone();
                let hooks_done = hooks_c.clone();

                coord_c.spawn_scoped(
                    &rt_c,
                    async move { install_official_packages_via_polkit(&pkg_arg).await },
                    move |res| {
                        shared_done.pkg_op_busy.set(false);
                        if let Some(btn_done) = btn_w.upgrade() {
                            btn_done.set_sensitive(true);
                            btn_done.set_label(tr(loc, "一键安装", "Install"));
                        }
                        match res {
                            Ok(outcome) if outcome.success => {
                                let msg = match loc {
                                    UiLocale::ZhCn => format!("已安装：{title_run} ({pkg_run})"),
                                    UiLocale::EnUs => format!("Installed {title_run} ({pkg_run})"),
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
                                        format!("安装 {pkg_run} 未成功：{}", outcome.summary)
                                    }
                                    UiLocale::EnUs => {
                                        format!("Install failed for {pkg_run}: {}", outcome.summary)
                                    }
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
        footer.append(&install_btn);
    }

    tile.append(&footer);
    tile
}
