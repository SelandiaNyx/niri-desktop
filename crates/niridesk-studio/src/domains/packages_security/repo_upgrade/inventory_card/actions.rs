//! Signal wiring for `"pkg-inventory"` interactive actions: orphan cleanup, cache cleanup,
//! and read-only `checkupdates` refresh.
//!
//! - **Owns**: `wire_orphan_cleanup`, `wire_cache_cleanup`, and `wire_check_updates`.
//! - **Does NOT own**: card layout (`mod.rs`), section population (`sections.rs`), or terminal
//!   execution internals (`packages_security::shared`).
//! - **Safety & non-blocking invariants**:
//!   - Confirmation dialogs render sanitized display previews only; raw package names are passed
//!     verbatim to `build_terminal_orphan_cleanup_command` so invalid identifiers fail closed.
//!   - Terminal argv builders perform blocking `$PATH` scans and therefore run inside
//!     `tokio::task::spawn_blocking` via `DomainCoordinator::spawn_scoped`.
//!   - Async closures hold `glib::WeakRef` handles only and discard stale `checkupdates` reports
//!     when `RefreshGuardState::finish_check` indicates a newer refresh superseded them.

use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    SystemOpsError, build_terminal_cache_clean_command, build_terminal_orphan_cleanup_command,
    probe_arch_packages,
};

use super::helpers::{
    MAX_ORPHAN_NAME_DISPLAY_CHARS, MAX_ORPHAN_PREVIEW_ITEMS, RefreshGuardState,
    WeakInventoryWidgets, format_orphan_preview, sanitize_aur_helper_display,
};
use super::sections::{
    populate_optional_tools, populate_pending_updates_expander, populate_pkg_summary_grid,
};
use super::super::super::shared::{
    AppControlShared, DomainSyncHooks, format_aur_badge_text, format_hero_pkg_badge,
    spawn_terminal_command_with_refresh,
};
use crate::domains::{DomainCoordinator, confirm_destructive};
use crate::runtime::StudioRuntime;

pub(super) fn wire_orphan_cleanup(
    btn_clean_orphans: &gtk4::Button,
    pkg_cmd_lbl: &gtk4::Label,
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    shared: &AppControlShared,
    hooks: &DomainSyncHooks,
    loc: UiLocale,
) {
    let rt_c = runtime.clone();
    let shared_c = shared.clone();
    let hooks_c = hooks.clone();
    let orphans_ref = Rc::clone(&shared.orphan_pkgs);
    let cmd_w = pkg_cmd_lbl.downgrade();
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
        // Display text is sanitized against Bidi/control spoofing; raw `orphans` stay intact for
        // `build_terminal_orphan_cleanup_command` so invalid identifiers fail closed.
        let preview =
            format_orphan_preview(&orphans, MAX_ORPHAN_PREVIEW_ITEMS, MAX_ORPHAN_NAME_DISPLAY_CHARS);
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
        let cmd_run_w = cmd_w.clone();
        let coord_run = coord_c.clone();
        confirm_destructive(
            Some(btn),
            &heading,
            &body,
            tr(loc, "打开终端清理", "Open Terminal"),
            move || {
                if rt_run.read_only_mode {
                    return;
                }
                let rt_done = rt_run.clone();
                let shared_done = shared_run.clone();
                let hooks_done = hooks_run.clone();
                let coord_done = coord_run.clone();
                let cmd_done_w = cmd_run_w.clone();
                coord_run.spawn_scoped(
                    &rt_run,
                    async move {
                        tokio::task::spawn_blocking(move || {
                            build_terminal_orphan_cleanup_command(&orphans)
                        })
                        .await
                        .unwrap_or_else(|e| Err(SystemOpsError::CommandFailed(e.to_string())))
                    },
                    move |argv_res| {
                        let cmd_lbl = cmd_done_w.upgrade();
                        spawn_terminal_command_with_refresh(
                            argv_res,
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
                            cmd_lbl.as_ref(),
                            &rt_done,
                            &coord_done,
                            &shared_done,
                            &hooks_done,
                            loc,
                        );
                    },
                );
            },
        );
    });
}

pub(super) fn wire_cache_cleanup(
    btn_clean_cache: &gtk4::Button,
    pkg_cmd_lbl: &gtk4::Label,
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    shared: &AppControlShared,
    hooks: &DomainSyncHooks,
    loc: UiLocale,
) {
    let rt_c = runtime.clone();
    let shared_c = shared.clone();
    let hooks_c = hooks.clone();
    let cmd_w = pkg_cmd_lbl.downgrade();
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
        let cmd_run_w = cmd_w.clone();
        let coord_run = coord_c.clone();
        confirm_destructive(
            Some(btn),
            heading,
            body,
            tr(loc, "打开终端清理", "Open Terminal"),
            move || {
                if rt_run.read_only_mode {
                    return;
                }
                let rt_done = rt_run.clone();
                let shared_done = shared_run.clone();
                let hooks_done = hooks_run.clone();
                let coord_done = coord_run.clone();
                let cmd_done_w = cmd_run_w.clone();
                coord_run.spawn_scoped(
                    &rt_run,
                    async move {
                        tokio::task::spawn_blocking(build_terminal_cache_clean_command)
                            .await
                            .unwrap_or_else(|e| Err(SystemOpsError::CommandFailed(e.to_string())))
                    },
                    move |argv_res| {
                        let cmd_lbl = cmd_done_w.upgrade();
                        spawn_terminal_command_with_refresh(
                            argv_res,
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
                            cmd_lbl.as_ref(),
                            &rt_done,
                            &coord_done,
                            &shared_done,
                            &hooks_done,
                            loc,
                        );
                    },
                );
            },
        );
    });
}

// Single internal call site (`inventory_card::mod`); wires 8 distinct widget/guard/runtime/hook handles into the check button.
#[allow(clippy::too_many_arguments)]
pub(super) fn wire_check_updates(
    check_upd_btn: &gtk4::Button,
    widgets: WeakInventoryWidgets,
    guard: RefreshGuardState,
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    shared: &AppControlShared,
    hooks: &DomainSyncHooks,
    loc: UiLocale,
) {
    let rt = runtime.clone();
    let shared_c = shared.clone();
    let hooks_c = hooks.clone();
    let coord_c = coord.clone();

    check_upd_btn.connect_clicked(move |btn| {
        let Some(my_gen) = guard.try_begin_check() else {
            return;
        };
        btn.set_sensitive(false);
        if let Some(cmd_lbl) = widgets.cmd_lbl.upgrade() {
            cmd_lbl.set_text(tr(
                loc,
                "正在通过 checkupdates 只读查询仓库更新…",
                "Querying checkupdates...",
            ));
        }

        let widgets_done = widgets.clone();
        let guard_done = guard.clone();
        let shared_done = shared_c.clone();
        let hooks_done = hooks_c.clone();
        let rt_done = rt.clone();
        let coord_done = coord_c.clone();

        coord_c.spawn_scoped(&rt, probe_arch_packages(true), move |rep| {
            let is_current = guard_done.finish_check(my_gen);
            if let Some(b) = widgets_done.check_upd_btn.upgrade() {
                b.set_sensitive(true);
            }
            if !is_current {
                return;
            }

            *shared_done.aur_helper.borrow_mut() = rep.aur_helper.clone();
            if let Some(aur_done) = widgets_done.aur_badge.upgrade() {
                let aur_disp = sanitize_aur_helper_display(rep.aur_helper.as_deref());
                aur_done.set_text(&format_aur_badge_text(aur_disp.as_deref(), loc));
            }
            hooks_done
                .hero_badge
                .set_text(&format_hero_pkg_badge(rep.installed_count, loc));
            if let Some(grid_done) = widgets_done.sum_grid.upgrade() {
                populate_pkg_summary_grid(&grid_done, &rep, loc);
            }
            if let Some(exp_done) = widgets_done.upd_expander.upgrade() {
                populate_pending_updates_expander(&exp_done, &rep.pending_repo_updates, loc);
            }
            if let Some(orphans_btn_done) = widgets_done.clean_orphans_btn.upgrade() {
                orphans_btn_done.set_visible(!rep.orphan_packages.is_empty());
            }
            *shared_done.orphan_pkgs.borrow_mut() = rep.orphan_packages.clone();
            if let (Some(t_done), Some(cmd_done)) =
                (widgets_done.tools_box.upgrade(), widgets_done.cmd_lbl.upgrade())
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
            if let Some(cmd_done) = widgets_done.cmd_lbl.upgrade() {
                cmd_done.set_text(&msg);
            }
            coord_done.toast(&msg);
        });
    });
}
