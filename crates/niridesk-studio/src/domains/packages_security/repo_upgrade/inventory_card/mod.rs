//! Card `"pkg-inventory"`: Installed package summary grid, pending updates expander,
//! orphan/cache cleanup triggers, and optional tools status matrix.
//!
//! - **Owns**: construction and cross-card sync wiring for `"pkg-inventory"` plus composing the
//!   sibling `"pkg-mirrorlist"` card in the returned vertical wrapper.
//! - **Does NOT own**: `"pkg-mirrorlist"` internals, `niridesk-sys` probe/command builders, or
//!   shared `packages_security::shared` terminal spawning/refresh hooks.
//! - **Fault isolation & lifecycle**: all async callbacks and `hooks.refresh_inventory_ui` hold
//!   only `glib::WeakRef` handles (`WeakInventoryWidgets`), clear the hook slot on `connect_destroy`,
//!   and coordinate `checkupdates` probes via `RefreshGuardState` (busy flag + monotonic generation)
//!   so stale reads never overwrite newer mutations.

mod actions;
mod helpers;
mod sections;

#[cfg(test)]
mod tests;

use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::ArchPackageReport;

use self::actions::{wire_cache_cleanup, wire_check_updates, wire_orphan_cleanup};
use self::helpers::{
    RefreshGuardState, WeakInventoryWidgets, sanitize_aur_helper_display,
};
use self::sections::{
    build_pkg_summary_grid, populate_optional_tools, populate_pending_updates_expander,
    populate_pkg_summary_grid,
};
use super::super::shared::{AppControlShared, DomainSyncHooks, format_aur_badge_text};
use super::mirrorlist_card::build_mirrorlist_card;
use crate::domains::{DomainCoordinator, build_section_card, make_pill_button, set_pointer};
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

    let init_aur_disp = sanitize_aur_helper_display(initial.arch_packages.aur_helper.as_deref());
    let aur_txt = format_aur_badge_text(init_aur_disp.as_deref(), loc);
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
    populate_pending_updates_expander(
        &upd_expander,
        &initial.arch_packages.pending_repo_updates,
        loc,
    );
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

    let guard = RefreshGuardState::new();
    let widgets = WeakInventoryWidgets {
        sum_grid: pkg_summary_grid.downgrade(),
        upd_expander: upd_expander.downgrade(),
        tools_box: tools_box.downgrade(),
        cmd_lbl: pkg_cmd_lbl.downgrade(),
        clean_orphans_btn: btn_clean_orphans.downgrade(),
        aur_badge: aur_badge.downgrade(),
        check_upd_btn: check_upd_btn.downgrade(),
    };

    // Register cross-card sync hook so Store/Repo actions keep Summary & Tools up to date.
    // Bumps `refresh_gen` so an older in-flight `checkupdates` probe cannot overwrite newer state.
    {
        let rt_c = runtime.clone();
        let coord_c = coord.clone();
        let shared_c = shared.clone();
        let hooks_c = hooks.clone();
        let widgets_c = widgets.clone();
        let guard_c = guard.clone();

        *hooks.refresh_inventory_ui.borrow_mut() =
            Some(Rc::new(move |rep: ArchPackageReport, clear_pending: bool| {
                guard_c.bump_gen();
                if let Some(ab) = widgets_c.aur_badge.upgrade() {
                    let aur_disp = sanitize_aur_helper_display(rep.aur_helper.as_deref());
                    ab.set_text(&format_aur_badge_text(aur_disp.as_deref(), loc));
                }
                if let Some(sg) = widgets_c.sum_grid.upgrade() {
                    populate_pkg_summary_grid(&sg, &rep, loc);
                }
                if let Some(exp) = widgets_c.upd_expander.upgrade()
                    && (clear_pending || !rep.pending_repo_updates.is_empty())
                {
                    populate_pending_updates_expander(&exp, &rep.pending_repo_updates, loc);
                }
                if let Some(ob) = widgets_c.clean_orphans_btn.upgrade() {
                    ob.set_visible(!rep.orphan_packages.is_empty());
                }
                if let (Some(tb), Some(cmd)) =
                    (widgets_c.tools_box.upgrade(), widgets_c.cmd_lbl.upgrade())
                {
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

    wire_orphan_cleanup(
        &btn_clean_orphans,
        &pkg_cmd_lbl,
        runtime,
        coord,
        shared,
        hooks,
        loc,
    );
    wire_cache_cleanup(
        &btn_clean_cache,
        &pkg_cmd_lbl,
        runtime,
        coord,
        shared,
        hooks,
        loc,
    );
    wire_check_updates(
        &check_upd_btn,
        widgets,
        guard,
        runtime,
        coord,
        shared,
        hooks,
        loc,
    );

    let mirrorlist_card = build_mirrorlist_card(runtime, coord, loc);
    coord.register_card_alongside("pkg-mirrorlist", "pkg-repo-search", &mirrorlist_card);

    let wrapper = gtk4::Box::new(gtk4::Orientation::Vertical, 14);
    wrapper.set_hexpand(true);
    wrapper.append(&pkg_card);
    wrapper.append(&mirrorlist_card);
    wrapper
}
