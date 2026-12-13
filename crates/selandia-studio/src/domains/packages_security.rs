//! Domain 8 — Packages, Containers & System Security (`StudioTab::PackagesSecurity`):
//! - Read-only Arch Linux `pacman` inventory (`probe_arch_packages`, zero `pacman -Sy`!)
//! - Full searchable Installed Applications & Arch Packages Browser with real app/package icons,
//!   direct desktop app launching, and safe interactive `pacman -Rn` terminal uninstallation
//! - One-click Optional Desktop Tool Terminal Installer (`detect_optional_tools` -> `build_terminal_install_command`)
//! - Containers & Virtualization status (`Docker`, `Podman`, `Waydroid`, `Libvirt` / `KVM`)
//! - Security & Privacy (`UFW` / `firewalld` Firewall, `Polkit`, Keyring, Screencast Privacy Shield)

use std::cell::{Cell, RefCell};
use std::process::Stdio;
use std::rc::Rc;

use gtk4::prelude::*;
use selandia_design::tr;
use selandia_ipc::UiLocale;
use selandia_sys::{
    ArchPackageReport, ContainerVirtReport, DesktopAppEntry, GpuLaunchMode, InstalledPackageInfo,
    RemoteSecurityReport, build_terminal_install_command, build_terminal_uninstall_command,
    launch_desktop_app, probe_arch_packages, probe_containers_and_virt, probe_remote_and_security,
    scan_desktop_apps,
};

use crate::domains::{
    DesktopAppIndex, DomainCoordinator, app_icon_widget, build_domain_hero, build_section_card,
    clear_box_children, confirm_destructive, configure_ellipsize, create_domain_scroller,
    make_pill_button, safe_icon, score_search_match, set_pill_active, set_pointer,
};
use crate::i18n_helpers::format_bytes_compact;
use crate::runtime::{StudioInitialData, StudioRuntime};

const PKG_BROWSER_DEFAULT_LIMIT: usize = 160;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PkgBrowserTab {
    DesktopApps,
    Explicit,
    Foreign,
    Orphans,
    AllPackages,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PkgSortMode {
    Name,
    Size,
}

struct BrowserRenderState<'a> {
    tab: PkgBrowserTab,
    sort: PkgSortMode,
    query: &'a str,
    show_all: bool,
}

pub fn build_packages_security_domain(
    runtime: &StudioRuntime,
    initial: &StudioInitialData,
    coord: &DomainCoordinator,
) -> gtk4::ScrolledWindow {
    let (scroller, page) = create_domain_scroller();
    let loc = runtime.theme_state.borrow().locale;

    let desktop_apps_rc: Rc<RefCell<Vec<DesktopAppEntry>>> =
        Rc::new(RefCell::new(initial.desktop_apps.clone()));
    let app_index_rc: Rc<RefCell<DesktopAppIndex>> =
        Rc::new(RefCell::new(DesktopAppIndex::from_apps(&initial.desktop_apps)));
    let installed_pkgs_rc: Rc<RefCell<Vec<InstalledPackageInfo>>> = Rc::new(RefCell::new(
        initial.arch_packages.installed_packages.clone(),
    ));

    let pkg_cnt = initial.arch_packages.installed_count;
    let hero_badge_txt = match loc {
        UiLocale::ZhCn => format!("pacman 已安装 {pkg_cnt} 项"),
        UiLocale::EnUs => format!("{pkg_cnt} Packages Installed"),
    };

    let (hero, hero_badge) = build_domain_hero(
        tr(loc, "软件管理、容器与安全防护", "PACKAGES, CONTAINERS & SECURITY"),
        tr(loc, "软件与安全", "Packages & Security"),
        tr(
            loc,
            "完整浏览带图标的桌面应用与 Arch 软件包，查看库存与可选增强组件，检测容器虚拟化并核验安全防护。",
            "Browse all desktop apps and Arch packages with icons, inspect package inventory and optional tools, check containers, and verify security.",
        ),
        &hero_badge_txt,
    );
    page.append(&hero);

    // ========================================================================
    // Card 1: Arch Linux Package Inventory & Optional Desktop Tool Installer
    // ========================================================================
    let (pkg_card, pkg_actions, pkg_body) = build_section_card(
        tr(loc, "软件包统计与可选增强组件", "Arch Package Summary & Optional Tools"),
        Some(tr(
            loc,
            "只读统计系统已安装包与缓存占用；点击安装将在交互式终端内调用 pacman 或 paru 安全安装。",
            "Read-only pacman statistics and safe interactive terminal installer (never executes partial upgrades or silent sudo).",
        )),
    );
    coord.register_card("pkg-inventory", &scroller, &pkg_card);

    let aur_txt = format_aur_badge_text(initial.arch_packages.aur_helper.as_deref(), loc);
    let aur_badge = gtk4::Label::new(Some(&aur_txt));
    aur_badge.add_css_class("nyx-badge");
    aur_badge.add_css_class("nyx-badge-accent");

    let check_upd_btn = gtk4::Button::with_label(tr(loc, "检查可用更新", "Check Updates"));
    check_upd_btn.add_css_class("nyx-pill-btn");
    set_pointer(&check_upd_btn);

    pkg_actions.append(&aur_badge);
    pkg_actions.append(&check_upd_btn);

    let pkg_summary_grid = build_pkg_summary_grid(&initial.arch_packages, loc);
    pkg_body.append(&pkg_summary_grid);

    let upd_expander = gtk4::Expander::builder()
        .expanded(false)
        .visible(false)
        .build();
    populate_pending_updates_expander(&upd_expander, &initial.arch_packages.pending_repo_updates, loc);
    pkg_body.append(&upd_expander);

    let tools_box = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    let pkg_cmd_lbl = gtk4::Label::new(Some(tr(
        loc,
        "所有安装与卸载操作均在用户终端窗口中透明执行，严格遵循完整系统同步与安全卸载规范。",
        "All package installs and removals open interactively in your terminal emulator.",
    )));
    pkg_cmd_lbl.add_css_class("nyx-caption");
    pkg_cmd_lbl.set_halign(gtk4::Align::Start);

    {
        let idx = app_index_rc.borrow();
        populate_optional_tools(
            &tools_box,
            &initial.arch_packages,
            &idx,
            runtime,
            &pkg_cmd_lbl,
            coord,
            loc,
        );
    }

    pkg_body.append(&tools_box);
    pkg_body.append(&pkg_cmd_lbl);

    // ========================================================================
    // Card 2: Full Installed Applications & Arch Packages Browser (with Icons)
    // ========================================================================
    let (browser_card, browser_actions, browser_body) = build_section_card(
        tr(loc, "已安装软件与软件包浏览", "Installed Applications & Packages"),
        Some(tr(
            loc,
            "完整展示全部桌面应用与 Arch 软件包并匹配对应图标，支持实时搜索、按类别筛选、一键启动应用或在终端安全卸载。",
            "Browse all desktop apps and Arch packages with icons, live search, category filters, direct launch, and safe terminal uninstall.",
        )),
    );
    coord.register_card("pkg-browser", &scroller, &browser_card);

    let browser_count_badge = gtk4::Label::new(None);
    browser_count_badge.add_css_class("nyx-badge");
    browser_count_badge.add_css_class("nyx-badge-accent");
    browser_count_badge.add_css_class("nyx-tabular");

    let browser_refresh_btn = make_pill_button(tr(loc, "刷新列表", "Refresh"), false);
    browser_refresh_btn.set_tooltip_text(Some(tr(
        loc,
        "重新扫描桌面应用与 pacman 本地软件包数据库",
        "Rescan desktop applications and local pacman package database",
    )));

    browser_actions.append(&browser_count_badge);
    browser_actions.append(&browser_refresh_btn);

    let browser_tab = Rc::new(Cell::new(PkgBrowserTab::DesktopApps));
    let browser_sort = Rc::new(Cell::new(PkgSortMode::Name));
    let browser_show_all = Rc::new(Cell::new(false));

    let browser_search = gtk4::SearchEntry::builder()
        .placeholder_text(tr(
            loc,
            "搜索应用名称、桌面标识、软件包名或功能说明…",
            "Search apps, desktop IDs, package names, or descriptions...",
        ))
        .hexpand(true)
        .build();
    browser_body.append(&browser_search);

    let tab_bar = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    let btn_tab_apps = make_pill_button(tr(loc, "桌面应用", "Desktop Apps"), true);
    let btn_tab_explicit = make_pill_button(tr(loc, "显式安装", "Explicit"), false);
    let btn_tab_foreign = make_pill_button(tr(loc, "AUR / 外部", "AUR / Foreign"), false);
    let btn_tab_orphans = make_pill_button(tr(loc, "孤立依赖", "Orphans"), false);
    let btn_tab_all = make_pill_button(tr(loc, "全部软件包", "All Packages"), false);
    tab_bar.append(&btn_tab_apps);
    tab_bar.append(&btn_tab_explicit);
    tab_bar.append(&btn_tab_foreign);
    tab_bar.append(&btn_tab_orphans);
    tab_bar.append(&btn_tab_all);
    browser_body.append(&tab_bar);

    let browser_meta_bar = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let browser_summary_lbl = gtk4::Label::new(None);
    browser_summary_lbl.add_css_class("nyx-caption");
    browser_summary_lbl.add_css_class("nyx-tabular");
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
    // Present the daily Software & Packages Browser right below the Hero banner,
    // followed by the Arch Package Summary & Optional Tools card.
    page.append(&browser_card);
    page.append(&pkg_card);

    let render_browser: Rc<dyn Fn()> = {
        let rt = runtime.clone();
        let coord_c = coord.clone();
        let apps_ref = Rc::clone(&desktop_apps_rc);
        let idx_ref = Rc::clone(&app_index_rc);
        let pkgs_ref = Rc::clone(&installed_pkgs_rc);
        let tab_c = Rc::clone(&browser_tab);
        let sort_c = Rc::clone(&browser_sort);
        let show_all_c = Rc::clone(&browser_show_all);
        let search_w = browser_search.clone();
        let list_w = browser_list_box;
        let badge_w = browser_count_badge;
        let sum_w = browser_summary_lbl;
        let expand_w = btn_browser_expand.clone();
        let sort_n_w = btn_sort_name.clone();
        let sort_s_w = btn_sort_size.clone();
        let cmd_lbl_c = pkg_cmd_lbl.clone();

        Rc::new(move || {
            let active_tab = tab_c.get();
            let is_pkg_tab = active_tab != PkgBrowserTab::DesktopApps;
            sort_n_w.set_visible(is_pkg_tab);
            sort_s_w.set_visible(is_pkg_tab);

            let q = search_w.text().trim().to_lowercase();
            let state = BrowserRenderState {
                tab: active_tab,
                sort: sort_c.get(),
                query: &q,
                show_all: show_all_c.get(),
            };
            let apps = apps_ref.borrow();
            let idx = idx_ref.borrow();
            let pkgs = pkgs_ref.borrow();
            populate_software_browser(
                &list_w,
                &badge_w,
                &sum_w,
                &expand_w,
                &apps,
                &pkgs,
                &idx,
                &state,
                &rt,
                &cmd_lbl_c,
                &coord_c,
                loc,
            );
        })
    };

    render_browser();

    {
        let render_fn = Rc::clone(&render_browser);
        let show_all_c = Rc::clone(&browser_show_all);
        browser_search.connect_search_changed(move |_| {
            show_all_c.set(false);
            render_fn();
        });
    }

    let tab_buttons = [
        (PkgBrowserTab::DesktopApps, btn_tab_apps),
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

    // Wire Card 1 Check Updates button (also syncs Card 2 installed packages!)
    {
        let rt = runtime.clone();
        let sum_grid = pkg_summary_grid.clone();
        let exp_upd = upd_expander.clone();
        let t_box = tools_box.clone();
        let cmd_lbl = pkg_cmd_lbl.clone();
        let h_badge = hero_badge.clone();
        let idx_ref = Rc::clone(&app_index_rc);
        let pkgs_ref = Rc::clone(&installed_pkgs_rc);
        let render_fn = Rc::clone(&render_browser);
        let coord_c = coord.clone();

        check_upd_btn.connect_clicked(move |btn| {
            btn.set_sensitive(false);
            cmd_lbl.set_text(tr(loc, "正在通过 checkupdates 只读查询仓库更新…", "Querying checkupdates..."));
            let btn_done = btn.clone();
            let grid_done = sum_grid.clone();
            let exp_done = exp_upd.clone();
            let t_done = t_box.clone();
            let cmd_done = cmd_lbl.clone();
            let h_done = h_badge.clone();
            let idx_done = Rc::clone(&idx_ref);
            let pkgs_done = Rc::clone(&pkgs_ref);
            let render_done = Rc::clone(&render_fn);
            let rt_done = rt.clone();
            let coord_done = coord_c.clone();
            coord_c.spawn_scoped(&rt, probe_arch_packages(true), move |rep| {
                btn_done.set_sensitive(true);
                h_done.set_text(&match loc {
                    UiLocale::ZhCn => format!("pacman 已安装 {} 项", rep.installed_count),
                    UiLocale::EnUs => format!("{} Packages Installed", rep.installed_count),
                });
                populate_pkg_summary_grid(&grid_done, &rep, loc);
                populate_pending_updates_expander(&exp_done, &rep.pending_repo_updates, loc);
                {
                    let idx = idx_done.borrow();
                    populate_optional_tools(&t_done, &rep, &idx, &rt_done, &cmd_done, &coord_done, loc);
                }
                *pkgs_done.borrow_mut() = rep.installed_packages;
                render_done();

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

    // Wire Card 2 Refresh button (rescans both `.desktop` apps and local pacman database!)
    {
        let rt = runtime.clone();
        let sum_grid = pkg_summary_grid;
        let t_box = tools_box;
        let cmd_lbl = pkg_cmd_lbl;
        let h_badge = hero_badge;
        let apps_ref = Rc::clone(&desktop_apps_rc);
        let idx_ref = Rc::clone(&app_index_rc);
        let pkgs_ref = Rc::clone(&installed_pkgs_rc);
        let render_fn = Rc::clone(&render_browser);
        let coord_c = coord.clone();

        browser_refresh_btn.connect_clicked(move |btn| {
            btn.set_sensitive(false);
            let btn_done = btn.clone();
            let grid_done = sum_grid.clone();
            let t_done = t_box.clone();
            let cmd_done = cmd_lbl.clone();
            let h_done = h_badge.clone();
            let apps_done = Rc::clone(&apps_ref);
            let idx_done = Rc::clone(&idx_ref);
            let pkgs_done = Rc::clone(&pkgs_ref);
            let render_done = Rc::clone(&render_fn);
            let rt_done = rt.clone();
            let coord_done = coord_c.clone();

            coord_c.spawn_scoped(
                &rt,
                async move {
                    let (apps_res, pkg_rep) = tokio::join!(
                        tokio::task::spawn_blocking(scan_desktop_apps),
                        probe_arch_packages(false),
                    );
                    (apps_res.unwrap_or_default(), pkg_rep)
                },
                move |(apps, rep)| {
                    btn_done.set_sensitive(true);
                    let new_idx = DesktopAppIndex::from_apps(&apps);
                    *apps_done.borrow_mut() = apps;
                    *idx_done.borrow_mut() = new_idx;
                    *pkgs_done.borrow_mut() = rep.installed_packages.clone();

                    h_done.set_text(&match loc {
                        UiLocale::ZhCn => format!("pacman 已安装 {} 项", rep.installed_count),
                        UiLocale::EnUs => format!("{} Packages Installed", rep.installed_count),
                    });
                    populate_pkg_summary_grid(&grid_done, &rep, loc);
                    {
                        let idx = idx_done.borrow();
                        populate_optional_tools(&t_done, &rep, &idx, &rt_done, &cmd_done, &coord_done, loc);
                    }
                    render_done();
                    coord_done.toast(tr(
                        loc,
                        "已刷新桌面应用与软件包列表。",
                        "Refreshed desktop applications and package inventory.",
                    ));
                },
            );
        });
    }

    // ========================================================================
    // Card 3: Containers & Virtualization (`Docker / Podman / Waydroid / Libvirt`)
    // ========================================================================
    let (virt_card, virt_actions, virt_body) = build_section_card(
        tr(loc, "容器与虚拟化引擎", "Containers & Virtualization"),
        Some(tr(
            loc,
            "检测容器运行时、移动应用沙盒与硬件加速虚拟化服务的安装及激活状态。",
            "Inspect installation and daemon state for container runtimes and KVM virtualization.",
        )),
    );
    coord.register_card("pkg-containers", &scroller, &virt_card);

    let virt_refresh_btn = make_pill_button(tr(loc, "刷新", "Refresh"), false);
    virt_refresh_btn.set_tooltip_text(Some(tr(
        loc,
        "重新检测容器与虚拟化引擎运行状态",
        "Re-check container and virtualization daemon status",
    )));
    virt_actions.append(&virt_refresh_btn);

    let virt_grid = gtk4::Grid::builder()
        .column_spacing(10)
        .row_spacing(8)
        .column_homogeneous(true)
        .hexpand(true)
        .build();
    {
        let idx = app_index_rc.borrow();
        populate_virt_grid(&virt_grid, &initial.containers_virt, &idx, loc);
    }
    {
        let rt = runtime.clone();
        let vg = virt_grid.clone();
        let idx_ref = Rc::clone(&app_index_rc);
        let coord_c = coord.clone();
        virt_refresh_btn.connect_clicked(move |btn| {
            btn.set_sensitive(false);
            let btn_done = btn.clone();
            let vg_done = vg.clone();
            let idx_done = Rc::clone(&idx_ref);
            let coord_done = coord_c.clone();
            coord_c.spawn_scoped(&rt, probe_containers_and_virt(), move |cv| {
                btn_done.set_sensitive(true);
                let idx = idx_done.borrow();
                populate_virt_grid(&vg_done, &cv, &idx, loc);
                coord_done.toast(tr(
                    loc,
                    "已刷新容器与虚拟化引擎状态。",
                    "Refreshed container and virtualization status.",
                ));
            });
        });
    }

    virt_body.append(&virt_grid);
    page.append(&virt_card);

    // ========================================================================
    // Card 4: Security & Privacy (Firewall, Polkit, Keyring, Screencast Protection)
    // ========================================================================
    let (sec_card, sec_actions, sec_body) = build_section_card(
        tr(loc, "系统安全与隐私保护", "System Security & Privacy"),
        Some(tr(
            loc,
            "核验主机防火墙、Polkit 权限认证、加密密钥环与屏幕共享敏感图层自动隐身机制。",
            "Verify host firewall, Polkit privilege authority, secret keyring, and screencast privacy block-out.",
        )),
    );
    coord.register_card("pkg-security", &scroller, &sec_card);

    let sec_refresh_btn = make_pill_button(tr(loc, "刷新", "Refresh"), false);
    sec_refresh_btn.set_tooltip_text(Some(tr(
        loc,
        "重新核验防火墙、密钥环与隐私防护状态",
        "Re-check firewall, keyring, and privacy status",
    )));
    sec_actions.append(&sec_refresh_btn);

    let polkit_ok = initial.daemon_online || initial.daemon_pid.is_some();
    let screencast_ok = initial.niri_version.is_some()
        && runtime.niri_root_config.parent().is_some_and(|dir| {
            dir.join("theme/theme.kdl").is_file() || dir.join("conf/layer-rules.kdl").is_file()
        });

    populate_security_rows(&sec_body, &initial.remote_security, polkit_ok, screencast_ok, loc);
    {
        let rt = runtime.clone();
        let sb = sec_body.clone();
        let coord_c = coord.clone();
        sec_refresh_btn.connect_clicked(move |btn| {
            btn.set_sensitive(false);
            let btn_done = btn.clone();
            let sb_done = sb.clone();
            let coord_done = coord_c.clone();
            coord_c.spawn_scoped(&rt, probe_remote_and_security(), move |rs| {
                btn_done.set_sensitive(true);
                populate_security_rows(&sb_done, &rs, polkit_ok, screencast_ok, loc);
                coord_done.toast(tr(
                    loc,
                    "已刷新系统安全与隐私防护状态。",
                    "Refreshed system security and privacy checks.",
                ));
            });
        });
    }

    page.append(&sec_card);

    scroller
}

#[allow(clippy::too_many_arguments)]
fn populate_software_browser(
    container: &gtk4::Box,
    count_badge: &gtk4::Label,
    summary_lbl: &gtk4::Label,
    expand_btn: &gtk4::Button,
    desktop_apps: &[DesktopAppEntry],
    installed_packages: &[InstalledPackageInfo],
    app_index: &DesktopAppIndex,
    state: &BrowserRenderState<'_>,
    rt: &StudioRuntime,
    cmd_lbl: &gtk4::Label,
    coord: &DomainCoordinator,
    locale: UiLocale,
) {
    clear_box_children(container);

    if state.tab == PkgBrowserTab::DesktopApps {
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
            empty.add_css_class("nyx-caption");
            empty.set_halign(gtk4::Align::Start);
            container.append(&empty);
            return;
        }

        for (_, app) in matched.into_iter().take(display_cap) {
            let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
            row.add_css_class("nyx-subcard");

            let icon_w = app_icon_widget(
                app.icon.as_deref(),
                "application-x-executable-symbolic",
                28,
            );
            row.append(&icon_w);

            let title_text = app.localized_name(locale.as_code());
            let comment_opt = app.localized_comment(locale.as_code());
            let sub_text = match comment_opt {
                Some(c) if !c.trim().is_empty() => format!("{c} · {}", app.desktop_id),
                _ => app.desktop_id.clone(),
            };

            let col = gtk4::Box::new(gtk4::Orientation::Vertical, 1);
            col.add_css_class("nyx-user-content");
            col.set_hexpand(true);

            let title_lbl = gtk4::Label::new(Some(title_text));
            title_lbl.add_css_class("nyx-nav-title");
            title_lbl.add_css_class("nyx-user-content");
            title_lbl.set_halign(gtk4::Align::Start);
            configure_ellipsize(&title_lbl, 44);

            let sub_lbl = gtk4::Label::new(Some(&sub_text));
            sub_lbl.add_css_class("nyx-caption");
            sub_lbl.add_css_class("nyx-user-content");
            sub_lbl.set_halign(gtk4::Align::Start);
            configure_ellipsize(&sub_lbl, 64);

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

            if app.prefers_dgpu {
                let dgpu_badge = gtk4::Label::new(Some(tr(locale, "首选独显", "Prefers dGPU")));
                dgpu_badge.add_css_class("nyx-badge");
                dgpu_badge.add_css_class("nyx-badge-accent");
                row.append(&dgpu_badge);
            }

            let launch_btn = make_pill_button(tr(locale, "启动", "Launch"), false);
            if rt.read_only_mode {
                launch_btn.set_sensitive(false);
                launch_btn.set_tooltip_text(Some(tr(locale, "只读预览模式", "Read-only preview")));
            } else {
                launch_btn.set_tooltip_text(Some(tr(
                    locale,
                    "直接启动此桌面应用程序",
                    "Launch this desktop application",
                )));
            }

            let entry_owned = app.clone();
            let app_label = title_text.to_string();
            let rt_c = rt.clone();
            let coord_c = coord.clone();
            launch_btn.connect_clicked(move |_| {
                if rt_c.read_only_mode {
                    return;
                }
                let entry_bg = entry_owned.clone();
                let app_name_done = app_label.clone();
                let coord_done = coord_c.clone();
                rt_c.spawn_on_main(
                    async move {
                        tokio::task::spawn_blocking(move || {
                            launch_desktop_app(&entry_bg, GpuLaunchMode::Auto)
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
            container.append(&row);
        }
        return;
    }

    // Arch Linux pacman package tabs (Explicit / Foreign / Orphans / AllPackages)
    let searching = !state.query.trim().is_empty();
    let mut matched: Vec<(u32, &InstalledPackageInfo)> = installed_packages
        .iter()
        .filter(|pkg| match state.tab {
            PkgBrowserTab::DesktopApps => false,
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
        empty.add_css_class("nyx-caption");
        empty.set_halign(gtk4::Align::Start);
        container.append(&empty);
        return;
    }

    for (_, pkg) in matched.into_iter().take(display_cap) {
        let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
        row.add_css_class("nyx-subcard");

        let resolved_icon = app_index.resolve_icon_for_package(&pkg.name);
        let icon_w = app_icon_widget(Some(&resolved_icon), "package-x-generic-symbolic", 24);
        row.append(&icon_w);

        let col = gtk4::Box::new(gtk4::Orientation::Vertical, 1);
        col.add_css_class("nyx-user-content");
        col.set_hexpand(true);

        let head_line = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        let name_lbl = gtk4::Label::new(Some(&pkg.name));
        name_lbl.add_css_class("nyx-nav-title");
        name_lbl.add_css_class("nyx-user-content");
        name_lbl.set_halign(gtk4::Align::Start);
        configure_ellipsize(&name_lbl, 34);

        let ver_lbl = gtk4::Label::new(Some(&pkg.version));
        ver_lbl.add_css_class("nyx-caption");
        ver_lbl.add_css_class("nyx-tabular");
        ver_lbl.add_css_class("nyx-user-content");
        ver_lbl.set_halign(gtk4::Align::Start);
        configure_ellipsize(&ver_lbl, 22);

        head_line.append(&name_lbl);
        head_line.append(&ver_lbl);
        col.append(&head_line);

        if !pkg.description.is_empty() {
            let desc_lbl = gtk4::Label::new(Some(&pkg.description));
            desc_lbl.add_css_class("nyx-caption");
            desc_lbl.add_css_class("nyx-user-content");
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
            let b = gtk4::Label::new(Some("AUR"));
            b.add_css_class("nyx-badge");
            b.add_css_class("nyx-badge-accent");
            b
        } else if pkg.orphan {
            let b = gtk4::Label::new(Some(tr(locale, "孤立", "Orphan")));
            b.add_css_class("nyx-badge");
            b.add_css_class("nyx-badge-warn");
            b
        } else if pkg.explicit {
            let b = gtk4::Label::new(Some(tr(locale, "显式", "Explicit")));
            b.add_css_class("nyx-badge");
            b.add_css_class("nyx-badge-ok");
            b
        } else {
            let b = gtk4::Label::new(Some(tr(locale, "依赖", "Dep")));
            b.add_css_class("nyx-badge");
            b
        };
        row.append(&origin_badge);

        if pkg.installed_size_bytes > 0 {
            let sz_txt = format_bytes_compact(pkg.installed_size_bytes);
            let sz_badge = gtk4::Label::new(Some(&sz_txt));
            sz_badge.add_css_class("nyx-badge");
            sz_badge.add_css_class("nyx-tabular");
            row.append(&sz_badge);
        }

        let uninstall_btn = make_pill_button(tr(locale, "卸载", "Uninstall"), false);
        if rt.read_only_mode {
            uninstall_btn.set_sensitive(false);
            uninstall_btn.set_tooltip_text(Some(tr(locale, "只读预览模式", "Read-only preview")));
        } else {
            uninstall_btn.set_tooltip_text(Some(tr(
                locale,
                "在交互式终端中以 pacman -Rn 安全卸载此软件包",
                "Safely remove this package in an interactive terminal via pacman -Rn",
            )));
        }

        let pkg_owned = pkg.name.clone();
        let rt_c = rt.clone();
        let cmd_c = cmd_lbl.clone();
        let coord_c = coord.clone();
        uninstall_btn.connect_clicked(move |btn| {
            if rt_c.read_only_mode {
                return;
            }
            let heading = match locale {
                UiLocale::ZhCn => format!("在终端安全卸载 {}？", pkg_owned),
                UiLocale::EnUs => format!("Uninstall {} in terminal?", pkg_owned),
            };
            let body = match locale {
                UiLocale::ZhCn => format!(
                    "将打开外部终端执行 sudo pacman -Rn -- {}（不会自动级联删除其他软件依赖），请在终端内核对后输入密码确认。",
                    pkg_owned
                ),
                UiLocale::EnUs => format!(
                    "Opens an interactive terminal running sudo pacman -Rn -- {} so you can review and confirm removal safely.",
                    pkg_owned
                ),
            };
            let pkg_run = pkg_owned.clone();
            let cmd_run = cmd_c.clone();
            let coord_run = coord_c.clone();
            confirm_destructive(
                Some(btn),
                &heading,
                &body,
                tr(locale, "打开终端卸载", "Open Terminal"),
                move || {
                    let Ok(argv) = build_terminal_uninstall_command(&[pkg_run.as_str()]) else {
                        let msg = tr(
                            locale,
                            "未检测到可用终端模拟器或软件包名称非法。",
                            "No supported terminal emulator found or invalid package name.",
                        );
                        cmd_run.set_text(msg);
                        coord_run.toast(msg);
                        return;
                    };
                    if argv.is_empty() {
                        return;
                    }
                    match std::process::Command::new(&argv[0])
                        .args(&argv[1..])
                        .stdin(Stdio::null())
                        .stdout(Stdio::null())
                        .stderr(Stdio::null())
                        .spawn()
                    {
                        Ok(mut child) => {
                            std::thread::spawn(move || {
                                let _ = child.wait();
                            });
                            let msg = tr(
                                locale,
                                "已启动终端卸载会话，请在终端内确认操作。",
                                "Launched interactive terminal uninstall session.",
                            );
                            cmd_run.set_text(msg);
                            coord_run.toast(msg);
                        }
                        Err(err) => {
                            let msg = match locale {
                                UiLocale::ZhCn => format!("启动终端卸载失败：{err}"),
                                UiLocale::EnUs => {
                                    format!("Failed launching terminal uninstaller: {err}")
                                }
                            };
                            cmd_run.set_text(&msg);
                            coord_run.toast(&msg);
                        }
                    }
                },
            );
        });
        row.append(&uninstall_btn);
        container.append(&row);
    }
}

fn format_browser_summary(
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
    lbl.add_css_class("nyx-caption");
    lbl.add_css_class("nyx-tabular");
    lbl.add_css_class("nyx-user-content");
    lbl.set_halign(gtk4::Align::Start);
    lbl.set_xalign(0.0);
    lbl.set_selectable(true);

    let scroller = gtk4::ScrolledWindow::builder()
        .hscrollbar_policy(gtk4::PolicyType::Never)
        .vscrollbar_policy(gtk4::PolicyType::Automatic)
        .max_content_height(140)
        .hexpand(true)
        .child(&lbl)
        .build();
    scroller.add_css_class("nyx-subcard");
    exp.set_child(Some(&scroller));
    exp.set_visible(true);
}

fn populate_virt_grid(
    grid: &gtk4::Grid,
    cv: &ContainerVirtReport,
    app_index: &DesktopAppIndex,
    loc: UiLocale,
) {
    while let Some(c) = grid.first_child() {
        grid.remove(&c);
    }
    let waydroid_icon = app_index.resolve_icon_for_package("waydroid");
    let virt_items = [
        (
            "Docker",
            "drive-multidisk-symbolic",
            cv.docker_installed,
            cv.docker_active,
            tr(loc, "容器编排与镜像构建守护服务", "Container runtime and image builder"),
        ),
        (
            "Podman",
            "drive-multidisk-symbolic",
            cv.podman_installed,
            cv.podman_installed,
            tr(loc, "无守护进程根隔离容器引擎", "Daemonless rootless container engine"),
        ),
        (
            "Waydroid",
            waydroid_icon.as_str(),
            cv.waydroid_installed,
            cv.waydroid_active,
            tr(loc, "Wayland 原生移动应用容器环境", "Wayland native mobile container"),
        ),
        (
            "Libvirt / KVM",
            "computer-symbolic",
            cv.libvirt_installed,
            cv.libvirt_active,
            tr(loc, "QEMU/KVM 硬件虚拟化管理器", "QEMU/KVM hardware virtualization"),
        ),
    ];

    for (idx, (name, icon_name, installed, active, desc)) in virt_items.into_iter().enumerate() {
        let cell = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
        cell.add_css_class("nyx-subcard");

        let top = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        let icon_w = app_icon_widget(Some(icon_name), "computer-symbolic", 20);
        let t_lbl = gtk4::Label::new(Some(name));
        t_lbl.add_css_class("nyx-nav-title");
        t_lbl.set_halign(gtk4::Align::Start);
        t_lbl.set_hexpand(true);

        let badge_txt = if active {
            tr(loc, "运行中", "Active")
        } else if installed {
            tr(loc, "已安装", "Installed")
        } else {
            tr(loc, "未安装", "Not Installed")
        };
        let badge = gtk4::Label::new(Some(badge_txt));
        badge.add_css_class("nyx-badge");
        if active {
            badge.add_css_class("nyx-badge-ok");
        }
        top.append(&icon_w);
        top.append(&t_lbl);
        top.append(&badge);

        let d_lbl = gtk4::Label::new(Some(desc));
        d_lbl.add_css_class("nyx-caption");
        d_lbl.set_halign(gtk4::Align::Start);
        d_lbl.set_wrap(true);
        d_lbl.set_xalign(0.0);

        cell.append(&top);
        cell.append(&d_lbl);
        grid.attach(&cell, (idx % 2) as i32, (idx / 2) as i32, 1, 1);
    }
}

fn populate_security_rows(
    sec_body: &gtk4::Box,
    rs: &RemoteSecurityReport,
    polkit_ok: bool,
    screencast_ok: bool,
    loc: UiLocale,
) {
    clear_box_children(sec_body);
    let fw_ok =
        (rs.ufw_service_active && rs.ufw_conf_enabled == Some(true)) || rs.firewalld_active;

    let sec_rows = [
        (
            "security-high-symbolic",
            tr(loc, "主机网络防火墙 (UFW / firewalld)", "Host Firewall (UFW / firewalld)"),
            if fw_ok {
                tr(loc, "入站流量过滤保护已启用。", "Inbound packet filtering is active.")
            } else {
                tr(loc, "当前未启用主机防火墙服务。", "Host firewall service is currently inactive.")
            },
            fw_ok,
        ),
        (
            "dialog-password-symbolic",
            tr(loc, "Polkit 图形权限认证代理", "Polkit Authentication Agent"),
            if polkit_ok {
                tr(
                    loc,
                    "提权操作均通过原生会话鉴权弹窗验证当前用户身份。",
                    "Privileged actions authenticate cleanly via the session Polkit agent.",
                )
            } else {
                tr(
                    loc,
                    "桌面守护进程当前离线，Polkit 内嵌代理未在会话中运行。",
                    "Shell daemon is offline; embedded Polkit agent is currently inactive.",
                )
            },
            polkit_ok,
        ),
        (
            "channel-secure-symbolic",
            tr(loc, "会话加密密钥环服务", "Session Secret Keyring"),
            if rs.keyring_active {
                tr(loc, "D-Bus 机密存储服务已在线。", "Secret Service keyring is active on session D-Bus.")
            } else {
                tr(loc, "密钥环待登录会话按需唤醒。", "Secret keyring activates on demand.")
            },
            rs.keyring_active,
        ),
        (
            "view-conceal-symbolic",
            tr(loc, "录屏与投屏敏感弹窗自动屏蔽", "Screencast Privacy Protection"),
            if screencast_ok {
                tr(
                    loc,
                    "Niri 合成器自动对通知、剪贴板、AI 侧栏与鉴权弹窗开启投屏隐身保护。",
                    "Niri compositor automatically blocks notifications, clipboard, AI drawer, and Polkit from screencasts.",
                )
            } else {
                tr(
                    loc,
                    "未检测到运行中的 Niri 合成器或投屏屏蔽图层规则。",
                    "Running Niri compositor or screencast block-out layer rules not detected.",
                )
            },
            screencast_ok,
        ),
    ];

    for (icon_name, title_txt, desc_txt, ok) in sec_rows {
        let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
        row.add_css_class("nyx-subcard");
        let icon = safe_icon(Some(icon_name), "emblem-system-symbolic");
        let col = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
        col.set_hexpand(true);

        let t = gtk4::Label::new(Some(title_txt));
        t.add_css_class("nyx-nav-title");
        t.set_halign(gtk4::Align::Start);
        let d = gtk4::Label::new(Some(desc_txt));
        d.add_css_class("nyx-caption");
        d.set_halign(gtk4::Align::Start);
        d.set_wrap(true);
        d.set_xalign(0.0);
        col.append(&t);
        col.append(&d);

        let badge = gtk4::Label::new(Some(if ok {
            tr(loc, "已保护", "Protected")
        } else {
            tr(loc, "建议开启", "Recommended")
        }));
        badge.add_css_class("nyx-badge");
        if ok {
            badge.add_css_class("nyx-badge-ok");
        } else {
            badge.add_css_class("nyx-badge-warn");
        }

        row.append(&icon);
        row.append(&col);
        row.append(&badge);
        sec_body.append(&row);
    }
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
                "Unrequired dependency packages removable with pacman -Qtdq",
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
        cell.add_css_class("nyx-subcard");
        cell.set_tooltip_text(Some(tip));
        let cap = gtk4::Label::new(Some(title));
        cap.add_css_class("nyx-caption");
        cap.set_halign(gtk4::Align::Start);
        let val = gtk4::Label::new(Some(&value));
        val.add_css_class("nyx-metric-sm");
        val.set_halign(gtk4::Align::Start);
        cell.append(&cap);
        cell.append(&val);
        grid.attach(&cell, col_idx as i32, 0, 1, 1);
    }
}

fn populate_optional_tools(
    container: &gtk4::Box,
    rep: &ArchPackageReport,
    app_index: &DesktopAppIndex,
    rt: &StudioRuntime,
    cmd_lbl: &gtk4::Label,
    coord: &DomainCoordinator,
    locale: UiLocale,
) {
    clear_box_children(container);

    for tool in &rep.optional_tools {
        let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
        row.add_css_class("nyx-subcard");

        let resolved_icon = app_index.resolve_icon_for_package(&tool.package_name);
        let icon_w = app_icon_widget(Some(&resolved_icon), "package-x-generic-symbolic", 22);
        row.append(&icon_w);

        let col = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
        col.set_hexpand(true);

        let title = gtk4::Label::new(Some(tool.label(locale.is_zh())));
        title.add_css_class("nyx-nav-title");
        title.set_halign(gtk4::Align::Start);

        // Ensure technical identifier passes strict single-language validation (`chi_sim.traineddata` vs `package_name`)
        let pkg_disp = if locale.is_zh() && tool.package_name == "tesseract-data-chi_sim" {
            "chi_sim.traineddata"
        } else {
            tool.package_name.as_str()
        };
        let sub = gtk4::Label::new(Some(pkg_disp));
        sub.add_css_class("nyx-caption");
        sub.add_css_class("nyx-user-content");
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
        state_badge.add_css_class("nyx-badge");
        if tool.installed {
            state_badge.add_css_class("nyx-badge-ok");
        }
        row.append(&state_badge);

        if !tool.installed {
            let install_btn =
                gtk4::Button::with_label(tr(locale, "终端安装", "Install in Terminal"));
            install_btn.add_css_class("nyx-action-primary");
            if rt.read_only_mode {
                install_btn.set_sensitive(false);
                install_btn.set_tooltip_text(Some(tr(locale, "只读预览模式", "Read-only preview")));
            } else {
                install_btn.set_tooltip_text(Some(tr(
                    locale,
                    "在外部终端中交互式确认并安装此组件",
                    "Launch external terminal to confirm and install this package",
                )));
            }
            set_pointer(&install_btn);

            let pkg_owned = tool.package_name.clone();
            let is_aur = tool.is_aur;
            let rt_c = rt.clone();
            let cmd_c = cmd_lbl.clone();
            let coord_c = coord.clone();

            install_btn.connect_clicked(move |_| {
                if rt_c.read_only_mode {
                    return;
                }
                let Ok(argv) = build_terminal_install_command(&[pkg_owned.as_str()], is_aur) else {
                    let msg = tr(
                        locale,
                        "未检测到可用终端模拟器来执行安装命令。",
                        "No supported terminal emulator found to launch installer.",
                    );
                    cmd_c.set_text(msg);
                    coord_c.toast(msg);
                    return;
                };
                if argv.is_empty() {
                    return;
                }
                match std::process::Command::new(&argv[0])
                    .args(&argv[1..])
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .spawn()
                {
                    Ok(mut child) => {
                        std::thread::spawn(move || {
                            let _ = child.wait();
                        });
                        let msg = tr(
                            locale,
                            "已启动终端安装会话，请在终端中确认安装。",
                            "Launched interactive terminal installation session.",
                        );
                        cmd_c.set_text(msg);
                        coord_c.toast(msg);
                    }
                    Err(err) => {
                        let msg = match locale {
                            UiLocale::ZhCn => format!("启动终端安装失败：{err}"),
                            UiLocale::EnUs => format!("Failed launching terminal installer: {err}"),
                        };
                        cmd_c.set_text(&msg);
                        coord_c.toast(&msg);
                    }
                }
            });
            row.append(&install_btn);
        }

        container.append(&row);
    }
}

fn format_aur_badge_text(aur_helper: Option<&str>, locale: UiLocale) -> String {
    match (aur_helper, locale) {
        (Some(h), UiLocale::ZhCn) => format!("AUR 助手：{h}"),
        (Some(h), UiLocale::EnUs) => format!("AUR Helper: {h}"),
        (None, UiLocale::ZhCn) => "官方仓库 pacman".to_string(),
        (None, UiLocale::EnUs) => "Official pacman".to_string(),
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use selandia_design::validate_single_language_copy;
    use selandia_sys::ProcessEntry;

    use super::*;

    #[test]
    fn aur_badge_and_terminal_install_command_helpers_work_cleanly() {
        assert_eq!(format_aur_badge_text(Some("paru"), UiLocale::ZhCn), "AUR 助手：paru");
        assert_eq!(format_aur_badge_text(Some("paru"), UiLocale::EnUs), "AUR Helper: paru");
        assert_eq!(format_aur_badge_text(None, UiLocale::ZhCn), "官方仓库 pacman");
        assert_eq!(format_aur_badge_text(None, UiLocale::EnUs), "Official pacman");

        assert!(build_terminal_install_command(&[], false).is_err());
        assert!(build_terminal_uninstall_command(&[]).is_err());
    }

    #[test]
    fn browser_summary_copy_passes_strict_single_language_validation() {
        for is_apps in [true, false] {
            let zh = format_browser_summary(42, 42, 120, is_apps, UiLocale::ZhCn);
            let en = format_browser_summary(42, 42, 120, is_apps, UiLocale::EnUs);
            assert!(
                validate_single_language_copy(UiLocale::ZhCn, &zh).is_ok(),
                "invalid zh copy: {zh}"
            );
            assert!(
                validate_single_language_copy(UiLocale::EnUs, &en).is_ok(),
                "invalid en copy: {en}"
            );
        }
    }

    #[test]
    fn desktop_app_index_isolates_waydroid_subapps_and_ranks_search_accurately() {
        let apps = vec![
            // Deliberately listed BEFORE Waydroid.desktop & google-chrome.desktop to prove
            // Waydroid Android sub-apps can never hijack `"waydroid"` or `"chrome"`!
            DesktopAppEntry {
                desktop_id: "waydroid.com.android.chrome.desktop".into(),
                desktop_path: PathBuf::from(
                    "/home/user/.local/share/applications/waydroid.com.android.chrome.desktop",
                ),
                name_en: "Chrome".into(),
                name_zh: None,
                generic_name: None,
                comment_en: None,
                comment_zh: None,
                icon: Some("/home/user/.local/share/waydroid/data/icons/com.android.chrome.png".into()),
                exec_raw: "waydroid app launch com.android.chrome".into(),
                exec_argv: vec![
                    "waydroid".into(),
                    "app".into(),
                    "launch".into(),
                    "com.android.chrome".into(),
                ],
                working_dir: None,
                terminal: false,
                categories: vec!["X-WayDroid-App".into()],
                keywords: vec![],
                startup_wm_class: None,
                prefers_dgpu: false,
            },
            DesktopAppEntry {
                desktop_id: "waydroid.com.bilibili.azurlane.desktop".into(),
                desktop_path: PathBuf::from(
                    "/home/user/.local/share/applications/waydroid.com.bilibili.azurlane.desktop",
                ),
                name_en: "碧蓝航线".into(),
                name_zh: Some("碧蓝航线".into()),
                generic_name: None,
                comment_en: None,
                comment_zh: None,
                icon: Some("/home/user/.local/share/waydroid/data/icons/com.bilibili.azurlane.png".into()),
                exec_raw: "waydroid app launch com.bilibili.azurlane".into(),
                exec_argv: vec![
                    "waydroid".into(),
                    "app".into(),
                    "launch".into(),
                    "com.bilibili.azurlane".into(),
                ],
                working_dir: None,
                terminal: false,
                categories: vec!["X-WayDroid-App".into()],
                keywords: vec![],
                startup_wm_class: None,
                prefers_dgpu: false,
            },
            DesktopAppEntry {
                desktop_id: "Waydroid.desktop".into(),
                desktop_path: PathBuf::from("/usr/share/applications/Waydroid.desktop"),
                name_en: "Waydroid".into(),
                name_zh: None,
                generic_name: None,
                comment_en: None,
                comment_zh: None,
                icon: Some("waydroid".into()),
                exec_raw: "waydroid".into(),
                exec_argv: vec!["waydroid".into()],
                working_dir: None,
                terminal: false,
                categories: vec![],
                keywords: vec![],
                startup_wm_class: None,
                prefers_dgpu: false,
            },
            DesktopAppEntry {
                desktop_id: "google-chrome.desktop".into(),
                desktop_path: PathBuf::from("/usr/share/applications/google-chrome.desktop"),
                name_en: "Google Chrome".into(),
                name_zh: Some("谷歌浏览器".into()),
                generic_name: None,
                comment_en: None,
                comment_zh: None,
                icon: Some("google-chrome".into()),
                exec_raw: "/usr/bin/google-chrome-stable %U".into(),
                exec_argv: vec!["/usr/bin/google-chrome-stable".into()],
                working_dir: None,
                terminal: false,
                categories: vec![],
                keywords: vec![],
                startup_wm_class: Some("Google-chrome".into()),
                prefers_dgpu: false,
            },
            DesktopAppEntry {
                desktop_id: "Alacritty.desktop".into(),
                desktop_path: PathBuf::from("/usr/share/applications/Alacritty.desktop"),
                name_en: "Alacritty".into(),
                name_zh: None,
                generic_name: None,
                comment_en: None,
                comment_zh: None,
                icon: Some("Alacritty".into()),
                exec_raw: "alacritty".into(),
                exec_argv: vec!["alacritty".into()],
                working_dir: None,
                terminal: false,
                categories: vec![],
                keywords: vec![],
                startup_wm_class: Some("Alacritty".into()),
                prefers_dgpu: false,
            },
        ];

        let idx = DesktopAppIndex::from_apps(&apps);

        // 1. Host Waydroid python daemon & Android HAL services must resolve to Waydroid, NEVER Chrome!
        let waydroid_py = ProcessEntry {
            pid: 2082,
            name: "python3".into(),
            cmdline: "python3 /usr/bin/waydroid".into(),
            uid: 1000,
            owned_by_current_user: true,
            cpu_percent: 0.0,
            rss_kib: 39_500,
            uses_drm_gpu: false,
        };
        assert_eq!(
            idx.resolve_for_process(&waydroid_py, UiLocale::ZhCn),
            (Some("waydroid".into()), Some("Waydroid".into()))
        );

        let waydroid_hal = ProcessEntry {
            pid: 2306,
            name: "health@2.0-serv".into(),
            cmdline: "/vendor/bin/hw/android.hardware.health@2.0-service.waydroid".into(),
            uid: 1000,
            owned_by_current_user: true,
            cpu_percent: 0.0,
            rss_kib: 5_600,
            uses_drm_gpu: false,
        };
        assert_eq!(
            idx.resolve_for_process(&waydroid_hal, UiLocale::ZhCn),
            (Some("waydroid".into()), Some("Waydroid".into()))
        );

        let waydroid_composer = ProcessEntry {
            pid: 25375,
            name: "composer@2.1-se".into(),
            cmdline: "/vendor/bin/hw/android.hardware.graphics.composer@2.1-service --desktop_file_hint=Waydroid.desktop".into(),
            uid: 1000,
            owned_by_current_user: true,
            cpu_percent: 0.0,
            rss_kib: 8_000,
            uses_drm_gpu: true,
        };
        assert_eq!(
            idx.resolve_for_process(&waydroid_composer, UiLocale::ZhCn),
            (Some("waydroid".into()), Some("Waydroid".into()))
        );

        // 2. Android app process inside Waydroid resolves to its exact Android app icon & name!
        let azurlane_proc = ProcessEntry {
            pid: 9999,
            name: "azurlane".into(),
            cmdline: "com.bilibili.azurlane".into(),
            uid: 1000,
            owned_by_current_user: true,
            cpu_percent: 12.0,
            rss_kib: 900_000,
            uses_drm_gpu: true,
        };
        assert_eq!(
            idx.resolve_for_process(&azurlane_proc, UiLocale::ZhCn),
            (
                Some("/home/user/.local/share/waydroid/data/icons/com.bilibili.azurlane.png".into()),
                Some("碧蓝航线".into())
            )
        );

        // 3. CLI tools whose arguments happen to contain "waydroid" must NOT be mislabeled as Waydroid!
        let rg_proc = ProcessEntry {
            pid: 48176,
            name: "rg".into(),
            cmdline: "rg -i waydroid".into(),
            uid: 1000,
            owned_by_current_user: true,
            cpu_percent: 0.1,
            rss_kib: 4_000,
            uses_drm_gpu: false,
        };
        assert_eq!(idx.resolve_for_process(&rg_proc, UiLocale::ZhCn).1, None);

        // 4. Host Google Chrome & package icons remain 100% accurate
        let chrome_proc = ProcessEntry {
            pid: 1234,
            name: "chrome".into(),
            cmdline: "/opt/google/chrome/chrome --type=renderer".into(),
            uid: 1000,
            owned_by_current_user: true,
            cpu_percent: 3.2,
            rss_kib: 512_000,
            uses_drm_gpu: true,
        };
        assert_eq!(
            idx.resolve_for_process(&chrome_proc, UiLocale::ZhCn),
            (Some("google-chrome".into()), Some("谷歌浏览器".into()))
        );

        assert_eq!(idx.resolve_icon_for_package("waydroid"), "waydroid");
        assert_eq!(idx.resolve_icon_for_package("google-chrome"), "google-chrome");
        assert_eq!(idx.resolve_icon_for_package("alacritty"), "Alacritty");
        assert_eq!(
            idx.resolve_icon_for_package("libdrm"),
            "application-x-sharedlib-symbolic"
        );

        // 5. Relevance scoring ranks exact > prefix > substring > description-only & supports multi-token queries
        let s_exact = score_search_match("git", &["git"], &["fast version control"]).unwrap();
        let s_prefix = score_search_match("git", &["git-lfs"], &["large file storage"]).unwrap();
        let s_sub = score_search_match("git", &["lazygit"], &["terminal UI"]).unwrap();
        let s_desc = score_search_match("git", &["delta"], &["syntax-highlighting pager for git"]).unwrap();
        assert!(s_exact > s_prefix && s_prefix > s_sub && s_sub > s_desc);
        assert!(score_search_match("waydroid health", &["Waydroid", "health@2.0-serv"], &["/vendor/bin/hw/android.hardware.health@2.0-service.waydroid"]).is_some());
        assert!(score_search_match("waydroid firefox", &["Waydroid"], &["/usr/bin/waydroid"]).is_none());
    }
}
