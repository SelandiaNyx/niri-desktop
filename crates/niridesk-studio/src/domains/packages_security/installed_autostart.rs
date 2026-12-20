//! Sub-tab 3 (`"installed"`) — Unified Applications, XDG Autostart & Installed Arch Packages
//! Browser (`"pkg-browser"`).
//!
//! - **Owns**: Searchable, sortable 6-view browser (`Desktop Apps`, `Autostart`, `Explicit`,
//!   `AUR / Foreign`, `Orphans`, `All Packages`), per-app `Launch` honoring GPU/CPU policy,
//!   inline `Manage` popover (Autostart switch, GPU Routing Policy, dynamic CPU Core Affinity),
//!   and XDG autostart live toggles.
//! - **Does NOT own**: Curated App Store (`app_store.rs`), Repo Search & Safe Upgrade
//!   (`repo_upgrade.rs`), or Host Firewall / Listening Ports (`firewall_ports.rs`).
//! - **Safety & degradation**: Blocks uninstalling `is_protected_core_package` system packages;
//!   rolls back optimistic GPU/CPU toggles on disk/Polkit failure; breaks per-popover widget cycles
//!   with weak refs; disables mutating controls cleanly in `runtime.read_only_mode`.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    AutostartEntry, CpuTopologyInfo, DesktopAppEntry, GpuLaunchMode, InstalledPackageInfo,
    ProcessSampler, SystemOpsError, WaydroidAffinityOutcome, apply_cpu_affinity_to_pids,
    apply_privileged_pids_cpu_affinity, apply_waydroid_container_cpu_affinity,
    build_terminal_uninstall_command, is_protected_core_package, is_waydroid_container_desktop_id,
    launch_desktop_app_with_affinity, probe_arch_packages, probe_curated_app_store,
    scan_autostart_entries_for_locale, scan_desktop_apps, set_app_autostart,
    set_cpu_affinity_pref, set_gpu_app_routing_pref, state_root_dir,
    waydroid_subapp_android_package,
};

use super::shared::{
    AppControlShared, BrowserRenderState, DomainSyncHooks, PKG_BROWSER_DEFAULT_LIMIT,
    PkgBrowserTab, PkgSortMode, connect_debounced_search, format_hero_pkg_badge,
    spawn_terminal_command_with_refresh,
};
use crate::domains::{
    DesktopAppIndex, DomainCoordinator, app_icon_widget, build_list, build_section_card,
    clear_box_children, confirm_destructive, configure_ellipsize, make_pill_button,
    score_search_match, set_pill_active, set_pointer,
};
use crate::i18n_helpers::format_bytes_compact;
use crate::runtime::StudioRuntime;

pub(super) fn build_installed_browser_card(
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
    let tab_buttons_rc = Rc::new(tab_buttons);
    for (target_tab, btn) in tab_buttons_rc.iter() {
        let t_tab = *target_tab;
        let tab_c = Rc::clone(&browser_tab);
        let show_all_c = Rc::clone(&browser_show_all);
        let all_btns = Rc::clone(&tab_buttons_rc);
        let render_fn = Rc::clone(&render_browser);
        btn.connect_clicked(move |_| {
            tab_c.set(t_tab);
            show_all_c.set(false);
            for (tb, b) in all_btns.iter() {
                set_pill_active(b, *tb == t_tab);
            }
            render_fn();
        });
    }

    {
        let sort_c = Rc::clone(&browser_sort);
        let b_name = btn_sort_name.clone();
        let b_size = btn_sort_size.clone();
        let render_fn = Rc::clone(&render_browser);
        btn_sort_name.connect_clicked(move |_| {
            sort_c.set(PkgSortMode::Name);
            set_pill_active(&b_name, true);
            set_pill_active(&b_size, false);
            render_fn();
        });
    }
    {
        let sort_c = Rc::clone(&browser_sort);
        let b_name = btn_sort_name;
        let b_size = btn_sort_size.clone();
        let render_fn = Rc::clone(&render_browser);
        btn_sort_size.connect_clicked(move |_| {
            sort_c.set(PkgSortMode::Size);
            set_pill_active(&b_name, false);
            set_pill_active(&b_size, true);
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

#[allow(clippy::too_many_arguments)]
fn populate_desktop_apps_tab(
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
    let desktop_apps = shared.desktop_apps.borrow();
    let autostart_entries = shared.autostart_entries.borrow();
    let gpu_prefs = shared.gpu_prefs.borrow();
    let cpu_prefs = shared.cpu_prefs.borrow();

    let autostart_map: HashMap<&str, bool> = autostart_entries
        .iter()
        .map(|e| (e.desktop_id.as_str(), e.enabled))
        .collect();

    let searching = !state.query.trim().is_empty();
    let mut matched: Vec<(u32, &DesktopAppEntry)> = desktop_apps
        .iter()
        .filter_map(|app| {
            let kw_joined = app.keywords.join(" ");
            let score = score_search_match(
                state.query,
                &[
                    &app.name_en,
                    app.name_zh.as_deref().unwrap_or(""),
                    &app.desktop_id,
                ],
                &[
                    app.generic_name.as_deref().unwrap_or(""),
                    app.comment_en.as_deref().unwrap_or(""),
                    app.comment_zh.as_deref().unwrap_or(""),
                    &app.exec_raw,
                    &kw_joined,
                ],
            )?;
            Some((score, app))
        })
        .collect();

    matched.sort_by(|a, b| {
        let rel = if searching {
            b.0.cmp(&a.0)
        } else {
            std::cmp::Ordering::Equal
        };
        rel.then_with(|| {
            a.1.localized_name(locale.as_code())
                .to_lowercase()
                .cmp(&b.1.localized_name(locale.as_code()).to_lowercase())
        })
    });

    let total = matched.len();
    let display_cap = if state.show_all || !state.query.is_empty() {
        total
    } else {
        total.min(PKG_BROWSER_DEFAULT_LIMIT)
    };

    count_badge.set_text(&match locale {
        UiLocale::ZhCn => format!("{total} 款应用"),
        UiLocale::EnUs => format!("{total} Apps"),
    });
    summary_lbl.set_text(&format_browser_summary(
        display_cap,
        total,
        desktop_apps.len(),
        true,
        locale,
    ));
    expand_btn.set_visible(display_cap < total);

    if matched.is_empty() {
        let empty = gtk4::Label::new(Some(tr(
            locale,
            "未找到匹配的桌面应用程序。",
            "No matching desktop applications found.",
        )));
        empty.add_css_class("nd-caption");
        empty.set_halign(gtk4::Align::Start);
        container.append(&empty);
        return;
    }

    let apps_list = build_list();
    for (_, app) in matched.into_iter().take(display_cap) {
        let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
        row.add_css_class("nd-row");
        row.add_css_class("compact");

        let icon_w = app_icon_widget(
            app.icon.as_deref(),
            "application-x-executable-symbolic",
            24,
        );
        row.append(&icon_w);

        let title_text = app.localized_name(locale.as_code());
        let comment_opt = app.localized_comment(locale.as_code());
        let sub_text = match comment_opt {
            Some(c) if !c.trim().is_empty() => format!("{c} · {}", app.desktop_id),
            _ => app.desktop_id.clone(),
        };

        let col = gtk4::Box::new(gtk4::Orientation::Vertical, 1);
        col.add_css_class("nd-user-content");
        col.set_hexpand(true);

        let title_lbl = gtk4::Label::new(Some(title_text));
        title_lbl.add_css_class("nd-row-title");
        title_lbl.add_css_class("nd-user-content");
        title_lbl.set_halign(gtk4::Align::Start);
        configure_ellipsize(&title_lbl, 40);

        let sub_lbl = gtk4::Label::new(Some(&sub_text));
        sub_lbl.add_css_class("nd-caption");
        sub_lbl.add_css_class("nd-user-content");
        sub_lbl.set_halign(gtk4::Align::Start);
        configure_ellipsize(&sub_lbl, 56);

        let tip = match comment_opt {
            Some(c) if !c.trim().is_empty() => {
                format!("{title_text}\n{c}\n{} — {}", app.desktop_id, app.exec_raw)
            }
            _ => format!("{title_text}\n{} — {}", app.desktop_id, app.exec_raw),
        };
        col.set_tooltip_text(Some(&tip));
        col.append(&title_lbl);
        col.append(&sub_lbl);
        row.append(&col);

        let status_pills_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 4);
        status_pills_box.set_valign(gtk4::Align::Center);
        row.append(&status_pills_box);

        let manage_btn = gtk4::MenuButton::builder()
            .label(tr(locale, "控制", "Manage"))
            .valign(gtk4::Align::Center)
            .build();
        manage_btn.add_css_class("nd-cpu-menu");
        set_pointer(&manage_btn);

        let cur_autostart = autostart_map.get(app.desktop_id.as_str()).copied() == Some(true);
        let cur_gpu = gpu_prefs
            .get(&app.desktop_id)
            .copied()
            .unwrap_or(GpuLaunchMode::Auto);
        let cur_cpus = cpu_prefs.get(&app.desktop_id).map(Vec::as_slice);
        let topo_snap = shared.cpu_topo.borrow();
        refresh_desktop_row_status(
            &status_pills_box,
            &manage_btn,
            app.prefers_dgpu,
            cur_autostart,
            cur_gpu,
            cur_cpus,
            &topo_snap,
            locale,
        );
        drop(topo_snap);

        if rt.read_only_mode {
            manage_btn.set_sensitive(false);
            manage_btn.set_tooltip_text(Some(tr(locale, "只读预览模式", "Read-only preview")));
        } else {
            manage_btn.set_tooltip_text(Some(tr(
                locale,
                "配置此应用的开机自启、显卡运行策略与 CPU 核心绑定",
                "Configure autostart, GPU routing, and CPU affinity for this app",
            )));
            let app_owned = app.clone();
            let shared_c = shared.clone();
            let pills_weak = status_pills_box.downgrade();
            let rt_c = rt.clone();
            let coord_c = coord.clone();
            manage_btn.set_create_popup_func(move |mb| {
                let pop = build_app_manage_popover(
                    mb,
                    &pills_weak,
                    &app_owned,
                    &shared_c,
                    &rt_c,
                    &coord_c,
                    locale,
                );
                mb.set_popover(Some(&pop));
            });
            manage_btn.connect_destroy(|mb| {
                mb.set_popover(gtk4::Popover::NONE);
            });
        }

        let launch_btn = make_pill_button(tr(locale, "启动", "Launch"), false);
        if rt.read_only_mode {
            launch_btn.set_sensitive(false);
            launch_btn.set_tooltip_text(Some(tr(locale, "只读预览模式", "Read-only preview")));
        } else {
            launch_btn.set_tooltip_text(Some(tr(
                locale,
                "按已配置的显卡与 CPU 绑定策略启动此应用",
                "Launch this app honoring saved GPU routing and CPU affinity",
            )));
        }

        let entry_owned = app.clone();
        let app_label = title_text.to_string();
        let gpu_ref = Rc::clone(&shared.gpu_prefs);
        let cpu_ref = Rc::clone(&shared.cpu_prefs);
        let rt_c = rt.clone();
        let coord_c = coord.clone();
        launch_btn.connect_clicked(move |_| {
            if rt_c.read_only_mode {
                return;
            }
            let gpu_mode = gpu_ref
                .borrow()
                .get(&entry_owned.desktop_id)
                .copied()
                .unwrap_or(GpuLaunchMode::Auto);
            let cpu_aff = cpu_ref.borrow().get(&entry_owned.desktop_id).cloned();
            let entry_bg = entry_owned.clone();
            let app_name_done = app_label.clone();
            let coord_done = coord_c.clone();
            rt_c.spawn_on_main(
                async move {
                    tokio::task::spawn_blocking(move || {
                        launch_desktop_app_with_affinity(&entry_bg, gpu_mode, cpu_aff.as_deref())
                            .map_err(|e| e.to_string())
                    })
                    .await
                    .map_err(|e| e.to_string())?
                },
                move |res| match res {
                    Ok(_pid) => {
                        let msg = match locale {
                            UiLocale::ZhCn => format!("已启动应用：{app_name_done}"),
                            UiLocale::EnUs => format!("Launched {app_name_done}"),
                        };
                        coord_done.toast(&msg);
                    }
                    Err(err) => {
                        let msg = match locale {
                            UiLocale::ZhCn => format!("启动 {app_name_done} 失败：{err}"),
                            UiLocale::EnUs => format!("Failed launching {app_name_done}: {err}"),
                        };
                        coord_done.toast(&msg);
                    }
                },
            );
        });

        row.append(&launch_btn);
        row.append(&manage_btn);
        apps_list.append(&row);
    }
    container.append(&apps_list);
}

#[allow(clippy::too_many_arguments)]
fn refresh_desktop_row_status(
    status_box: &gtk4::Box,
    manage_btn: &gtk4::MenuButton,
    prefers_dgpu: bool,
    autostart_enabled: bool,
    gpu_mode: GpuLaunchMode,
    cpu_cpus: Option<&[u32]>,
    topo: &CpuTopologyInfo,
    locale: UiLocale,
) {
    clear_box_children(status_box);

    if autostart_enabled {
        let b = gtk4::Label::new(Some(tr(locale, "自启", "Autostart")));
        b.add_css_class("nd-badge");
        b.add_css_class("nd-badge-ok");
        status_box.append(&b);
    }

    match gpu_mode {
        GpuLaunchMode::Dgpu => {
            let b = gtk4::Label::new(Some(tr(locale, "独显", "dGPU")));
            b.add_css_class("nd-badge");
            b.add_css_class("nd-badge-accent");
            status_box.append(&b);
        }
        GpuLaunchMode::Igpu => {
            let b = gtk4::Label::new(Some(tr(locale, "核显", "iGPU")));
            b.add_css_class("nd-badge");
            b.add_css_class("nd-badge-accent");
            status_box.append(&b);
        }
        GpuLaunchMode::Auto => {
            if prefers_dgpu {
                let b = gtk4::Label::new(Some(tr(locale, "首选独显", "Prefers dGPU")));
                b.add_css_class("nd-badge");
                b.add_css_class("nd-badge-accent");
                status_box.append(&b);
            }
        }
    }

    let has_cpu_pin = cpu_cpus.is_some_and(|v| !v.is_empty());
    if let Some(cpus) = cpu_cpus.filter(|v| !v.is_empty()) {
        let txt = format_compact_cpu_pin_badge(cpus, topo, locale);
        let b = gtk4::Label::new(Some(&txt));
        b.add_css_class("nd-badge");
        b.add_css_class("nd-badge-accent");
        b.add_css_class("nd-tabular");
        status_box.append(&b);
    }

    if autostart_enabled || gpu_mode != GpuLaunchMode::Auto || has_cpu_pin {
        manage_btn.add_css_class("active");
    } else {
        manage_btn.remove_css_class("active");
    }
}

pub(super) fn format_compact_cpu_pin_badge(
    cpus: &[u32],
    topo: &CpuTopologyInfo,
    locale: UiLocale,
) -> String {
    let mut sorted = cpus.to_vec();
    sorted.sort_unstable();
    sorted.dedup();
    if topo.is_hybrid && !topo.p_core_ids.is_empty() && sorted == topo.p_core_ids {
        tr(locale, "仅 P 核", "P-Cores").to_string()
    } else if topo.is_hybrid && !topo.e_core_ids.is_empty() && sorted == topo.e_core_ids {
        tr(locale, "仅 E 核", "E-Cores").to_string()
    } else if topo.has_smt && sorted == topo.physical_core_ids() {
        tr(locale, "物理核", "Physical").to_string()
    } else {
        match locale {
            UiLocale::ZhCn => format!("{} 核", sorted.len()),
            UiLocale::EnUs => format!("{} CPUs", sorted.len()),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum CpuPresetKind {
    Auto,
    PCores,
    ECores,
    Physical,
}

pub(super) fn cpu_preset_label(kind: CpuPresetKind, locale: UiLocale) -> &'static str {
    match kind {
        CpuPresetKind::Auto => tr(locale, "自动调度", "Auto"),
        CpuPresetKind::PCores => tr(locale, "仅 P 核", "P-Cores"),
        CpuPresetKind::ECores => tr(locale, "仅 E 核", "E-Cores"),
        CpuPresetKind::Physical => tr(locale, "物理核", "Physical"),
    }
}

/// Build non-duplicate CPU affinity presets for any `x86_64` CPU topology (hybrid P/E or uniform SMT).
pub(super) fn build_cpu_presets_for_topology(
    topo: &CpuTopologyInfo,
) -> Vec<(CpuPresetKind, Option<Vec<u32>>)> {
    let mut presets: Vec<(CpuPresetKind, Option<Vec<u32>>)> =
        vec![(CpuPresetKind::Auto, None)];
    if topo.is_hybrid && !topo.p_core_ids.is_empty() {
        presets.push((CpuPresetKind::PCores, Some(topo.p_core_ids.clone())));
    }
    if topo.is_hybrid && !topo.e_core_ids.is_empty() {
        presets.push((CpuPresetKind::ECores, Some(topo.e_core_ids.clone())));
    }
    if topo.has_smt {
        let phys = topo.physical_core_ids();
        if !phys.is_empty() && phys != topo.all_online_ids {
            presets.push((CpuPresetKind::Physical, Some(phys)));
        }
    }
    presets
}

pub(super) fn matching_cpu_preset(
    cpus: Option<&[u32]>,
    topo: &CpuTopologyInfo,
) -> Option<CpuPresetKind> {
    let Some(list) = cpus.filter(|v| !v.is_empty()) else {
        return Some(CpuPresetKind::Auto);
    };
    let mut sorted = list.to_vec();
    sorted.sort_unstable();
    sorted.dedup();
    if !topo.all_online_ids.is_empty() && sorted == topo.all_online_ids {
        Some(CpuPresetKind::Auto)
    } else if topo.is_hybrid && !topo.p_core_ids.is_empty() && sorted == topo.p_core_ids {
        Some(CpuPresetKind::PCores)
    } else if topo.is_hybrid && !topo.e_core_ids.is_empty() && sorted == topo.e_core_ids {
        Some(CpuPresetKind::ECores)
    } else if topo.has_smt && sorted == topo.physical_core_ids() {
        Some(CpuPresetKind::Physical)
    } else {
        None
    }
}

#[allow(clippy::too_many_arguments)]
fn build_app_manage_popover(
    manage_btn: &gtk4::MenuButton,
    status_box_weak: &glib::WeakRef<gtk4::Box>,
    app: &DesktopAppEntry,
    shared: &AppControlShared,
    rt: &StudioRuntime,
    coord: &DomainCoordinator,
    loc: UiLocale,
) -> gtk4::Popover {
    let popover = gtk4::Popover::builder()
        .has_arrow(true)
        .autohide(true)
        .build();

    let root = gtk4::Box::new(gtk4::Orientation::Vertical, 10);
    root.add_css_class("nd-cpu-popover-body");
    root.set_size_request(320, -1);

    let head = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let icon_w = app_icon_widget(app.icon.as_deref(), "application-x-executable-symbolic", 24);
    head.append(&icon_w);

    let title_col = gtk4::Box::new(gtk4::Orientation::Vertical, 1);
    title_col.add_css_class("nd-user-content");
    title_col.set_hexpand(true);
    let app_title = app.localized_name(loc.as_code()).to_string();
    let app_lbl = gtk4::Label::new(Some(&app_title));
    app_lbl.add_css_class("nd-nav-title");
    app_lbl.add_css_class("nd-user-content");
    app_lbl.set_halign(gtk4::Align::Start);
    configure_ellipsize(&app_lbl, 28);

    let id_lbl = gtk4::Label::new(Some(&app.desktop_id));
    id_lbl.add_css_class("nd-caption");
    id_lbl.add_css_class("nd-user-content");
    id_lbl.set_halign(gtk4::Align::Start);
    configure_ellipsize(&id_lbl, 34);

    title_col.append(&app_lbl);
    title_col.append(&id_lbl);
    head.append(&title_col);
    root.append(&head);

    // Weak widget refs eliminate the per-popover `manage_btn -> popover -> closure -> manage_btn` cycle.
    let sync_row_badges: Rc<dyn Fn()> = {
        let sb_w = status_box_weak.clone();
        let mb_w = manage_btn.downgrade();
        let did = app.desktop_id.clone();
        let prefers_dgpu = app.prefers_dgpu;
        let shared_c = shared.clone();
        Rc::new(move || {
            let (Some(sb_w), Some(mb_w)) = (sb_w.upgrade(), mb_w.upgrade()) else {
                return;
            };
            let auto_on = shared_c
                .autostart_entries
                .borrow()
                .iter()
                .any(|e| e.desktop_id == did && e.enabled);
            let gpu_m = shared_c
                .gpu_prefs
                .borrow()
                .get(&did)
                .copied()
                .unwrap_or(GpuLaunchMode::Auto);
            let cpus = shared_c.cpu_prefs.borrow().get(&did).cloned();
            let topo = shared_c.cpu_topo.borrow();
            refresh_desktop_row_status(
                &sb_w,
                &mb_w,
                prefers_dgpu,
                auto_on,
                gpu_m,
                cpus.as_deref(),
                &topo,
                loc,
            );
        })
    };

    // 1. Autostart Toggle Section
    let auto_card = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    auto_card.add_css_class("nd-inset");
    let auto_col = gtk4::Box::new(gtk4::Orientation::Vertical, 1);
    auto_col.set_hexpand(true);
    let auto_title = gtk4::Label::new(Some(tr(loc, "开机自启", "Autostart on Login")));
    auto_title.add_css_class("nd-row-title");
    auto_title.set_halign(gtk4::Align::Start);

    let initial_auto_entry = shared
        .autostart_entries
        .borrow()
        .iter()
        .find(|e| e.desktop_id == app.desktop_id)
        .cloned();
    let cur_auto_on = initial_auto_entry.as_ref().is_some_and(|e| e.enabled);
    let auto_cap = gtk4::Label::new(Some(autostart_status_caption(
        initial_auto_entry.as_ref(),
        loc,
    )));
    auto_cap.add_css_class("nd-caption");
    auto_cap.set_halign(gtk4::Align::Start);
    auto_col.append(&auto_title);
    auto_col.append(&auto_cap);

    let auto_sw = gtk4::Switch::builder()
        .active(cur_auto_on)
        .valign(gtk4::Align::Center)
        .build();
    auto_sw.update_relation(&[gtk4::accessible::Relation::LabelledBy(&[
        auto_title.upcast_ref(),
    ])]);
    set_pointer(&auto_sw);
    if rt.read_only_mode {
        auto_sw.set_sensitive(false);
    }

    {
        let sw_guard = Rc::new(Cell::new(false));
        let app_c = app.clone();
        let app_title_c = app_title.clone();
        let auto_entries_ref = Rc::clone(&shared.autostart_entries);
        let cap_w = auto_cap;
        let sync_fn = Rc::clone(&sync_row_badges);
        let rt_c = rt.clone();
        let coord_c = coord.clone();
        let loc_code = loc.as_code().to_string();

        auto_sw.connect_state_set(move |sw, want| {
            if sw_guard.get() {
                return glib::Propagation::Proceed;
            }
            if rt_c.read_only_mode {
                return glib::Propagation::Stop;
            }
            sw.set_sensitive(false);
            let did = app_c.desktop_id.clone();
            let did_done = did.clone();
            let app_bg = app_c.clone();
            let loc_bg = loc_code.clone();
            let sw_done = sw.clone();
            let guard_done = Rc::clone(&sw_guard);
            let entries_done = Rc::clone(&auto_entries_ref);
            let cap_done = cap_w.clone();
            let sync_done = Rc::clone(&sync_fn);
            let title_done = app_title_c.clone();
            let coord_done = coord_c.clone();

            rt_c.spawn_on_main(
                async move {
                    tokio::task::spawn_blocking(move || {
                        let new_state = set_app_autostart(&did, want, Some(&app_bg))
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
                            let matched =
                                refreshed.iter().find(|e| e.desktop_id == did_done).cloned();
                            *entries_done.borrow_mut() = refreshed;
                            guard_done.set(true);
                            sw_done.set_active(new_state);
                            sw_done.set_state(new_state);
                            guard_done.set(false);
                            cap_done.set_text(autostart_status_caption(matched.as_ref(), loc));
                            sync_done();
                            let msg = match (new_state, loc) {
                                (true, UiLocale::ZhCn) => format!("已开启开机自启：{title_done}"),
                                (false, UiLocale::ZhCn) => format!("已关闭开机自启：{title_done}"),
                                (true, UiLocale::EnUs) => format!("Enabled autostart for {title_done}"),
                                (false, UiLocale::EnUs) => format!("Disabled autostart for {title_done}"),
                            };
                            coord_done.toast(&msg);
                        }
                        Err(err) => {
                            guard_done.set(true);
                            sw_done.set_active(!want);
                            sw_done.set_state(!want);
                            guard_done.set(false);
                            let msg = match loc {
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
    }

    auto_card.append(&auto_col);
    auto_card.append(&auto_sw);
    root.append(&auto_card);

    // 2. GPU Routing Policy Section
    let gpu_card = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    gpu_card.add_css_class("nd-inset");
    let gpu_title = gtk4::Label::new(Some(tr(loc, "显卡运行策略", "GPU Routing Policy")));
    gpu_title.add_css_class("nd-row-title");
    gpu_title.set_halign(gtk4::Align::Start);
    gpu_card.append(&gpu_title);

    let gpu_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    gpu_row.set_homogeneous(true);
    let cur_gpu = shared
        .gpu_prefs
        .borrow()
        .get(&app.desktop_id)
        .copied()
        .unwrap_or(GpuLaunchMode::Auto);
    let gpu_btns: Rc<RefCell<Vec<(GpuLaunchMode, gtk4::Button)>>> =
        Rc::new(RefCell::new(Vec::new()));
    for mode in [GpuLaunchMode::Auto, GpuLaunchMode::Dgpu, GpuLaunchMode::Igpu] {
        let lbl = match mode {
            GpuLaunchMode::Auto => tr(loc, "自动", "Auto"),
            GpuLaunchMode::Dgpu => tr(loc, "独显", "dGPU"),
            GpuLaunchMode::Igpu => tr(loc, "核显", "iGPU"),
        };
        let b = make_pill_button(lbl, mode == cur_gpu);
        if rt.read_only_mode {
            b.set_sensitive(false);
        }
        gpu_row.append(&b);
        gpu_btns.borrow_mut().push((mode, b));
    }

    for (mode, btn) in gpu_btns.borrow().iter() {
        let target_m = *mode;
        let did = app.desktop_id.clone();
        let title_c = app_title.clone();
        let all_b = Rc::clone(&gpu_btns);
        let prefs_c = Rc::clone(&shared.gpu_prefs);
        let sync_fn = Rc::clone(&sync_row_badges);
        let rt_c = rt.clone();
        let coord_c = coord.clone();
        btn.connect_clicked(move |_| {
            if rt_c.read_only_mode {
                return;
            }
            let prev_gpu = prefs_c
                .borrow()
                .get(&did)
                .copied()
                .unwrap_or(GpuLaunchMode::Auto);
            for (mv, bv) in all_b.borrow().iter() {
                set_pill_active(bv, *mv == target_m);
            }
            if target_m == GpuLaunchMode::Auto {
                prefs_c.borrow_mut().remove(&did);
            } else {
                prefs_c.borrow_mut().insert(did.clone(), target_m);
            }
            sync_fn();

            let did_bg = did.clone();
            let did_rb = did.clone();
            let title_done = title_c.clone();
            let coord_done = coord_c.clone();
            let all_rb = Rc::clone(&all_b);
            let prefs_rb = Rc::clone(&prefs_c);
            let sync_rb = Rc::clone(&sync_fn);
            let lock = Arc::clone(&rt_c.perf_write_lock);
            rt_c.spawn_on_main(
                async move {
                    let _guard = lock.lock().await;
                    tokio::task::spawn_blocking(move || {
                        set_gpu_app_routing_pref(&state_root_dir(), &did_bg, target_m)
                            .map_err(|e| e.to_string())
                    })
                    .await
                    .map_err(|e| e.to_string())?
                },
                move |res| match res {
                    Ok(()) => {
                        let mode_lbl = match target_m {
                            GpuLaunchMode::Auto => tr(loc, "自动", "Auto"),
                            GpuLaunchMode::Dgpu => tr(loc, "独显", "dGPU"),
                            GpuLaunchMode::Igpu => tr(loc, "核显", "iGPU"),
                        };
                        let msg = match loc {
                            UiLocale::ZhCn => {
                                format!("已保存 {title_done} 显卡策略：{mode_lbl}")
                            }
                            UiLocale::EnUs => {
                                format!("Saved GPU policy for {title_done}: {mode_lbl}")
                            }
                        };
                        coord_done.toast(&msg);
                    }
                    Err(err) => {
                        // Roll back optimistic state, pills, and row badges on save error.
                        if prev_gpu == GpuLaunchMode::Auto {
                            prefs_rb.borrow_mut().remove(&did_rb);
                        } else {
                            prefs_rb.borrow_mut().insert(did_rb, prev_gpu);
                        }
                        for (mv, bv) in all_rb.borrow().iter() {
                            set_pill_active(bv, *mv == prev_gpu);
                        }
                        sync_rb();
                        let msg = match loc {
                            UiLocale::ZhCn => format!("保存显卡分配失败：{err}"),
                            UiLocale::EnUs => format!("Failed saving GPU routing: {err}"),
                        };
                        coord_done.toast(&msg);
                    }
                },
            );
        });
    }
    gpu_card.append(&gpu_row);
    root.append(&gpu_card);

    // 3. CPU Core Affinity Dynamic Presets Section
    let cpu_card = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    cpu_card.add_css_class("nd-inset");
    let cpu_head = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    let cpu_title = gtk4::Label::new(Some(tr(loc, "CPU 核心绑定", "CPU Core Affinity")));
    cpu_title.add_css_class("nd-row-title");
    cpu_title.set_halign(gtk4::Align::Start);
    cpu_title.set_hexpand(true);

    let cur_cpus = shared.cpu_prefs.borrow().get(&app.desktop_id).cloned();
    let topo_snap = shared.cpu_topo.borrow();
    let cpu_state_badge = gtk4::Label::new(Some(&match cur_cpus.as_deref() {
        Some(list) if !list.is_empty() => format_compact_cpu_pin_badge(list, &topo_snap, loc),
        _ => tr(loc, "自动调度", "Auto").to_string(),
    }));
    cpu_state_badge.add_css_class("nd-badge");
    cpu_state_badge.add_css_class("nd-tabular");
    if cur_cpus.as_ref().is_some_and(|v| !v.is_empty()) {
        cpu_state_badge.add_css_class("nd-badge-accent");
    }
    cpu_head.append(&cpu_title);
    cpu_head.append(&cpu_state_badge);
    cpu_card.append(&cpu_head);

    let presets = build_cpu_presets_for_topology(&topo_snap);
    let cur_preset = matching_cpu_preset(cur_cpus.as_deref(), &topo_snap);
    drop(topo_snap);

    let cpu_flow = gtk4::FlowBox::builder()
        .selection_mode(gtk4::SelectionMode::None)
        .min_children_per_line(2)
        .max_children_per_line(4)
        .column_spacing(6)
        .row_spacing(6)
        .homogeneous(false)
        .build();
    type CpuPresetButtons = Rc<RefCell<Vec<(CpuPresetKind, Option<Vec<u32>>, gtk4::Button)>>>;
    let cpu_btns: CpuPresetButtons = Rc::new(RefCell::new(Vec::new()));
    for (kind, target_ids) in presets {
        let b = make_pill_button(cpu_preset_label(kind, loc), cur_preset == Some(kind));
        if rt.read_only_mode {
            b.set_sensitive(false);
        }
        cpu_flow.insert(&b, -1);
        cpu_btns.borrow_mut().push((kind, target_ids, b));
    }
    super::shared::set_flow_children_unfocusable(&cpu_flow);

    for (kind, target_ids, btn) in cpu_btns.borrow().iter() {
        let t_kind = *kind;
        let t_ids = target_ids.clone();
        let all_cb = Rc::clone(&cpu_btns);
        let did = app.desktop_id.clone();
        let title_c = app_title.clone();
        let shared_c = shared.clone();
        let badge_w = cpu_state_badge.clone();
        let sync_fn = Rc::clone(&sync_row_badges);
        let rt_c = rt.clone();
        let coord_c = coord.clone();

        btn.connect_clicked(move |_| {
            if rt_c.read_only_mode {
                return;
            }
            let prev_cpus = shared_c.cpu_prefs.borrow().get(&did).cloned();
            let prev_kind = {
                let topo = shared_c.cpu_topo.borrow();
                matching_cpu_preset(prev_cpus.as_deref(), &topo)
            };
            for (k, _, bv) in all_cb.borrow().iter() {
                set_pill_active(bv, *k == t_kind);
                bv.set_sensitive(false);
            }
            let effective_opt = {
                let topo = shared_c.cpu_topo.borrow();
                t_ids.clone().and_then(|mut list| {
                    list.sort_unstable();
                    list.dedup();
                    if list.is_empty()
                        || (!topo.all_online_ids.is_empty() && list == topo.all_online_ids)
                    {
                        None
                    } else {
                        Some(list)
                    }
                })
            };

            let did_bg = did.clone();
            let did_done = did.clone();
            let title_done = title_c.clone();
            let idx_bg = (*shared_c.app_index.borrow()).clone();
            let live_target_cpus = effective_opt
                .clone()
                .unwrap_or_else(|| shared_c.cpu_topo.borrow().all_online_ids.clone());
            let save_opt = effective_opt;
            let cpu_prefs_done = Rc::clone(&shared_c.cpu_prefs);
            let topo_done = Rc::clone(&shared_c.cpu_topo);
            let all_rb = Rc::clone(&all_cb);
            let badge_done = badge_w.clone();
            let sync_done = Rc::clone(&sync_fn);
            let coord_done = coord_c.clone();
            let lock = Arc::clone(&rt_c.perf_write_lock);

            rt_c.spawn_on_main(
                async move {
                    let _guard = lock.lock().await;
                    tokio::task::spawn_blocking(
                        move || -> Result<(Option<Vec<u32>>, usize, usize), SystemOpsError> {
                            if is_waydroid_container_desktop_id(&did_bg) {
                                let outcome: WaydroidAffinityOutcome =
                                    apply_waydroid_container_cpu_affinity(save_opt.as_deref())?;
                                set_cpu_affinity_pref(
                                    &state_root_dir(),
                                    &did_bg,
                                    save_opt.as_deref(),
                                )?;
                                let mut sampler = ProcessSampler::new();
                                let running = sampler.sample_all_processes();
                                let host_pids: Vec<i32> = running
                                    .iter()
                                    .filter(|p| {
                                        p.owned_by_current_user
                                            && idx_bg.resolve_desktop_id_for_process(p)
                                                == Some(did_bg.as_str())
                                    })
                                    .map(|p| p.pid)
                                    .collect();
                                let (host_ok, host_fail) =
                                    if !host_pids.is_empty() && !live_target_cpus.is_empty() {
                                        apply_cpu_affinity_to_pids(&host_pids, &live_target_cpus)
                                    } else {
                                        (0, 0)
                                    };
                                return Ok((
                                    save_opt,
                                    outcome.container_procs + host_ok,
                                    host_fail,
                                ));
                            }

                            if let Some(android_pkg) = waydroid_subapp_android_package(&did_bg) {
                                let mut sampler = ProcessSampler::new();
                                let running = sampler.sample_all_processes();
                                let pkg_lower = android_pkg.to_ascii_lowercase();
                                let matched_pids: Vec<i32> = running
                                    .iter()
                                    .filter(|p| {
                                        let first = p
                                            .cmdline
                                            .split_whitespace()
                                            .next()
                                            .unwrap_or("")
                                            .to_ascii_lowercase();
                                        first == pkg_lower
                                            || first.starts_with(&format!("{pkg_lower}:"))
                                            || idx_bg.resolve_desktop_id_for_process(p)
                                                == Some(did_bg.as_str())
                                    })
                                    .map(|p| p.pid)
                                    .collect();
                                let pinned =
                                    if !matched_pids.is_empty() && !live_target_cpus.is_empty() {
                                        apply_privileged_pids_cpu_affinity(
                                            &matched_pids,
                                            &live_target_cpus,
                                        )?
                                    } else {
                                        0
                                    };
                                set_cpu_affinity_pref(
                                    &state_root_dir(),
                                    &did_bg,
                                    save_opt.as_deref(),
                                )?;
                                return Ok((save_opt, pinned, 0));
                            }

                            set_cpu_affinity_pref(
                                &state_root_dir(),
                                &did_bg,
                                save_opt.as_deref(),
                            )?;
                            let mut sampler = ProcessSampler::new();
                            let running = sampler.sample_all_processes();
                            let matched_pids: Vec<i32> = running
                                .iter()
                                .filter(|p| {
                                    p.owned_by_current_user
                                        && idx_bg.resolve_desktop_id_for_process(p)
                                            == Some(did_bg.as_str())
                                })
                                .map(|p| p.pid)
                                .collect();
                            let (procs_ok, procs_fail) =
                                if !matched_pids.is_empty() && !live_target_cpus.is_empty() {
                                    apply_cpu_affinity_to_pids(&matched_pids, &live_target_cpus)
                                } else {
                                    (0, 0)
                                };
                            Ok((save_opt, procs_ok, procs_fail))
                        },
                    )
                    .await
                    .map_err(|e| SystemOpsError::CommandFailed(e.to_string()))?
                },
                move |res| {
                    for (_, _, bv) in all_rb.borrow().iter() {
                        bv.set_sensitive(true);
                    }
                    match res {
                        Ok((saved, live_procs, live_failed)) => {
                            let topo = topo_done.borrow();
                            match saved.as_deref() {
                                Some(list) => {
                                    cpu_prefs_done
                                        .borrow_mut()
                                        .insert(did_done.clone(), list.to_vec());
                                    badge_done.set_text(&format_compact_cpu_pin_badge(
                                        list, &topo, loc,
                                    ));
                                    badge_done.add_css_class("nd-badge-accent");
                                }
                                None => {
                                    cpu_prefs_done.borrow_mut().remove(&did_done);
                                    badge_done.set_text(tr(loc, "自动调度", "Auto"));
                                    badge_done.remove_css_class("nd-badge-accent");
                                }
                            }
                            drop(topo);
                            sync_done();
                            let preset_lbl = cpu_preset_label(t_kind, loc);
                            let msg = match (live_procs, live_failed, loc) {
                                (n, f, UiLocale::ZhCn) if f > 0 => format!(
                                    "已保存 {title_done} 核心策略为{preset_lbl}（成功 {n} 个进程，{f} 个未能实时调整）"
                                ),
                                (n, _, UiLocale::ZhCn) if n > 0 => format!(
                                    "已保存 {title_done} 核心策略为{preset_lbl}（已实时作用于 {n} 个进程）"
                                ),
                                (_, _, UiLocale::ZhCn) => {
                                    format!("已保存 {title_done} 核心策略为{preset_lbl}")
                                }
                                (n, f, UiLocale::EnUs) if f > 0 => format!(
                                    "Saved CPU affinity for {title_done}: {preset_lbl} ({n} applied, {f} could not be updated)"
                                ),
                                (n, _, UiLocale::EnUs) if n > 0 => format!(
                                    "Saved CPU affinity for {title_done}: {preset_lbl} (applied to {n} live processes)"
                                ),
                                (_, _, UiLocale::EnUs) => {
                                    format!("Saved CPU affinity for {title_done}: {preset_lbl}")
                                }
                            };
                            coord_done.toast(&msg);
                        }
                        Err(err) => {
                            // Roll back optimistic preset pill highlight on cancel or failure.
                            for (k, _, bv) in all_rb.borrow().iter() {
                                set_pill_active(bv, prev_kind == Some(*k));
                            }
                            let msg = match err {
                                SystemOpsError::PermissionDenied(_) => tr(
                                    loc,
                                    "已取消 Polkit 授权，CPU 核心绑定未变更。",
                                    "Polkit authentication cancelled; CPU affinity unchanged.",
                                )
                                .to_string(),
                                other => match loc {
                                    UiLocale::ZhCn => format!("保存 CPU 核心绑定失败：{other}"),
                                    UiLocale::EnUs => {
                                        format!("Failed saving CPU affinity: {other}")
                                    }
                                },
                            };
                            coord_done.toast(&msg);
                        }
                    }
                },
            );
        });
    }

    cpu_card.append(&cpu_flow);
    root.append(&cpu_card);

    popover.set_child(Some(&root));
    popover
}

pub(super) fn autostart_status_caption(
    entry: Option<&AutostartEntry>,
    locale: UiLocale,
) -> &'static str {
    match entry {
        Some(e) if e.enabled && e.is_system_provided => {
            tr(locale, "已启用（系统默认自启）", "Enabled (System Autostart)")
        }
        Some(e) if e.enabled => {
            tr(locale, "已启用（用户自启配置）", "Enabled (User Autostart)")
        }
        Some(e) if e.is_system_provided => {
            tr(locale, "已通过用户覆盖屏蔽系统自启", "System Autostart Masked by User")
        }
        Some(_) => tr(locale, "用户自启已禁用", "User Autostart Disabled"),
        None => tr(locale, "未开启开机自启", "Not configured for autostart"),
    }
}

fn resolve_autostart_icon(
    entry: &AutostartEntry,
    desktop_apps: &[DesktopAppEntry],
    app_index: &DesktopAppIndex,
) -> Option<String> {
    if let Some(ref ic) = entry.icon
        && !ic.trim().is_empty()
    {
        return Some(ic.clone());
    }
    if let Some(app) = desktop_apps.iter().find(|a| a.desktop_id == entry.desktop_id)
        && app.icon.is_some()
    {
        return app.icon.clone();
    }
    let stem = entry
        .desktop_id
        .strip_suffix(".desktop")
        .unwrap_or(&entry.desktop_id);
    let pkg_guess = app_index.resolve_icon_for_package(stem);
    if pkg_guess != "package-x-generic-symbolic" {
        Some(pkg_guess)
    } else {
        None
    }
}

fn synthesize_fallback_desktop_entry(entry: &AutostartEntry) -> DesktopAppEntry {
    DesktopAppEntry {
        desktop_id: entry.desktop_id.clone(),
        desktop_path: entry.source_path.clone(),
        name_en: entry.name.clone(),
        name_zh: None,
        generic_name: None,
        comment_en: (!entry.comment.is_empty()).then(|| entry.comment.clone()),
        comment_zh: None,
        icon: entry.icon.clone(),
        exec_raw: entry.exec.clone(),
        exec_argv: Vec::new(),
        working_dir: None,
        terminal: false,
        categories: Vec::new(),
        keywords: Vec::new(),
        startup_wm_class: None,
        prefers_dgpu: false,
    }
}

#[allow(clippy::too_many_arguments)]
fn populate_autostart_tab(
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
fn populate_arch_packages_tab(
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

pub(super) fn format_browser_summary(
    shown: usize,
    matched: usize,
    total_pool: usize,
    is_desktop_apps: bool,
    locale: UiLocale,
) -> String {
    match (is_desktop_apps, locale) {
        (true, UiLocale::ZhCn) => {
            format!("当前显示 {shown} / {matched} 款桌面应用（系统共扫描到 {total_pool} 款）")
        }
        (true, UiLocale::EnUs) => {
            format!("Showing {shown} of {matched} desktop apps ({total_pool} scanned)")
        }
        (false, UiLocale::ZhCn) => {
            format!("当前显示 {shown} / {matched} 个软件包（系统总计 {total_pool} 个）")
        }
        (false, UiLocale::EnUs) => {
            format!("Showing {shown} of {matched} packages ({total_pool} total installed)")
        }
    }
}

pub(super) fn format_autostart_summary(
    shown: usize,
    matched: usize,
    enabled_total: usize,
    total_pool: usize,
    locale: UiLocale,
) -> String {
    match locale {
        UiLocale::ZhCn => format!(
            "当前显示 {shown} / {matched} 项开机自启（已启用 {enabled_total} / 共 {total_pool} 项）"
        ),
        UiLocale::EnUs => format!(
            "Showing {shown} of {matched} autostart entries ({enabled_total} enabled of {total_pool})"
        ),
    }
}
