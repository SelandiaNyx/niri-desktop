//! Card `"pkg-inventory"`: Installed package summary grid, pending updates expander,
//! orphan/cache cleanup triggers, and optional tools status matrix.

use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    ArchPackageReport, build_terminal_cache_clean_command, build_terminal_install_command,
    build_terminal_orphan_cleanup_command, probe_arch_packages,
};

use super::super::shared::{
    AppControlShared, DomainSyncHooks, format_aur_badge_text, format_hero_pkg_badge,
    spawn_terminal_command_with_refresh,
};
use super::mirrorlist_card::build_mirrorlist_card;
use crate::domains::{
    DesktopAppIndex, DomainCoordinator, app_icon_widget, build_list, build_section_card,
    clear_box_children, confirm_destructive, make_pill_button, set_pointer,
};
use crate::i18n_helpers::format_bytes_compact;
use crate::runtime::{StudioInitialData, StudioRuntime};

pub(in crate::domains::packages_security) fn build_inventory_card(
    runtime: &StudioRuntime,
    initial: &StudioInitialData,
    coord: &DomainCoordinator,
    shared: &AppControlShared,
    hooks: &DomainSyncHooks,
    loc: UiLocale,
) -> gtk4::Box {
    let (pkg_card, pkg_actions, pkg_body) = build_section_card(
        tr(loc, "软件包统计与安全维护", "Arch Package Summary & Maintenance"),
        Some(tr(
            loc,
            "只读统计系统已安装包与缓存占用；孤立包与缓存清理在交互式终端内安全执行。",
            "Read-only pacman statistics and safe interactive terminal maintenance (never runs silent sudo or partial upgrades).",
        )),
    );

    let aur_txt = format_aur_badge_text(initial.arch_packages.aur_helper.as_deref(), loc);
    let aur_badge = gtk4::Label::new(Some(&aur_txt));
    aur_badge.add_css_class("nd-badge");
    aur_badge.add_css_class("nd-badge-accent");

    let check_upd_btn = gtk4::Button::with_label(tr(loc, "检查可用更新", "Check Updates"));
    check_upd_btn.add_css_class("nd-pill-btn");
    set_pointer(&check_upd_btn);

    pkg_actions.append(&aur_badge);
    pkg_actions.append(&check_upd_btn);

    let pkg_summary_grid = build_pkg_summary_grid(&initial.arch_packages, loc);
    pkg_body.append(&pkg_summary_grid);

    let pkg_maint_bar = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let pkg_maint_lbl = gtk4::Label::new(Some(tr(
        loc,
        "日常清理维护：",
        "Package Maintenance:",
    )));
    pkg_maint_lbl.add_css_class("nd-caption");
    pkg_maint_lbl.set_halign(gtk4::Align::Start);
    pkg_maint_lbl.set_hexpand(true);

    let btn_clean_orphans = make_pill_button(tr(loc, "清理孤立依赖", "Clean Orphans"), false);
    btn_clean_orphans.set_visible(!initial.arch_packages.orphan_packages.is_empty());
    let btn_clean_cache = make_pill_button(tr(loc, "清理软件缓存", "Clean Cache"), false);

    if runtime.read_only_mode {
        btn_clean_orphans.set_sensitive(false);
        btn_clean_orphans.set_tooltip_text(Some(tr(loc, "只读预览模式", "Read-only preview")));
        btn_clean_cache.set_sensitive(false);
        btn_clean_cache.set_tooltip_text(Some(tr(loc, "只读预览模式", "Read-only preview")));
    } else {
        btn_clean_orphans.set_tooltip_text(Some(tr(
            loc,
            "在交互式终端中安全移除不再被依赖的孤立软件包",
            "Safely remove unrequired orphan packages in an interactive terminal",
        )));
        btn_clean_cache.set_tooltip_text(Some(tr(
            loc,
            "在交互式终端中安全清理冗余 pacman 软件包缓存",
            "Safely prune old pacman package cache tarballs in an interactive terminal",
        )));
    }

    pkg_maint_bar.append(&pkg_maint_lbl);
    pkg_maint_bar.append(&btn_clean_orphans);
    pkg_maint_bar.append(&btn_clean_cache);
    pkg_body.append(&pkg_maint_bar);

    let upd_expander = gtk4::Expander::builder()
        .expanded(false)
        .visible(false)
        .build();
    populate_pending_updates_expander(&upd_expander, &initial.arch_packages.pending_repo_updates, loc);
    pkg_body.append(&upd_expander);

    let tools_box = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    let pkg_cmd_lbl = gtk4::Label::new(Some(tr(
        loc,
        "所有安装、卸载与维护命令均在用户终端窗口中透明执行，严格遵循完整系统同步与安全卸载规范。",
        "All package installs, removals, and maintenance tasks open interactively in your terminal emulator.",
    )));
    pkg_cmd_lbl.add_css_class("nd-caption");
    pkg_cmd_lbl.set_halign(gtk4::Align::Start);
    pkg_cmd_lbl.set_wrap(true);
    pkg_cmd_lbl.set_xalign(0.0);

    {
        let idx = shared.app_index.borrow();
        populate_optional_tools(
            &tools_box,
            &initial.arch_packages,
            &idx,
            runtime,
            &pkg_cmd_lbl,
            coord,
            shared,
            hooks,
            loc,
        );
    }

    pkg_body.append(&tools_box);
    pkg_body.append(&pkg_cmd_lbl);

    // Register cross-card sync hook so Store/Repo actions keep Summary & Tools up to date.
    {
        let rt_c = runtime.clone();
        let coord_c = coord.clone();
        let shared_c = shared.clone();
        let hooks_c = hooks.clone();
        let sum_grid = pkg_summary_grid.downgrade();
        let t_box = tools_box.downgrade();
        let cmd_c = pkg_cmd_lbl.downgrade();
        let orphans_btn = btn_clean_orphans.downgrade();
        let aur_b = aur_badge.downgrade();
        let exp_w = upd_expander.downgrade();

        *hooks.refresh_inventory_ui.borrow_mut() =
            Some(Rc::new(move |rep: ArchPackageReport, clear_pending: bool| {
                if let Some(ab) = aur_b.upgrade() {
                    ab.set_text(&format_aur_badge_text(rep.aur_helper.as_deref(), loc));
                }
                if let Some(sg) = sum_grid.upgrade() {
                    populate_pkg_summary_grid(&sg, &rep, loc);
                }
                if let Some(exp) = exp_w.upgrade()
                    && (clear_pending || !rep.pending_repo_updates.is_empty())
                {
                    populate_pending_updates_expander(&exp, &rep.pending_repo_updates, loc);
                }
                if let Some(ob) = orphans_btn.upgrade() {
                    ob.set_visible(!rep.orphan_packages.is_empty());
                }
                if let (Some(tb), Some(cmd)) = (t_box.upgrade(), cmd_c.upgrade()) {
                    let idx = shared_c.app_index.borrow();
                    populate_optional_tools(
                        &tb,
                        &rep,
                        &idx,
                        &rt_c,
                        &cmd,
                        &coord_c,
                        &shared_c,
                        &hooks_c,
                        loc,
                    );
                }
            }));
    }
    {
        let hook_slot = Rc::clone(&hooks.refresh_inventory_ui);
        pkg_card.connect_destroy(move |_| {
            hook_slot.borrow_mut().take();
        });
    }

    // Wire orphan cleanup
    {
        let rt_c = runtime.clone();
        let shared_c = shared.clone();
        let hooks_c = hooks.clone();
        let orphans_ref = Rc::clone(&shared.orphan_pkgs);
        let cmd_c = pkg_cmd_lbl.clone();
        let coord_c = coord.clone();
        btn_clean_orphans.connect_clicked(move |btn| {
            if rt_c.read_only_mode {
                return;
            }
            let orphans = orphans_ref.borrow().clone();
            if orphans.is_empty() {
                coord_c.toast(tr(
                    loc,
                    "当前系统没有可清理的孤立依赖包。",
                    "No orphan packages detected.",
                ));
                return;
            }
            let preview_items: Vec<&str> = orphans.iter().take(12).map(String::as_str).collect();
            let mut preview = preview_items.join(", ");
            if orphans.len() > 12 {
                preview.push_str(&format!(" … (+{})", orphans.len() - 12));
            }
            let heading = match loc {
                UiLocale::ZhCn => format!("在终端清理 {} 个孤立依赖包？", orphans.len()),
                UiLocale::EnUs => format!("Clean {} orphan packages in terminal?", orphans.len()),
            };
            let body = match loc {
                UiLocale::ZhCn => format!(
                    "将打开外部终端运行 sudo pacman -Rn -- 安全卸载以下不再被依赖的孤立软件包（不会自动级联删除其他软件）：\n{preview}"
                ),
                UiLocale::EnUs => format!(
                    "Opens an interactive terminal running sudo pacman -Rn -- to remove these unrequired orphan packages:\n{preview}"
                ),
            };
            let rt_run = rt_c.clone();
            let shared_run = shared_c.clone();
            let hooks_run = hooks_c.clone();
            let cmd_run = cmd_c.clone();
            let coord_run = coord_c.clone();
            confirm_destructive(
                Some(btn),
                &heading,
                &body,
                tr(loc, "打开终端清理", "Open Terminal"),
                move || {
                    spawn_terminal_command_with_refresh(
                        build_terminal_orphan_cleanup_command(&orphans),
                        tr(
                            loc,
                            "已启动终端清理孤立依赖会话，请在终端内确认操作。",
                            "Launched interactive terminal orphan cleanup session.",
                        ),
                        tr(loc, "启动终端清理失败", "Failed launching orphan cleanup terminal"),
                        tr(
                            loc,
                            "未检测到可用终端模拟器或软件包名称非法。",
                            "No supported terminal emulator found or invalid package identifier.",
                        ),
                        Some(&cmd_run),
                        &rt_run,
                        &coord_run,
                        &shared_run,
                        &hooks_run,
                        loc,
                    );
                },
            );
        });
    }

    // Wire cache cleanup
    {
        let rt_c = runtime.clone();
        let shared_c = shared.clone();
        let hooks_c = hooks.clone();
        let cmd_c = pkg_cmd_lbl.clone();
        let coord_c = coord.clone();
        btn_clean_cache.connect_clicked(move |btn| {
            if rt_c.read_only_mode {
                return;
            }
            let heading = tr(loc, "在终端清理软件包缓存？", "Clean package cache in terminal?");
            let body = tr(
                loc,
                "将打开外部终端安全清理冗余 pacman 缓存文件（优先执行 paccache -rk2 保留最近两个版本，未安装时回退 pacman -Sc），请在终端内确认。",
                "Opens an interactive terminal to safely prune old cached package tarballs (runs paccache -rk2 when installed, else pacman -Sc).",
            );
            let rt_run = rt_c.clone();
            let shared_run = shared_c.clone();
            let hooks_run = hooks_c.clone();
            let cmd_run = cmd_c.clone();
            let coord_run = coord_c.clone();
            confirm_destructive(
                Some(btn),
                heading,
                body,
                tr(loc, "打开终端清理", "Open Terminal"),
                move || {
                    spawn_terminal_command_with_refresh(
                        build_terminal_cache_clean_command(),
                        tr(
                            loc,
                            "已启动终端缓存清理会话，请在终端内确认操作。",
                            "Launched interactive terminal package cache cleanup session.",
                        ),
                        tr(loc, "启动缓存清理终端失败", "Failed launching cache cleanup terminal"),
                        tr(
                            loc,
                            "未检测到可用终端模拟器来执行缓存清理。",
                            "No supported terminal emulator found to clean cache.",
                        ),
                        Some(&cmd_run),
                        &rt_run,
                        &coord_run,
                        &shared_run,
                        &hooks_run,
                        loc,
                    );
                },
            );
        });
    }

    // Wire Check Updates button (syncs inventory + shared installed/orphans/aur_helper + store/repo/browser!)
    {
        let rt = runtime.clone();
        let sum_grid = pkg_summary_grid;
        let exp_upd = upd_expander;
        let t_box = tools_box;
        let cmd_lbl = pkg_cmd_lbl;
        let clean_orphans_w = btn_clean_orphans;
        let aur_b = aur_badge;
        let shared_c = shared.clone();
        let hooks_c = hooks.clone();
        let coord_c = coord.clone();

        check_upd_btn.connect_clicked(move |btn| {
            btn.set_sensitive(false);
            cmd_lbl.set_text(tr(
                loc,
                "正在通过 checkupdates 只读查询仓库更新…",
                "Querying checkupdates...",
            ));
            let btn_done = btn.downgrade();
            let grid_done = sum_grid.clone();
            let exp_done = exp_upd.clone();
            let t_done = t_box.clone();
            let cmd_done = cmd_lbl.clone();
            let orphans_btn_done = clean_orphans_w.clone();
            let aur_done = aur_b.clone();
            let shared_done = shared_c.clone();
            let hooks_done = hooks_c.clone();
            let rt_done = rt.clone();
            let coord_done = coord_c.clone();
            coord_c.spawn_scoped(&rt, probe_arch_packages(true), move |rep| {
                if let Some(b) = btn_done.upgrade() {
                    b.set_sensitive(true);
                }
                *shared_done.aur_helper.borrow_mut() = rep.aur_helper.clone();
                aur_done.set_text(&format_aur_badge_text(rep.aur_helper.as_deref(), loc));
                hooks_done
                    .hero_badge
                    .set_text(&format_hero_pkg_badge(rep.installed_count, loc));
                populate_pkg_summary_grid(&grid_done, &rep, loc);
                populate_pending_updates_expander(&exp_done, &rep.pending_repo_updates, loc);
                orphans_btn_done.set_visible(!rep.orphan_packages.is_empty());
                *shared_done.orphan_pkgs.borrow_mut() = rep.orphan_packages.clone();
                {
                    let idx = shared_done.app_index.borrow();
                    populate_optional_tools(
                        &t_done,
                        &rep,
                        &idx,
                        &rt_done,
                        &cmd_done,
                        &coord_done,
                        &shared_done,
                        &hooks_done,
                        loc,
                    );
                }
                *shared_done.installed_pkgs.borrow_mut() = rep.installed_packages;
                hooks_done.trigger_store();
                hooks_done.trigger_repo();
                hooks_done.trigger_browser();

                let msg = match loc {
                    UiLocale::ZhCn => format!(
                        "查询完成：当前共有 {} 个待更新软件包。",
                        rep.pending_repo_updates.len()
                    ),
                    UiLocale::EnUs => format!(
                        "Check complete: {} pending package updates.",
                        rep.pending_repo_updates.len()
                    ),
                };
                cmd_done.set_text(&msg);
                coord_done.toast(&msg);
            });
        });
    }

    let mirrorlist_card = build_mirrorlist_card(runtime, coord, loc);
    coord.register_card_alongside("pkg-mirrorlist", "pkg-repo-search", &mirrorlist_card);

    let wrapper = gtk4::Box::new(gtk4::Orientation::Vertical, 14);
    wrapper.set_hexpand(true);
    wrapper.append(&pkg_card);
    wrapper.append(&mirrorlist_card);
    wrapper
}


fn build_pkg_summary_grid(rep: &ArchPackageReport, locale: UiLocale) -> gtk4::Grid {
    let grid = gtk4::Grid::builder()
        .column_spacing(8)
        .row_spacing(8)
        .column_homogeneous(true)
        .hexpand(true)
        .build();
    populate_pkg_summary_grid(&grid, rep, locale);
    grid
}

fn populate_pkg_summary_grid(grid: &gtk4::Grid, rep: &ArchPackageReport, locale: UiLocale) {
    while let Some(c) = grid.first_child() {
        grid.remove(&c);
    }
    let cache_sz = format_bytes_compact(rep.pacman_cache_bytes);
    let cells = [
        (
            tr(locale, "已安装软件包", "Installed"),
            rep.installed_count.to_string(),
            tr(
                locale,
                "当前系统通过 pacman/AUR 安装的软件包总数",
                "Total installed Arch packages reported by pacman",
            ),
        ),
        (
            tr(locale, "孤立依赖包", "Orphans"),
            rep.orphan_packages.len().to_string(),
            tr(
                locale,
                "不再被任何显式安装包依赖的可清理包数量",
                "Unrequired dependency packages removable cleanly",
            ),
        ),
        (
            tr(locale, "pacman 缓存", "Package Cache"),
            cache_sz,
            tr(
                locale,
                "/var/cache/pacman/pkg 占用磁盘空间",
                "Disk space occupied by /var/cache/pacman/pkg",
            ),
        ),
        (
            tr(locale, "可用更新", "Pending Updates"),
            rep.pending_repo_updates.len().to_string(),
            tr(
                locale,
                "只读 checkupdates 检测到的待同步仓库更新",
                "Pending repository updates detected via read-only checkupdates",
            ),
        ),
    ];
    for (col_idx, (title, value, tip)) in cells.into_iter().enumerate() {
        let cell = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
        cell.add_css_class("nd-tile");
        cell.set_tooltip_text(Some(tip));
        let cap = gtk4::Label::new(Some(title));
        cap.add_css_class("nd-caption");
        cap.set_halign(gtk4::Align::Start);
        let val = gtk4::Label::new(Some(&value));
        val.add_css_class("nd-metric-sm");
        val.set_halign(gtk4::Align::Start);
        cell.append(&cap);
        cell.append(&val);
        grid.attach(&cell, col_idx as i32, 0, 1, 1);
    }
}

fn populate_pending_updates_expander(
    exp: &gtk4::Expander,
    updates: &[String],
    locale: UiLocale,
) {
    if updates.is_empty() {
        exp.set_visible(false);
        exp.set_child(gtk4::Widget::NONE);
        return;
    }
    let title = match locale {
        UiLocale::ZhCn => format!("查看 {} 个待更新软件包列表", updates.len()),
        UiLocale::EnUs => format!("View {} pending package updates", updates.len()),
    };
    exp.set_label(Some(&title));
    let shown: Vec<&str> = updates.iter().take(60).map(String::as_str).collect();
    let mut text = shown.join("\n");
    if updates.len() > 60 {
        let extra = updates.len() - 60;
        text.push_str(&format!("\n... (+{extra})"));
    }
    let lbl = gtk4::Label::new(Some(&text));
    lbl.add_css_class("nd-caption");
    lbl.add_css_class("nd-tabular");
    lbl.add_css_class("nd-user-content");
    lbl.set_halign(gtk4::Align::Start);
    lbl.set_xalign(0.0);
    lbl.set_selectable(true);

    let scroller = gtk4::ScrolledWindow::builder()
        .hscrollbar_policy(gtk4::PolicyType::Never)
        .vscrollbar_policy(gtk4::PolicyType::Automatic)
        .min_content_height(96)
        .max_content_height(140)
        .propagate_natural_height(true)
        .hexpand(true)
        .child(&lbl)
        .build();
    scroller.add_css_class("nd-inset");
    exp.set_child(Some(&scroller));
    exp.set_visible(true);
}

#[allow(clippy::too_many_arguments)]
fn populate_optional_tools(
    container: &gtk4::Box,
    rep: &ArchPackageReport,
    app_index: &DesktopAppIndex,
    rt: &StudioRuntime,
    cmd_lbl: &gtk4::Label,
    coord: &DomainCoordinator,
    shared: &AppControlShared,
    hooks: &DomainSyncHooks,
    locale: UiLocale,
) {
    clear_box_children(container);
    let has_aur_helper = shared.aur_helper.borrow().is_some();

    let tools_list = build_list();
    for tool in &rep.optional_tools {
        let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
        row.add_css_class("nd-row");
        row.add_css_class("compact");

        let resolved_icon = app_index.resolve_icon_for_package(&tool.package_name);
        let icon_w = app_icon_widget(Some(&resolved_icon), "package-x-generic-symbolic", 22);
        row.append(&icon_w);

        let col = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
        col.set_hexpand(true);

        let title = gtk4::Label::new(Some(tool.label(locale.is_zh())));
        title.add_css_class("nd-row-title");
        title.set_halign(gtk4::Align::Start);

        let sub = gtk4::Label::new(Some(&tool.package_name));
        sub.add_css_class("nd-caption");
        sub.add_css_class("nd-user-content");
        sub.set_halign(gtk4::Align::Start);

        col.append(&title);
        col.append(&sub);
        row.append(&col);

        let state_badge = gtk4::Label::new(Some(if tool.installed {
            tr(locale, "已安装", "Installed")
        } else if tool.is_aur {
            "AUR"
        } else {
            "pacman"
        }));
        state_badge.add_css_class("nd-badge");
        if tool.installed {
            state_badge.add_css_class("nd-badge-ok");
        }
        row.append(&state_badge);

        if !tool.installed {
            let needs_helper = tool.is_aur && !has_aur_helper;
            let install_btn = gtk4::Button::with_label(if needs_helper {
                tr(locale, "需 AUR 助手", "Needs AUR Helper")
            } else {
                tr(locale, "终端安装", "Install in Terminal")
            });
            install_btn.add_css_class(if needs_helper {
                "nd-pill-btn"
            } else {
                "nd-action-primary"
            });
            if rt.read_only_mode {
                install_btn.set_sensitive(false);
                install_btn.set_tooltip_text(Some(tr(locale, "只读预览模式", "Read-only preview")));
            } else if needs_helper {
                install_btn.set_sensitive(false);
                install_btn.set_tooltip_text(Some(tr(
                    locale,
                    "未检测到 paru 或 yay，请先安装 AUR 助手后再安装此组件。",
                    "No paru or yay helper detected; install an AUR helper first.",
                )));
            } else {
                install_btn.set_tooltip_text(Some(tr(
                    locale,
                    "在外部终端中交互式确认并安装此组件",
                    "Launch external terminal to confirm and install this package",
                )));
            }
            set_pointer(&install_btn);

            if !needs_helper {
                let pkg_owned = tool.package_name.clone();
                let is_aur = tool.is_aur;
                let rt_c = rt.clone();
                let cmd_c = cmd_lbl.clone();
                let coord_c = coord.clone();
                let shared_c = shared.clone();
                let hooks_c = hooks.clone();

                install_btn.connect_clicked(move |_| {
                    if rt_c.read_only_mode {
                        return;
                    }
                    spawn_terminal_command_with_refresh(
                        build_terminal_install_command(&[pkg_owned.as_str()], is_aur),
                        tr(
                            locale,
                            "已启动终端安装会话，请在终端中确认安装。",
                            "Launched interactive terminal installation session.",
                        ),
                        tr(locale, "启动终端安装失败", "Failed launching terminal installer"),
                        tr(
                            locale,
                            "未检测到可用终端模拟器来执行安装命令。",
                            "No supported terminal emulator found to launch installer.",
                        ),
                        Some(&cmd_c),
                        &rt_c,
                        &coord_c,
                        &shared_c,
                        &hooks_c,
                        locale,
                    );
                });
            }
            row.append(&install_btn);
        }

        tools_list.append(&row);
    }
    container.append(&tools_list);
}

