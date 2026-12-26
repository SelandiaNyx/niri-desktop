//! Card `"pkg-browser"` shell, segmented tab switcher, debounced search, refresh handler, and
//! view dispatcher for `packages_security::installed_autostart`.

use std::cell::Cell;
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    probe_arch_packages, probe_curated_app_store, scan_autostart_entries_for_locale,
    scan_desktop_apps,
};

use super::super::shared::{
    AppControlShared, BrowserRenderState, DomainSyncHooks,
    PkgBrowserTab, PkgSortMode, connect_debounced_search, format_hero_pkg_badge,
};
use super::autostart_and_pacman::{populate_arch_packages_tab, populate_autostart_tab};
use super::desktop_apps_tab::populate_desktop_apps_tab;
use crate::domains::{
    DesktopAppIndex, DomainCoordinator, build_section_card, clear_box_children,
    make_pill_button, set_pill_active,
};
use crate::runtime::StudioRuntime;

pub(in crate::domains::packages_security) fn build_installed_browser_card(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    shared: &AppControlShared,
    hooks: &DomainSyncHooks,
    loc: UiLocale,
) -> gtk4::Box {
    let (browser_card, browser_actions, browser_body) = build_section_card(
        tr(loc, "统一软件控制与自启管理", "Unified Software, Autostart & Packages"),
        Some(tr(
            loc,
            "集中控制全部桌面应用的开机自启、显卡运行策略、CPU 核心绑定与即时启动，管理登录自启项及 Arch 软件包。",
            "Launch desktop apps, manage login autostart, GPU routing, and CPU affinity per app, and browse all Arch packages.",
        )),
    );

    let browser_count_badge = gtk4::Label::new(None);
    browser_count_badge.add_css_class("nd-badge");
    browser_count_badge.add_css_class("nd-badge-accent");
    browser_count_badge.add_css_class("nd-tabular");

    let browser_refresh_btn = make_pill_button(tr(loc, "刷新列表", "Refresh"), false);
    browser_refresh_btn.set_tooltip_text(Some(tr(
        loc,
        "重新扫描桌面应用、开机自启项与 pacman 本地软件包数据库",
        "Rescan desktop apps, XDG autostart entries, and local pacman package database",
    )));

    browser_actions.append(&browser_count_badge);
    browser_actions.append(&browser_refresh_btn);

    let browser_tab = Rc::new(Cell::new(PkgBrowserTab::DesktopApps));
    let browser_sort = Rc::new(Cell::new(PkgSortMode::Name));
    let browser_show_all = Rc::new(Cell::new(false));

    let browser_search = gtk4::SearchEntry::builder()
        .placeholder_text(tr(
            loc,
            "搜索应用名称、桌面标识、自启项目、软件包名或功能说明…",
            "Search apps, desktop IDs, autostart entries, package names, or descriptions...",
        ))
        .hexpand(true)
        .build();
    browser_body.append(&browser_search);

    let tab_bar = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    let btn_tab_apps = make_pill_button(tr(loc, "桌面应用", "Desktop Apps"), true);
    let btn_tab_autostart = make_pill_button(tr(loc, "开机自启", "Autostart"), false);
    let btn_tab_explicit = make_pill_button(tr(loc, "显式安装", "Explicit"), false);
    let btn_tab_foreign = make_pill_button(tr(loc, "AUR / 外部", "AUR / Foreign"), false);
    let btn_tab_orphans = make_pill_button(tr(loc, "孤立依赖", "Orphans"), false);
    let btn_tab_all = make_pill_button(tr(loc, "全部软件包", "All Packages"), false);
    tab_bar.append(&btn_tab_apps);
    tab_bar.append(&btn_tab_autostart);
    tab_bar.append(&btn_tab_explicit);
    tab_bar.append(&btn_tab_foreign);
    tab_bar.append(&btn_tab_orphans);
    tab_bar.append(&btn_tab_all);
    browser_body.append(&tab_bar);

    let browser_meta_bar = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let browser_summary_lbl = gtk4::Label::new(None);
    browser_summary_lbl.add_css_class("nd-caption");
    browser_summary_lbl.add_css_class("nd-tabular");
    browser_summary_lbl.set_halign(gtk4::Align::Start);
    browser_summary_lbl.set_hexpand(true);

    let btn_sort_name = make_pill_button(tr(loc, "按名称", "By Name"), true);
    let btn_sort_size = make_pill_button(tr(loc, "按体积", "By Size"), false);
    btn_sort_name.set_visible(false);
    btn_sort_size.set_visible(false);

    let btn_browser_expand = make_pill_button(tr(loc, "展开全部", "Show All"), false);
    btn_browser_expand.set_visible(false);

    browser_meta_bar.append(&browser_summary_lbl);
    browser_meta_bar.append(&btn_sort_name);
    browser_meta_bar.append(&btn_sort_size);
    browser_meta_bar.append(&btn_browser_expand);
    browser_body.append(&browser_meta_bar);

    let browser_list_box = gtk4::Box::new(gtk4::Orientation::Vertical, 5);
    let browser_scroller = gtk4::ScrolledWindow::builder()
        .hscrollbar_policy(gtk4::PolicyType::Never)
        .vscrollbar_policy(gtk4::PolicyType::Automatic)
        .min_content_height(360)
        .max_content_height(520)
        .propagate_natural_height(true)
        .hexpand(true)
        .child(&browser_list_box)
        .build();
    browser_body.append(&browser_scroller);

    let render_browser: Rc<dyn Fn()> = {
        let rt = runtime.clone();
        let coord_c = coord.clone();
        let shared_c = shared.clone();
        let hooks_c = hooks.clone();
        let tab_c = Rc::clone(&browser_tab);
        let sort_c = Rc::clone(&browser_sort);
        let show_all_c = Rc::clone(&browser_show_all);
        let search_w = browser_search.downgrade();
        let list_w = browser_list_box.downgrade();
        let badge_w = browser_count_badge.downgrade();
        let sum_w = browser_summary_lbl.downgrade();
        let expand_w = btn_browser_expand.downgrade();
        let sort_n_w = btn_sort_name.downgrade();
        let sort_s_w = btn_sort_size.downgrade();

        Rc::new(move || {
            let (
                Some(search_w),
                Some(list_w),
                Some(badge_w),
                Some(sum_w),
                Some(expand_w),
                Some(sort_n_w),
                Some(sort_s_w),
            ) = (
                search_w.upgrade(),
                list_w.upgrade(),
                badge_w.upgrade(),
                sum_w.upgrade(),
                expand_w.upgrade(),
                sort_n_w.upgrade(),
                sort_s_w.upgrade(),
            )
            else {
                return;
            };
            let active_tab = tab_c.get();
            let is_pkg_tab =
                !matches!(active_tab, PkgBrowserTab::DesktopApps | PkgBrowserTab::Autostart);
            sort_n_w.set_visible(is_pkg_tab);
            sort_s_w.set_visible(is_pkg_tab);

            let q = search_w.text().trim().to_lowercase();
            let state = BrowserRenderState {
                tab: active_tab,
                sort: sort_c.get(),
                query: &q,
                show_all: show_all_c.get(),
            };
            populate_software_browser(
                &list_w,
                &badge_w,
                &sum_w,
                &expand_w,
                &shared_c,
                &hooks_c,
                &state,
                &rt,
                &coord_c,
                loc,
            );
        })
    };

    *hooks.refresh_browser_ui.borrow_mut() = Some(Rc::clone(&render_browser));
    {
        let hook_slot = Rc::clone(&hooks.refresh_browser_ui);
        browser_card.connect_destroy(move |_| {
            hook_slot.borrow_mut().take();
        });
    }
    render_browser();

    {
        let render_fn = Rc::clone(&render_browser);
        let show_all_c = Rc::clone(&browser_show_all);
        connect_debounced_search(&browser_search, 150, move || {
            show_all_c.set(false);
            render_fn();
        });
    }

    let tab_buttons = [
        (PkgBrowserTab::DesktopApps, btn_tab_apps),
        (PkgBrowserTab::Autostart, btn_tab_autostart),
        (PkgBrowserTab::Explicit, btn_tab_explicit),
        (PkgBrowserTab::Foreign, btn_tab_foreign),
        (PkgBrowserTab::Orphans, btn_tab_orphans),
        (PkgBrowserTab::AllPackages, btn_tab_all),
    ];
    let tab_buttons_weak = Rc::new(
        tab_buttons
            .iter()
            .map(|(tb, b)| (*tb, b.downgrade()))
            .collect::<Vec<_>>(),
    );
    for (target_tab, btn) in &tab_buttons {
        let t_tab = *target_tab;
        let tab_c = Rc::clone(&browser_tab);
        let show_all_c = Rc::clone(&browser_show_all);
        let all_btns = Rc::clone(&tab_buttons_weak);
        let render_fn = Rc::clone(&render_browser);
        btn.connect_clicked(move |_| {
            tab_c.set(t_tab);
            show_all_c.set(false);
            for (tb, bw) in all_btns.iter() {
                if let Some(b) = bw.upgrade() {
                    set_pill_active(&b, *tb == t_tab);
                }
            }
            render_fn();
        });
    }

    {
        let sort_c = Rc::clone(&browser_sort);
        let b_name_w = btn_sort_name.downgrade();
        let b_size_w = btn_sort_size.downgrade();
        let render_fn = Rc::clone(&render_browser);
        btn_sort_name.connect_clicked(move |_| {
            sort_c.set(PkgSortMode::Name);
            if let Some(b_name) = b_name_w.upgrade() {
                set_pill_active(&b_name, true);
            }
            if let Some(b_size) = b_size_w.upgrade() {
                set_pill_active(&b_size, false);
            }
            render_fn();
        });
    }
    {
        let sort_c = Rc::clone(&browser_sort);
        let b_name_w = btn_sort_name.downgrade();
        let b_size_w = btn_sort_size.downgrade();
        let render_fn = Rc::clone(&render_browser);
        btn_sort_size.connect_clicked(move |_| {
            sort_c.set(PkgSortMode::Size);
            if let Some(b_name) = b_name_w.upgrade() {
                set_pill_active(&b_name, false);
            }
            if let Some(b_size) = b_size_w.upgrade() {
                set_pill_active(&b_size, true);
            }
            render_fn();
        });
    }
    {
        let show_all_c = Rc::clone(&browser_show_all);
        let render_fn = Rc::clone(&render_browser);
        btn_browser_expand.connect_clicked(move |_| {
            show_all_c.set(true);
            render_fn();
        });
    }

    // Wire Refresh button (rescans `.desktop` apps, XDG autostart entries, curated store, and pacman DB!)
    {
        let rt = runtime.clone();
        let shared_ref = shared.clone();
        let hooks_ref = hooks.clone();
        let render_fn = Rc::clone(&render_browser);
        let coord_c = coord.clone();
        let locale_code = loc.as_code().to_string();

        browser_refresh_btn.connect_clicked(move |btn| {
            btn.set_sensitive(false);
            let btn_done = btn.clone();
            let shared_done = shared_ref.clone();
            let hooks_done = hooks_ref.clone();
            let render_done = Rc::clone(&render_fn);
            let coord_done = coord_c.clone();
            let loc_code = locale_code.clone();

            coord_c.spawn_scoped(
                &rt,
                async move {
                    let (apps_res, auto_res, curated_res, pkg_rep) = tokio::join!(
                        tokio::task::spawn_blocking(scan_desktop_apps),
                        tokio::task::spawn_blocking(move || {
                            scan_autostart_entries_for_locale(&loc_code)
                        }),
                        tokio::task::spawn_blocking(probe_curated_app_store),
                        probe_arch_packages(false),
                    );
                    (
                        apps_res.unwrap_or_default(),
                        auto_res.unwrap_or_default(),
                        curated_res.unwrap_or_default(),
                        pkg_rep,
                    )
                },
                move |(apps, autostart, curated, rep)| {
                    btn_done.set_sensitive(true);
                    let new_idx = DesktopAppIndex::from_apps(&apps);
                    *shared_done.desktop_apps.borrow_mut() = apps;
                    *shared_done.app_index.borrow_mut() = new_idx;
                    *shared_done.autostart_entries.borrow_mut() = autostart;
                    *shared_done.curated_entries.borrow_mut() = curated;
                    *shared_done.installed_pkgs.borrow_mut() = rep.installed_packages.clone();
                    *shared_done.orphan_pkgs.borrow_mut() = rep.orphan_packages.clone();
                    *shared_done.aur_helper.borrow_mut() = rep.aur_helper.clone();

                    hooks_done
                        .hero_badge
                        .set_text(&format_hero_pkg_badge(rep.installed_count, loc));
                    hooks_done.trigger_inventory(rep, false);
                    hooks_done.trigger_store();
                    hooks_done.trigger_repo();
                    render_done();
                    coord_done.toast(tr(
                        loc,
                        "已刷新桌面应用、开机自启与软件包列表。",
                        "Refreshed desktop apps, autostart entries, and package inventory.",
                    ));
                },
            );
        });
    }

    browser_card
}

// Single internal call site (`browser_card.rs`); dispatches 10 shared widget/runtime/hook handles to the active tab builder.
#[allow(clippy::too_many_arguments)]
fn populate_software_browser(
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
    clear_box_children(container);

    match state.tab {
        PkgBrowserTab::DesktopApps => populate_desktop_apps_tab(
            container,
            count_badge,
            summary_lbl,
            expand_btn,
            shared,
            state,
            rt,
            coord,
            locale,
        ),
        PkgBrowserTab::Autostart => populate_autostart_tab(
            container,
            count_badge,
            summary_lbl,
            expand_btn,
            shared,
            state,
            rt,
            coord,
            locale,
        ),
        PkgBrowserTab::Explicit
        | PkgBrowserTab::Foreign
        | PkgBrowserTab::Orphans
        | PkgBrowserTab::AllPackages => populate_arch_packages_tab(
            container,
            count_badge,
            summary_lbl,
            expand_btn,
            shared,
            hooks,
            state,
            rt,
            coord,
            locale,
        ),
    }
}

