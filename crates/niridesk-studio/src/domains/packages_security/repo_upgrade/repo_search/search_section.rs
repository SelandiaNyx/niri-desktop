//! Live Arch official repository & AUR search section inside card `"pkg-repo-search"`.
//!
//! - **Owns**: building the search bar, status label, results scroller, registering
//!   `hooks.refresh_repo_ui`, validating search queries, and driving monotonic-generation
//!   async searches via `search_arch_packages`.
//! - **Does NOT own**: individual result row rendering (`repo_result_row`), the safe
//!   system upgrade strip (`upgrade_strip`), or package mutations (`niridesk-sys`).
//! - **Fault isolation & lifecycle**: all closures and async callbacks store only
//!   `WeakRepoSearchWidgets` (`glib::WeakRef`) to prevent strong GTK reference cycles;
//!   every search launch (and validation reset / card destroy) bumps `SearchGenState` so
//!   late responses never overwrite newer results; raw package names remain untouched in
//!   `last_results` and installed-set matching for `pacman`/AUR/Polkit calls.

use std::cell::RefCell;
use std::collections::HashSet;
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{RepoSearchResult, search_arch_packages};

use super::helpers::{
    MAX_REPO_SEARCH_RESULTS, SearchGenState, WeakRepoSearchWidgets, format_repo_search_error,
    format_repo_search_summary, format_search_query_error, sanitize_aur_helper_display,
    validate_repo_search_query,
};
use super::super::super::shared::{AppControlShared, DomainSyncHooks, format_aur_badge_text};
use super::super::repo_result_row::build_repo_result_row;
use crate::domains::{DomainCoordinator, build_list, clear_box_children, make_pill_button, set_pointer};
use crate::runtime::StudioRuntime;

#[allow(clippy::too_many_arguments)]
pub(super) fn build_search_section(
    repo_body: &gtk4::Box,
    aur_badge: &gtk4::Label,
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    shared: &AppControlShared,
    hooks: &DomainSyncHooks,
    loc: UiLocale,
) -> SearchGenState {
    let sep = gtk4::Separator::new(gtk4::Orientation::Horizontal);
    sep.set_margin_top(2);
    sep.set_margin_bottom(2);
    repo_body.append(&sep);

    let search_hdr = gtk4::Label::new(Some(tr(
        loc,
        "实时软件源与 AUR 检索",
        "Live Arch Repo & AUR Search",
    )));
    search_hdr.add_css_class("nd-group-label");
    search_hdr.set_halign(gtk4::Align::Start);
    repo_body.append(&search_hdr);

    let search_bar = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let repo_search_entry = gtk4::SearchEntry::builder()
        .placeholder_text(tr(
            loc,
            "输入关键词搜索 Arch 官方仓库或 AUR 软件包（如：Zed、Yazi、Steam）…",
            "Search official Arch repos & AUR packages (e.g. firefox, zed)...",
        ))
        .hexpand(true)
        .build();

    let aur_toggle = gtk4::CheckButton::with_label(tr(loc, "包含 AUR", "Include AUR"));
    aur_toggle.set_active(shared.aur_helper.borrow().is_some());
    aur_toggle.set_valign(gtk4::Align::Center);
    set_pointer(&aur_toggle);
    if shared.aur_helper.borrow().is_none() {
        aur_toggle.set_tooltip_text(Some(tr(
            loc,
            "未检测到 paru 或 yay，检索时将自动回退至官方仓库。",
            "No paru or yay helper detected; search falls back cleanly to official repos.",
        )));
    }

    let search_btn = make_pill_button(tr(loc, "搜索软件源", "Search Repos"), true);
    search_bar.append(&repo_search_entry);
    search_bar.append(&aur_toggle);
    search_bar.append(&search_btn);
    repo_body.append(&search_bar);

    let search_status_lbl = gtk4::Label::new(Some(tr(
        loc,
        "输入关键词后点击「搜索软件源」或按 Enter 开始检索（官方包支持一键 Polkit 安装）。",
        "Enter a keyword and click Search Repos (or press Enter); official packages support one-click Polkit install.",
    )));
    search_status_lbl.add_css_class("nd-caption");
    search_status_lbl.set_halign(gtk4::Align::Start);
    search_status_lbl.set_wrap(true);
    search_status_lbl.set_xalign(0.0);
    repo_body.append(&search_status_lbl);

    let results_list_box = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    let results_scroller = gtk4::ScrolledWindow::builder()
        .hscrollbar_policy(gtk4::PolicyType::Never)
        .vscrollbar_policy(gtk4::PolicyType::Automatic)
        .min_content_height(160)
        .max_content_height(380)
        .propagate_natural_height(true)
        .hexpand(true)
        .child(&results_list_box)
        .build();
    repo_body.append(&results_scroller);

    let widgets = WeakRepoSearchWidgets {
        entry: repo_search_entry.downgrade(),
        aur_toggle: aur_toggle.downgrade(),
        search_btn: search_btn.downgrade(),
        status_lbl: search_status_lbl.downgrade(),
        results_list_box: results_list_box.downgrade(),
        aur_badge: aur_badge.downgrade(),
    };
    let search_gen = SearchGenState::new();
    let last_results: Rc<RefCell<Vec<RepoSearchResult>>> = Rc::new(RefCell::new(Vec::new()));

    let render_results = build_render_results(
        widgets.clone(),
        Rc::clone(&last_results),
        runtime,
        coord,
        shared,
        hooks,
        loc,
    );

    *hooks.refresh_repo_ui.borrow_mut() = Some(Rc::clone(&render_results));

    let trigger_search = build_trigger_search(
        widgets,
        search_gen.clone(),
        last_results,
        render_results,
        runtime,
        coord,
        loc,
    );

    {
        let go = Rc::clone(&trigger_search);
        search_btn.connect_clicked(move |_| go());
    }
    {
        let go = Rc::clone(&trigger_search);
        repo_search_entry.connect_activate(move |_| go());
    }

    search_gen
}

fn build_render_results(
    widgets: WeakRepoSearchWidgets,
    res_ref: Rc<RefCell<Vec<RepoSearchResult>>>,
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    shared: &AppControlShared,
    hooks: &DomainSyncHooks,
    loc: UiLocale,
) -> Rc<dyn Fn()> {
    let rt_c = runtime.clone();
    let coord_c = coord.clone();
    let shared_c = shared.clone();
    let hooks_c = hooks.clone();

    Rc::new(move || {
        let helper_opt = shared_c.aur_helper.borrow().clone();
        let helper_disp = sanitize_aur_helper_display(helper_opt.as_deref());
        if let Some(ab) = widgets.aur_badge.upgrade() {
            ab.set_text(&format_aur_badge_text(helper_disp.as_deref(), loc));
        }
        if let Some(at) = widgets.aur_toggle.upgrade() {
            if helper_opt.is_none() {
                at.set_tooltip_text(Some(tr(
                    loc,
                    "未检测到 paru 或 yay，检索时将自动回退至官方仓库。",
                    "No paru or yay helper detected; search falls back cleanly to official repos.",
                )));
            } else {
                at.set_tooltip_text(Some(tr(
                    loc,
                    "同时检索官方仓库与 AUR 社区软件包",
                    "Search official repos and AUR community packages",
                )));
            }
        }
        let Some(list_w) = widgets.results_list_box.upgrade() else {
            return;
        };
        clear_box_children(&list_w);
        let mut results = res_ref.borrow().clone();
        if results.is_empty() {
            return;
        }
        // Refresh live installed status from local pacman DB snapshot using raw package names.
        let installed_names: HashSet<String> = shared_c
            .installed_pkgs
            .borrow()
            .iter()
            .map(|p| p.name.clone())
            .collect();
        if !installed_names.is_empty() {
            for item in &mut results {
                item.installed = installed_names.contains(&item.name);
            }
        }

        let idx = shared_c.app_index.borrow().clone();
        let has_aur_helper = helper_opt.is_some();

        let res_list = build_list();
        for item in results {
            let row = build_repo_result_row(
                &item,
                &idx,
                has_aur_helper,
                &rt_c,
                &coord_c,
                &shared_c,
                &hooks_c,
                &res_ref,
                loc,
            );
            res_list.append(&row);
        }
        list_w.append(&res_list);
    })
}

fn build_trigger_search(
    widgets: WeakRepoSearchWidgets,
    search_gen: SearchGenState,
    res_ref: Rc<RefCell<Vec<RepoSearchResult>>>,
    render_fn: Rc<dyn Fn()>,
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    loc: UiLocale,
) -> Rc<dyn Fn()> {
    let rt_c = runtime.clone();
    let coord_c = coord.clone();

    Rc::new(move || {
        let Some(entry_w) = widgets.entry.upgrade() else {
            return;
        };
        let raw_query = entry_w.text();
        let query = match validate_repo_search_query(&raw_query) {
            Ok(q) => q,
            Err(err) => {
                // Invalidate any earlier in-flight search so it cannot overwrite this feedback.
                search_gen.bump();
                if let Some(btn_w) = widgets.search_btn.upgrade() {
                    btn_w.set_sensitive(true);
                }
                if let Some(status_w) = widgets.status_lbl.upgrade() {
                    status_w.remove_css_class("nd-user-content");
                    status_w.set_text(format_search_query_error(err, loc));
                }
                return;
            }
        };

        let req_gen = search_gen.bump();
        let include_aur = widgets
            .aur_toggle
            .upgrade()
            .is_some_and(|w| w.is_active());
        if let Some(btn_w) = widgets.search_btn.upgrade() {
            btn_w.set_sensitive(false);
        }
        if let Some(status_w) = widgets.status_lbl.upgrade() {
            status_w.set_text(tr(
                loc,
                "正在检索 Arch 软件源…",
                "Searching Arch package repositories...",
            ));
        }

        let btn_done = widgets.search_btn.clone();
        let status_done = widgets.status_lbl.clone();
        let res_done = Rc::clone(&res_ref);
        let render_done = Rc::clone(&render_fn);
        let coord_done = coord_c.clone();
        let gen_done = search_gen.clone();

        coord_c.spawn_scoped(
            &rt_c,
            async move { search_arch_packages(&query, include_aur, MAX_REPO_SEARCH_RESULTS).await },
            move |res| {
                // Drop stale responses from superseded queries or destroyed cards.
                if !gen_done.is_current(req_gen) {
                    return;
                }
                if let Some(btn) = btn_done.upgrade() {
                    btn.set_sensitive(true);
                }
                match res {
                    Ok(items) => {
                        let cnt = items.len();
                        // Preserve raw RepoSearchResult entries (incl. raw pkg names) for actions.
                        *res_done.borrow_mut() = items;
                        render_done();
                        if let Some(status) = status_done.upgrade() {
                            status.remove_css_class("nd-user-content");
                            if cnt == 0 {
                                status.set_text(tr(
                                    loc,
                                    "未检索到匹配的软件包，请尝试更换关键词。",
                                    "No matching packages found; try another search term.",
                                ));
                            } else {
                                status.set_text(&format_repo_search_summary(
                                    cnt,
                                    include_aur,
                                    loc,
                                ));
                            }
                        }
                    }
                    Err(err) => {
                        let msg = format_repo_search_error(&err, loc);
                        if let Some(status) = status_done.upgrade() {
                            status.add_css_class("nd-user-content");
                            status.set_text(&msg);
                        }
                        coord_done.toast(&msg);
                    }
                }
            },
        );
    })
}
