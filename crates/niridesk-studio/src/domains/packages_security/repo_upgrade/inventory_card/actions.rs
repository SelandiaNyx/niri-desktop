//! Inventory badge updates and the read-only check for pending updates. Cache and
//! orphan actions belong to package_actions. Stale results cannot overwrite newer scans.

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::probe_arch_packages;

use super::super::super::shared::{
    AppControlShared, DomainSyncHooks, format_aur_badge_text, format_hero_pkg_badge,
};
use super::helpers::{
    MAX_ORPHAN_NAME_DISPLAY_CHARS, MAX_ORPHAN_PREVIEW_ITEMS, RefreshGuardState,
    WeakInventoryWidgets, format_orphan_preview, sanitize_aur_helper_display,
};
use super::sections::{
    populate_optional_tools, populate_pending_updates_expander, populate_pkg_summary_grid,
};
use crate::domains::DomainCoordinator;
use crate::runtime::StudioRuntime;

pub(super) fn update_orphan_button(button: &gtk4::Button, orphans: &[String], loc: UiLocale) {
    button.set_visible(!orphans.is_empty());
    if !orphans.is_empty() {
        let preview = format_orphan_preview(
            orphans,
            MAX_ORPHAN_PREVIEW_ITEMS,
            MAX_ORPHAN_NAME_DISPLAY_CHARS,
        );
        let hint = tr(
            loc,
            "查看并选择不再需要的依赖",
            "Review and select unneeded packages",
        );
        button.set_tooltip_text(Some(&format!("{hint}\n{preview}")));
    }
}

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
            if let Some(badge) = hooks_done.hero_badge.upgrade() {
                badge.set_text(&format_hero_pkg_badge(rep.installed_count, loc));
            }
            if let Some(grid_done) = widgets_done.sum_grid.upgrade() {
                populate_pkg_summary_grid(&grid_done, &rep, loc);
            }
            let msg = show_check_result(&widgets_done, &rep, loc);
            if let Some(orphans_btn_done) = widgets_done.clean_orphans_btn.upgrade() {
                update_orphan_button(&orphans_btn_done, &rep.orphan_packages, loc);
            }
            *shared_done.orphan_pkgs.borrow_mut() = rep.orphan_packages.clone();
            if let Some(t_done) = widgets_done.tools_box.upgrade() {
                let idx = shared_done.app_index.borrow();
                populate_optional_tools(
                    &t_done,
                    &rep,
                    &idx,
                    &rt_done,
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

            coord_done.toast(&msg);
        });
    });
}

pub(super) fn show_check_result(
    widgets: &WeakInventoryWidgets,
    report: &niridesk_sys::ArchPackageReport,
    loc: UiLocale,
) -> String {
    use niridesk_sys::RepositoryUpdateStatus as Status;
    let status = report.update_status;
    let msg = super::helpers::update_feedback(status, report.pending_repo_updates.len(), loc);
    if let Some(label) = widgets.cmd_lbl.upgrade() {
        label.set_text(&msg);
    }
    if let Some(button) = widgets.check_tool.upgrade() {
        button.set_visible(status == Status::ToolMissing);
    }
    if let Some(button) = widgets.fakeroot.upgrade() {
        button.set_visible(status == Status::FakerootMissing);
    }
    if let Some(exp) = widgets.upd_expander.upgrade() {
        populate_pending_updates_expander(&exp, &report.pending_repo_updates, loc);
    }
    msg
}
