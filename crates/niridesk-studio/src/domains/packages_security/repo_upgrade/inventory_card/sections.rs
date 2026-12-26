//! Sub-section builders for `"pkg-inventory"`: summary metrics grid, pending updates expander,
//! and optional ecosystem tools matrix.
//!
//! - **Owns**: `build_pkg_summary_grid`, `populate_pkg_summary_grid`,
//!   `populate_pending_updates_expander`, and `populate_optional_tools`.
//! - **Does NOT own**: card shell assembly (`mod.rs`), orphan/cache/update action handlers
//!   (`actions.rs`), or `niridesk-sys` package probing.
//! - **Fault isolation & security**: displayed package names and `checkupdates` lines pass through
//!   `helpers::sanitize_*`, while raw `tool.package_name` is preserved for icon lookup and terminal
//!   install command building (offloaded to `spawn_blocking` via `DomainCoordinator::spawn_scoped`).
//!   Tool install buttons hold `glib::WeakRef<gtk4::Label>` to avoid strong sibling cycles.

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{ArchPackageReport, SystemOpsError, build_terminal_install_command};

use super::helpers::{
    MAX_PENDING_UPDATE_ITEMS, MAX_PENDING_UPDATE_LINE_CHARS, MAX_TOOL_PKG_DISPLAY_CHARS,
    format_pending_updates_text, sanitize_display_text,
};
use super::super::super::shared::{
    AppControlShared, DomainSyncHooks, spawn_terminal_command_with_refresh,
};
use crate::domains::{
    DesktopAppIndex, DomainCoordinator, app_icon_widget, build_list, clear_box_children,
    set_pointer,
};
use crate::i18n_helpers::format_bytes_compact;
use crate::runtime::StudioRuntime;

pub(super) fn build_pkg_summary_grid(rep: &ArchPackageReport, locale: UiLocale) -> gtk4::Grid {
    let grid = gtk4::Grid::builder()
        .column_spacing(8)
        .row_spacing(8)
        .column_homogeneous(true)
        .hexpand(true)
        .build();
    populate_pkg_summary_grid(&grid, rep, locale);
    grid
}

pub(super) fn populate_pkg_summary_grid(
    grid: &gtk4::Grid,
    rep: &ArchPackageReport,
    locale: UiLocale,
) {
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

pub(super) fn populate_pending_updates_expander(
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
    let text = format_pending_updates_text(
        updates,
        MAX_PENDING_UPDATE_ITEMS,
        MAX_PENDING_UPDATE_LINE_CHARS,
    );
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

// 3 internal call sites (`inventory_card::mod`, `inventory_card::actions`); passes 9 distinct report/runtime/hook handles directly.
#[allow(clippy::too_many_arguments)]
pub(super) fn populate_optional_tools(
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

        let display_pkg = sanitize_display_text(&tool.package_name, MAX_TOOL_PKG_DISPLAY_CHARS);
        let sub = gtk4::Label::new(Some(&display_pkg));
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
                // Keep raw `tool.package_name` for `build_terminal_install_command` (never pass
                // display-sanitized strings to pacman/AUR helpers).
                let pkg_owned = tool.package_name.clone();
                let is_aur = tool.is_aur;
                let rt_c = rt.clone();
                let cmd_w = cmd_lbl.downgrade();
                let coord_c = coord.clone();
                let shared_c = shared.clone();
                let hooks_c = hooks.clone();

                install_btn.connect_clicked(move |_| {
                    if rt_c.read_only_mode {
                        return;
                    }
                    let pkg_for_build = pkg_owned.clone();
                    let rt_done = rt_c.clone();
                    let cmd_done_w = cmd_w.clone();
                    let coord_done = coord_c.clone();
                    let shared_done = shared_c.clone();
                    let hooks_done = hooks_c.clone();
                    coord_c.spawn_scoped(
                        &rt_c,
                        async move {
                            tokio::task::spawn_blocking(move || {
                                build_terminal_install_command(&[pkg_for_build.as_str()], is_aur)
                            })
                            .await
                            .unwrap_or_else(|e| Err(SystemOpsError::CommandFailed(e.to_string())))
                        },
                        move |argv_res| {
                            let cmd_opt = cmd_done_w.upgrade();
                            spawn_terminal_command_with_refresh(
                                argv_res,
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
                                cmd_opt.as_ref(),
                                &rt_done,
                                &coord_done,
                                &shared_done,
                                &hooks_done,
                                locale,
                            );
                        },
                    );
                });
            }
            row.append(&install_btn);
        }

        tools_list.append(&row);
    }
    container.append(&tools_list);
}
