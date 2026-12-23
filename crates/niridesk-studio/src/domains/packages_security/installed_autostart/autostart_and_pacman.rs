//! XDG Autostart tab and installed Arch packages browser tab for
//! `packages_security::installed_autostart`.

use std::cell::Cell;
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    AutostartEntry, InstalledPackageInfo, build_terminal_uninstall_command,
    is_protected_core_package, scan_autostart_entries_for_locale, set_app_autostart,
};

use super::super::shared::{
    AppControlShared, BrowserRenderState, DomainSyncHooks, PKG_BROWSER_DEFAULT_LIMIT,
    PkgBrowserTab, PkgSortMode, spawn_terminal_command_with_refresh,
};
use super::helpers::{
    format_autostart_summary, format_browser_summary, resolve_autostart_icon,
    synthesize_fallback_desktop_entry,
};
use crate::domains::{
    DomainCoordinator, app_icon_widget, build_list, confirm_destructive, configure_ellipsize, make_pill_button,
    score_search_match, set_pointer,
};
use crate::i18n_helpers::format_bytes_compact;
use crate::runtime::StudioRuntime;

#[allow(clippy::too_many_arguments)]
pub(super) fn populate_autostart_tab(
    container: &gtk4::Box,
    count_badge: &gtk4::Label,
    summary_lbl: &gtk4::Label,
    expand_btn: &gtk4::Button,
    shared: &AppControlShared,
    state: &BrowserRenderState<'_>,
    rt: &StudioRuntime,
    coord: &DomainCoordinator,
    locale: UiLocale,
) {
    let entries = shared.autostart_entries.borrow();
    let desktop_apps = shared.desktop_apps.borrow();
    let app_index = shared.app_index.borrow();

    let searching = !state.query.trim().is_empty();
    let mut matched: Vec<(u32, &AutostartEntry)> = entries
        .iter()
        .filter_map(|entry| {
            let score = score_search_match(
                state.query,
                &[&entry.name, &entry.desktop_id],
                &[&entry.comment, &entry.exec],
            )?;
            Some((score, entry))
        })
        .collect();

    matched.sort_by(|a, b| {
        let rel = if searching {
            b.0.cmp(&a.0)
        } else {
            std::cmp::Ordering::Equal
        };
        rel.then_with(|| {
            a.1.name
                .to_lowercase()
                .cmp(&b.1.name.to_lowercase())
                .then_with(|| a.1.desktop_id.cmp(&b.1.desktop_id))
        })
    });

    let total = matched.len();
    let display_cap = if state.show_all || !state.query.is_empty() {
        total
    } else {
        total.min(PKG_BROWSER_DEFAULT_LIMIT)
    };
    let enabled_total = entries.iter().filter(|e| e.enabled).count();

    count_badge.set_text(&match locale {
        UiLocale::ZhCn => format!("{total} 项"),
        UiLocale::EnUs => format!("{total} Items"),
    });
    summary_lbl.set_text(&format_autostart_summary(
        display_cap,
        total,
        enabled_total,
        entries.len(),
        locale,
    ));
    expand_btn.set_visible(display_cap < total);

    if matched.is_empty() {
        let empty = gtk4::Label::new(Some(tr(
            locale,
            "未找到匹配的开机自启项目。",
            "No matching autostart entries found.",
        )));
        empty.add_css_class("nd-caption");
        empty.set_halign(gtk4::Align::Start);
        container.append(&empty);
        return;
    }

    let auto_list = build_list();
    for (_, entry) in matched.into_iter().take(display_cap) {
        let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
        row.add_css_class("nd-row");
        row.add_css_class("compact");

        let resolved_icon = resolve_autostart_icon(entry, &desktop_apps, &app_index);
        let icon_w = app_icon_widget(
            resolved_icon.as_deref(),
            "application-x-executable-symbolic",
            24,
        );
        row.append(&icon_w);

        let sub_text = if !entry.comment.trim().is_empty() {
            format!("{} · {}", entry.comment, entry.desktop_id)
        } else {
            format!("{} · {}", entry.exec, entry.desktop_id)
        };

        let col = gtk4::Box::new(gtk4::Orientation::Vertical, 1);
        col.add_css_class("nd-user-content");
        col.set_hexpand(true);

        let title_lbl = gtk4::Label::new(Some(&entry.name));
        title_lbl.add_css_class("nd-row-title");
        title_lbl.add_css_class("nd-user-content");
        title_lbl.set_halign(gtk4::Align::Start);
        configure_ellipsize(&title_lbl, 40);

        let sub_lbl = gtk4::Label::new(Some(&sub_text));
        sub_lbl.add_css_class("nd-caption");
        sub_lbl.add_css_class("nd-user-content");
        sub_lbl.set_halign(gtk4::Align::Start);
        configure_ellipsize(&sub_lbl, 58);

        let effective_path = entry
            .user_override_path
            .as_ref()
            .unwrap_or(&entry.source_path);
        let tip = if entry.comment.trim().is_empty() {
            format!(
                "{}\n{} — {}\n{}",
                entry.name,
                entry.desktop_id,
                entry.exec,
                effective_path.display()
            )
        } else {
            format!(
                "{}\n{}\n{} — {}\n{}",
                entry.name,
                entry.comment,
                entry.desktop_id,
                entry.exec,
                effective_path.display()
            )
        };
        col.set_tooltip_text(Some(&tip));
        col.append(&title_lbl);
        col.append(&sub_lbl);
        row.append(&col);

        let origin_badge = if entry.is_system_provided {
            let b = gtk4::Label::new(Some(tr(locale, "系统自启", "System")));
            b.add_css_class("nd-badge");
            b
        } else {
            let b = gtk4::Label::new(Some(tr(locale, "用户自启", "User")));
            b.add_css_class("nd-badge");
            b.add_css_class("nd-badge-accent");
            b
        };
        row.append(&origin_badge);

        let sw = gtk4::Switch::builder()
            .active(entry.enabled)
            .valign(gtk4::Align::Center)
            .build();
        sw.update_relation(&[gtk4::accessible::Relation::LabelledBy(&[
            title_lbl.upcast_ref(),
        ])]);
        set_pointer(&sw);
        if rt.read_only_mode {
            sw.set_sensitive(false);
            sw.set_tooltip_text(Some(tr(locale, "只读预览模式", "Read-only preview")));
        } else {
            sw.set_tooltip_text(Some(tr(
                locale,
                "开启或关闭此应用的开机自启",
                "Enable or disable login autostart for this entry",
            )));
        }

        let sw_guard = Rc::new(Cell::new(false));
        let did = entry.desktop_id.clone();
        let entry_name = entry.name.clone();
        let fallback_app = desktop_apps
            .iter()
            .find(|a| a.desktop_id == entry.desktop_id)
            .cloned()
            .unwrap_or_else(|| synthesize_fallback_desktop_entry(entry));
        let entries_ref = Rc::clone(&shared.autostart_entries);
        let sum_w = summary_lbl.clone();
        let rt_c = rt.clone();
        let coord_c = coord.clone();
        let loc_code = locale.as_code().to_string();

        sw.connect_state_set(move |sw_w, want| {
            if sw_guard.get() {
                return glib::Propagation::Proceed;
            }
            if rt_c.read_only_mode {
                return glib::Propagation::Stop;
            }
            sw_w.set_sensitive(false);
            let did_bg = did.clone();
            let app_bg = fallback_app.clone();
            let loc_bg = loc_code.clone();
            let sw_done = sw_w.clone();
            let guard_done = Rc::clone(&sw_guard);
            let entries_done = Rc::clone(&entries_ref);
            let sum_done = sum_w.clone();
            let name_done = entry_name.clone();
            let coord_done = coord_c.clone();

            rt_c.spawn_on_main(
                async move {
                    tokio::task::spawn_blocking(move || {
                        let new_state = set_app_autostart(&did_bg, want, Some(&app_bg))
                            .map_err(|e| e.to_string())?;
                        let refreshed = scan_autostart_entries_for_locale(&loc_bg);
                        Ok::<(bool, Vec<AutostartEntry>), String>((new_state, refreshed))
                    })
                    .await
                    .map_err(|e| e.to_string())?
                },
                move |res| {
                    sw_done.set_sensitive(true);
                    match res {
                        Ok((new_state, refreshed)) => {
                            let enabled_cnt = refreshed.iter().filter(|e| e.enabled).count();
                            let pool_cnt = refreshed.len();
                            *entries_done.borrow_mut() = refreshed;
                            guard_done.set(true);
                            sw_done.set_active(new_state);
                            sw_done.set_state(new_state);
                            guard_done.set(false);
                            sum_done.set_text(&format_autostart_summary(
                                display_cap,
                                total,
                                enabled_cnt,
                                pool_cnt,
                                locale,
                            ));
                            let msg = match (new_state, locale) {
                                (true, UiLocale::ZhCn) => format!("已开启开机自启：{name_done}"),
                                (false, UiLocale::ZhCn) => format!("已关闭开机自启：{name_done}"),
                                (true, UiLocale::EnUs) => {
                                    format!("Enabled autostart for {name_done}")
                                }
                                (false, UiLocale::EnUs) => {
                                    format!("Disabled autostart for {name_done}")
                                }
                            };
                            coord_done.toast(&msg);
                        }
                        Err(err) => {
                            guard_done.set(true);
                            sw_done.set_active(!want);
                            sw_done.set_state(!want);
                            guard_done.set(false);
                            let msg = match locale {
                                UiLocale::ZhCn => format!("修改开机自启失败：{err}"),
                                UiLocale::EnUs => format!("Failed updating autostart: {err}"),
                            };
                            coord_done.toast(&msg);
                        }
                    }
                },
            );
            glib::Propagation::Stop
        });

        row.append(&sw);
        auto_list.append(&row);
    }
    container.append(&auto_list);
}

#[allow(clippy::too_many_arguments)]
pub(super) fn populate_arch_packages_tab(
    container: &gtk4::Box,
    count_badge: &gtk4::Label,
    summary_lbl: &gtk4::Label,
    expand_btn: &gtk4::Button,
    shared: &AppControlShared,
    hooks: &DomainSyncHooks,
    state: &BrowserRenderState<'_>,
    rt: &StudioRuntime,
    coord: &DomainCoordinator,
    locale: UiLocale,
) {
    let installed_packages = shared.installed_pkgs.borrow();
    let app_index = shared.app_index.borrow();

    let searching = !state.query.trim().is_empty();
    let mut matched: Vec<(u32, &InstalledPackageInfo)> = installed_packages
        .iter()
        .filter(|pkg| match state.tab {
            PkgBrowserTab::DesktopApps | PkgBrowserTab::Autostart => false,
            PkgBrowserTab::Explicit => pkg.explicit,
            PkgBrowserTab::Foreign => pkg.foreign,
            PkgBrowserTab::Orphans => pkg.orphan,
            PkgBrowserTab::AllPackages => true,
        })
        .filter_map(|pkg| {
            let score = score_search_match(
                state.query,
                &[&pkg.name],
                &[&pkg.description, &pkg.version],
            )?;
            Some((score, pkg))
        })
        .collect();

    match state.sort {
        PkgSortMode::Name => matched.sort_by(|a, b| {
            let rel = if searching {
                b.0.cmp(&a.0)
            } else {
                std::cmp::Ordering::Equal
            };
            rel.then_with(|| a.1.name.cmp(&b.1.name))
        }),
        PkgSortMode::Size => matched.sort_by(|a, b| {
            let rel = if searching {
                b.0.cmp(&a.0)
            } else {
                std::cmp::Ordering::Equal
            };
            rel.then_with(|| b.1.installed_size_bytes.cmp(&a.1.installed_size_bytes))
                .then_with(|| a.1.name.cmp(&b.1.name))
        }),
    }

    let total = matched.len();
    let display_cap = if state.show_all || !state.query.is_empty() {
        total
    } else {
        total.min(PKG_BROWSER_DEFAULT_LIMIT)
    };

    count_badge.set_text(&match locale {
        UiLocale::ZhCn => format!("{total} 个包"),
        UiLocale::EnUs => format!("{total} Pkgs"),
    });
    summary_lbl.set_text(&format_browser_summary(
        display_cap,
        total,
        installed_packages.len(),
        false,
        locale,
    ));
    expand_btn.set_visible(display_cap < total);

    if matched.is_empty() {
        let empty_msg = if state.tab == PkgBrowserTab::Orphans && state.query.is_empty() {
            tr(
                locale,
                "当前系统没有孤立依赖包，非常干净。",
                "No orphan packages detected; your system is clean.",
            )
        } else {
            tr(
                locale,
                "未找到匹配的已安装软件包。",
                "No matching installed packages found.",
            )
        };
        let empty = gtk4::Label::new(Some(empty_msg));
        empty.add_css_class("nd-caption");
        empty.set_halign(gtk4::Align::Start);
        container.append(&empty);
        return;
    }

    let pkgs_list = build_list();
    for (_, pkg) in matched.into_iter().take(display_cap) {
        let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
        row.add_css_class("nd-row");
        row.add_css_class("compact");

        let resolved_icon = app_index.resolve_icon_for_package(&pkg.name);
        let icon_w = app_icon_widget(Some(&resolved_icon), "package-x-generic-symbolic", 22);
        row.append(&icon_w);

        let col = gtk4::Box::new(gtk4::Orientation::Vertical, 1);
        col.add_css_class("nd-user-content");
        col.set_hexpand(true);

        let head_line = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        let name_lbl = gtk4::Label::new(Some(&pkg.name));
        name_lbl.add_css_class("nd-row-title");
        name_lbl.add_css_class("nd-user-content");
        name_lbl.set_halign(gtk4::Align::Start);
        configure_ellipsize(&name_lbl, 34);

        let ver_lbl = gtk4::Label::new(Some(&pkg.version));
        ver_lbl.add_css_class("nd-caption");
        ver_lbl.add_css_class("nd-tabular");
        ver_lbl.add_css_class("nd-user-content");
        ver_lbl.set_halign(gtk4::Align::Start);
        configure_ellipsize(&ver_lbl, 22);

        head_line.append(&name_lbl);
        head_line.append(&ver_lbl);
        col.append(&head_line);

        if !pkg.description.is_empty() {
            let desc_lbl = gtk4::Label::new(Some(&pkg.description));
            desc_lbl.add_css_class("nd-caption");
            desc_lbl.add_css_class("nd-user-content");
            desc_lbl.set_halign(gtk4::Align::Start);
            configure_ellipsize(&desc_lbl, 66);
            col.append(&desc_lbl);
        }

        let tip = if pkg.description.is_empty() {
            format!("{} {}", pkg.name, pkg.version)
        } else {
            format!("{} {}\n{}", pkg.name, pkg.version, pkg.description)
        };
        col.set_tooltip_text(Some(&tip));
        row.append(&col);

        let origin_badge = if pkg.foreign {
            let b = gtk4::Label::new(Some(tr(locale, "外部 / AUR", "Foreign / AUR")));
            b.add_css_class("nd-badge");
            b.add_css_class("nd-badge-accent");
            b
        } else if pkg.orphan {
            let b = gtk4::Label::new(Some(tr(locale, "孤立", "Orphan")));
            b.add_css_class("nd-badge");
            b.add_css_class("nd-badge-warn");
            b
        } else if pkg.explicit {
            let b = gtk4::Label::new(Some(tr(locale, "显式", "Explicit")));
            b.add_css_class("nd-badge");
            b.add_css_class("nd-badge-ok");
            b
        } else {
            let b = gtk4::Label::new(Some(tr(locale, "依赖", "Dep")));
            b.add_css_class("nd-badge");
            b
        };
        row.append(&origin_badge);

        if pkg.installed_size_bytes > 0 {
            let sz_txt = format_bytes_compact(pkg.installed_size_bytes);
            let sz_badge = gtk4::Label::new(Some(&sz_txt));
            sz_badge.add_css_class("nd-badge");
            sz_badge.add_css_class("nd-tabular");
            row.append(&sz_badge);
        }

        let protected = is_protected_core_package(&pkg.name);
        let uninstall_btn = make_pill_button(tr(locale, "卸载", "Uninstall"), false);
        if rt.read_only_mode {
            uninstall_btn.set_sensitive(false);
            uninstall_btn.set_tooltip_text(Some(tr(locale, "只读预览模式", "Read-only preview")));
        } else if protected {
            uninstall_btn.set_sensitive(false);
            uninstall_btn.set_tooltip_text(Some(tr(
                locale,
                "核心系统软件包已受保护，不可在此卸载。",
                "Protected core system package cannot be uninstalled here.",
            )));
        } else {
            uninstall_btn.set_tooltip_text(Some(tr(
                locale,
                "在交互式终端中安全卸载此软件包",
                "Safely remove this package in an interactive terminal via pacman -Rn",
            )));
        }

        let pkg_owned = pkg.name.clone();
        let rt_c = rt.clone();
        let coord_c = coord.clone();
        let shared_c = shared.clone();
        let hooks_c = hooks.clone();
        uninstall_btn.connect_clicked(move |btn| {
            if rt_c.read_only_mode {
                return;
            }
            if is_protected_core_package(&pkg_owned) {
                coord_c.toast(tr(
                    locale,
                    "核心系统软件包已受保护，禁止在此卸载。",
                    "Protected core system package cannot be uninstalled here.",
                ));
                return;
            }
            let heading = match locale {
                UiLocale::ZhCn => format!("在终端安全卸载 {}？", pkg_owned),
                UiLocale::EnUs => format!("Uninstall {} in terminal?", pkg_owned),
            };
            let body = match locale {
                UiLocale::ZhCn => format!(
                    "将打开外部终端安全卸载 {}（运行 sudo pacman -Rn -- {}，不会自动级联删除其他软件依赖），请在终端内核对后输入密码确认。",
                    pkg_owned, pkg_owned
                ),
                UiLocale::EnUs => format!(
                    "Opens an interactive terminal running sudo pacman -Rn -- {} so you can review and confirm removal safely.",
                    pkg_owned
                ),
            };
            let pkg_run = pkg_owned.clone();
            let rt_run = rt_c.clone();
            let coord_run = coord_c.clone();
            let shared_run = shared_c.clone();
            let hooks_run = hooks_c.clone();
            confirm_destructive(
                Some(btn),
                &heading,
                &body,
                tr(locale, "打开终端卸载", "Open Terminal"),
                move || {
                    spawn_terminal_command_with_refresh(
                        build_terminal_uninstall_command(&[pkg_run.as_str()]),
                        tr(
                            locale,
                            "已启动终端卸载会话，请在终端内确认操作。",
                            "Launched interactive terminal uninstall session.",
                        ),
                        tr(
                            locale,
                            "启动终端卸载失败",
                            "Failed launching terminal uninstaller",
                        ),
                        tr(
                            locale,
                            "未检测到可用终端模拟器或软件包名称非法。",
                            "No supported terminal emulator found or invalid package name.",
                        ),
                        None,
                        &rt_run,
                        &coord_run,
                        &shared_run,
                        &hooks_run,
                        locale,
                    );
                },
            );
        });
        row.append(&uninstall_btn);
        pkgs_list.append(&row);
    }
    container.append(&pkgs_list);
}
