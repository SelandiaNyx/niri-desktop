//! Domain 8 — Unified Software Control, Autostart, Packages, Containers & System Security (`StudioTab::PackagesSecurity`):
//! - Full XDG Autostart Manager (`/etc/xdg/autostart` + `$XDG_CONFIG_HOME/autostart`) with live switches
//! - Unified Per-App Control rows in Desktop Apps (`Launch` honoring saved GPU + CPU affinity + inline
//!   `Manage` popover for Autostart, GPU Routing, and dynamic CPU Core Affinity presets)
//! - Read-only Arch Linux `pacman` inventory (`probe_arch_packages`, zero `pacman -Sy`!) plus safe
//!   interactive terminal maintenance (`pacman -Rn` for uninstall/orphans and `paccache -rk2` / `pacman -Sc`)
//! - Live Containers & Virtualization control (`Docker`, `Podman`, `Waydroid`, `Libvirt` via Polkit)
//! - Live Host Firewall control (`UFW` / `firewalld` via Polkit), Polkit, Keyring, & Screencast Privacy Shield

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::process::Stdio;
use std::rc::Rc;
use std::sync::Arc;

use gtk4::prelude::*;
use selandia_design::tr;
use selandia_ipc::UiLocale;
use selandia_sys::{
    ArchPackageReport, AutostartEntry, ContainerVirtReport, CpuTopologyInfo, DesktopAppEntry,
    GpuLaunchMode, HostFirewallBackend, InstalledPackageInfo, ProcessSampler, RemoteSecurityReport,
    SystemOpsError, WaydroidAffinityOutcome, apply_cpu_affinity_to_pids,
    apply_privileged_pids_cpu_affinity, apply_waydroid_container_cpu_affinity,
    build_terminal_cache_clean_command, build_terminal_install_command,
    build_terminal_orphan_cleanup_command, build_terminal_uninstall_command,
    control_container_runtime_via_polkit, detect_cpu_topology, detect_installed_host_firewall,
    is_waydroid_container_desktop_id, launch_desktop_app_with_affinity, probe_arch_packages,
    probe_containers_and_virt, probe_podman_socket_active, probe_remote_and_security,
    scan_autostart_entries_for_locale, scan_desktop_apps, set_app_autostart,
    set_cpu_affinity_pref, set_gpu_app_routing_pref, state_root_dir,
    toggle_host_firewall_via_polkit, waydroid_subapp_android_package,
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
    Autostart,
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

#[derive(Clone)]
struct AppControlShared {
    desktop_apps: Rc<RefCell<Vec<DesktopAppEntry>>>,
    app_index: Rc<RefCell<DesktopAppIndex>>,
    installed_pkgs: Rc<RefCell<Vec<InstalledPackageInfo>>>,
    autostart_entries: Rc<RefCell<Vec<AutostartEntry>>>,
    gpu_prefs: Rc<RefCell<HashMap<String, GpuLaunchMode>>>,
    cpu_prefs: Rc<RefCell<HashMap<String, Vec<u32>>>>,
    cpu_topo: Rc<CpuTopologyInfo>,
}

pub fn build_packages_security_domain(
    runtime: &StudioRuntime,
    initial: &StudioInitialData,
    coord: &DomainCoordinator,
) -> gtk4::ScrolledWindow {
    let (scroller, page) = create_domain_scroller();
    let loc = runtime.theme_state.borrow().locale;

    let cpu_topo = if initial.cpu_topology.all_online_ids.is_empty() {
        detect_cpu_topology()
    } else {
        initial.cpu_topology.clone()
    };
    let shared = AppControlShared {
        desktop_apps: Rc::new(RefCell::new(initial.desktop_apps.clone())),
        app_index: Rc::new(RefCell::new(DesktopAppIndex::from_apps(&initial.desktop_apps))),
        installed_pkgs: Rc::new(RefCell::new(
            initial.arch_packages.installed_packages.clone(),
        )),
        autostart_entries: Rc::new(RefCell::new(scan_autostart_entries_for_locale(
            loc.as_code(),
        ))),
        gpu_prefs: Rc::new(RefCell::new(initial.gpu_app_prefs.clone())),
        cpu_prefs: Rc::new(RefCell::new(initial.cpu_affinity_prefs.clone())),
        cpu_topo: Rc::new(cpu_topo),
    };
    let orphan_pkgs_rc: Rc<RefCell<Vec<String>>> =
        Rc::new(RefCell::new(initial.arch_packages.orphan_packages.clone()));

    let pkg_cnt = initial.arch_packages.installed_count;
    let hero_badge_txt = match loc {
        UiLocale::ZhCn => format!("pacman 已安装 {pkg_cnt} 项"),
        UiLocale::EnUs => format!("{pkg_cnt} Packages Installed"),
    };

    let (hero, hero_badge) = build_domain_hero(
        tr(loc, "软件控制、自启、容器与安全", "SOFTWARE, AUTOSTART, CONTAINERS & SECURITY"),
        tr(loc, "软件与安全", "Packages & Security"),
        tr(
            loc,
            "统一管理桌面应用开机自启、显卡与 CPU 分配策略、Arch 软件包维护、容器引擎与主机防火墙防护。",
            "Unified control over desktop apps, login autostart, GPU/CPU policies, Arch package maintenance, containers, and host firewall.",
        ),
        &hero_badge_txt,
    );
    page.append(&hero);

    // ========================================================================
    // Card 1: Arch Linux Package Inventory, Safe Maintenance & Optional Tools
    // ========================================================================
    let (pkg_card, pkg_actions, pkg_body) = build_section_card(
        tr(loc, "软件包统计与安全维护", "Arch Package Summary & Maintenance"),
        Some(tr(
            loc,
            "只读统计系统已安装包与缓存占用；所有安装、卸载与缓存清理均在交互式终端内安全执行。",
            "Read-only pacman statistics and safe interactive terminal maintenance (never runs silent sudo or partial upgrades).",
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

    let pkg_maint_bar = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let pkg_maint_lbl = gtk4::Label::new(Some(tr(
        loc,
        "日常清理维护：",
        "Package Maintenance:",
    )));
    pkg_maint_lbl.add_css_class("nyx-caption");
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
            "在交互式终端中安全清理旧版 pacman 软件包缓存",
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
    pkg_cmd_lbl.add_css_class("nyx-caption");
    pkg_cmd_lbl.set_halign(gtk4::Align::Start);

    {
        let idx = shared.app_index.borrow();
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

    // Wire Package Summary safe interactive maintenance buttons
    {
        let rt_c = runtime.clone();
        let orphans_ref = Rc::clone(&orphan_pkgs_rc);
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
                    "将打开外部终端安全卸载以下不再被依赖的孤立软件包（不会自动级联删除其他软件）：\n{preview}"
                ),
                UiLocale::EnUs => format!(
                    "Opens an interactive terminal running sudo pacman -Rn -- to remove these unrequired orphan packages:\n{preview}"
                ),
            };
            let cmd_run = cmd_c.clone();
            let coord_run = coord_c.clone();
            confirm_destructive(
                Some(btn),
                &heading,
                &body,
                tr(loc, "打开终端清理", "Open Terminal"),
                move || {
                    spawn_terminal_command(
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
                        &cmd_run,
                        &coord_run,
                        loc,
                    );
                },
            );
        });
    }
    {
        let rt_c = runtime.clone();
        let cmd_c = pkg_cmd_lbl.clone();
        let coord_c = coord.clone();
        btn_clean_cache.connect_clicked(move |btn| {
            if rt_c.read_only_mode {
                return;
            }
            let heading = tr(loc, "在终端清理软件包缓存？", "Clean package cache in terminal?");
            let body = tr(
                loc,
                "将打开外部终端安全清理旧版本 pacman 缓存文件（优先保留最近两个版本以便回滚），请在终端内确认。",
                "Opens an interactive terminal to safely prune old cached package tarballs (runs paccache -rk2 when installed, else pacman -Sc).",
            );
            let cmd_run = cmd_c.clone();
            let coord_run = coord_c.clone();
            confirm_destructive(
                Some(btn),
                heading,
                body,
                tr(loc, "打开终端清理", "Open Terminal"),
                move || {
                    spawn_terminal_command(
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
                        &cmd_run,
                        &coord_run,
                        loc,
                    );
                },
            );
        });
    }

    // ========================================================================
    // Card 2: Unified Applications, Autostart & Arch Packages Control Hub
    // ========================================================================
    let (browser_card, browser_actions, browser_body) = build_section_card(
        tr(loc, "统一软件控制与自启管理", "Unified Software, Autostart & Packages"),
        Some(tr(
            loc,
            "集中控制全部桌面应用的开机自启、显卡运行策略、CPU 核心绑定与即时启动，管理登录自启项及 Arch 软件包。",
            "Launch desktop apps, manage login autostart, GPU routing, and CPU affinity per app, and browse all Arch packages.",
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

    // Present the daily Unified Software & Autostart Control Hub right below the Hero banner,
    // followed by the Arch Package Summary & Optional Tools card.
    page.append(&browser_card);
    page.append(&pkg_card);

    let render_browser: Rc<dyn Fn()> = {
        let rt = runtime.clone();
        let coord_c = coord.clone();
        let shared_c = shared.clone();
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

    // Wire Card 1 Check Updates button (syncs Card 1 orphans + Card 2 installed packages!)
    {
        let rt = runtime.clone();
        let sum_grid = pkg_summary_grid.clone();
        let exp_upd = upd_expander.clone();
        let t_box = tools_box.clone();
        let cmd_lbl = pkg_cmd_lbl.clone();
        let h_badge = hero_badge.clone();
        let clean_orphans_w = btn_clean_orphans.clone();
        let orphans_ref = Rc::clone(&orphan_pkgs_rc);
        let idx_ref = Rc::clone(&shared.app_index);
        let pkgs_ref = Rc::clone(&shared.installed_pkgs);
        let render_fn = Rc::clone(&render_browser);
        let coord_c = coord.clone();

        check_upd_btn.connect_clicked(move |btn| {
            btn.set_sensitive(false);
            cmd_lbl.set_text(tr(
                loc,
                "正在通过 checkupdates 只读查询仓库更新…",
                "Querying checkupdates...",
            ));
            let btn_done = btn.clone();
            let grid_done = sum_grid.clone();
            let exp_done = exp_upd.clone();
            let t_done = t_box.clone();
            let cmd_done = cmd_lbl.clone();
            let h_done = h_badge.clone();
            let orphans_btn_done = clean_orphans_w.clone();
            let orphans_done = Rc::clone(&orphans_ref);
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
                orphans_btn_done.set_visible(!rep.orphan_packages.is_empty());
                *orphans_done.borrow_mut() = rep.orphan_packages.clone();
                {
                    let idx = idx_done.borrow();
                    populate_optional_tools(
                        &t_done,
                        &rep,
                        &idx,
                        &rt_done,
                        &cmd_done,
                        &coord_done,
                        loc,
                    );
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

    // Wire Card 2 Refresh button (rescans `.desktop` apps, XDG autostart entries, and pacman DB!)
    {
        let rt = runtime.clone();
        let sum_grid = pkg_summary_grid;
        let t_box = tools_box;
        let cmd_lbl = pkg_cmd_lbl;
        let h_badge = hero_badge;
        let clean_orphans_w = btn_clean_orphans;
        let orphans_ref = Rc::clone(&orphan_pkgs_rc);
        let shared_ref = shared.clone();
        let render_fn = Rc::clone(&render_browser);
        let coord_c = coord.clone();
        let locale_code = loc.as_code().to_string();

        browser_refresh_btn.connect_clicked(move |btn| {
            btn.set_sensitive(false);
            let btn_done = btn.clone();
            let grid_done = sum_grid.clone();
            let t_done = t_box.clone();
            let cmd_done = cmd_lbl.clone();
            let h_done = h_badge.clone();
            let orphans_btn_done = clean_orphans_w.clone();
            let orphans_done = Rc::clone(&orphans_ref);
            let shared_done = shared_ref.clone();
            let render_done = Rc::clone(&render_fn);
            let rt_done = rt.clone();
            let coord_done = coord_c.clone();
            let loc_code = locale_code.clone();

            coord_c.spawn_scoped(
                &rt,
                async move {
                    let (apps_res, auto_res, pkg_rep) = tokio::join!(
                        tokio::task::spawn_blocking(scan_desktop_apps),
                        tokio::task::spawn_blocking(move || {
                            scan_autostart_entries_for_locale(&loc_code)
                        }),
                        probe_arch_packages(false),
                    );
                    (
                        apps_res.unwrap_or_default(),
                        auto_res.unwrap_or_default(),
                        pkg_rep,
                    )
                },
                move |(apps, autostart, rep)| {
                    btn_done.set_sensitive(true);
                    let new_idx = DesktopAppIndex::from_apps(&apps);
                    *shared_done.desktop_apps.borrow_mut() = apps;
                    *shared_done.app_index.borrow_mut() = new_idx;
                    *shared_done.autostart_entries.borrow_mut() = autostart;
                    *shared_done.installed_pkgs.borrow_mut() = rep.installed_packages.clone();
                    *orphans_done.borrow_mut() = rep.orphan_packages.clone();
                    orphans_btn_done.set_visible(!rep.orphan_packages.is_empty());

                    h_done.set_text(&match loc {
                        UiLocale::ZhCn => format!("pacman 已安装 {} 项", rep.installed_count),
                        UiLocale::EnUs => format!("{} Packages Installed", rep.installed_count),
                    });
                    populate_pkg_summary_grid(&grid_done, &rep, loc);
                    {
                        let idx = shared_done.app_index.borrow();
                        populate_optional_tools(
                            &t_done,
                            &rep,
                            &idx,
                            &rt_done,
                            &cmd_done,
                            &coord_done,
                            loc,
                        );
                    }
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

    // ========================================================================
    // Card 3: Containers & Virtualization (`Docker / Podman / Waydroid / Libvirt`)
    // ========================================================================
    let (virt_card, virt_actions, virt_body) = build_section_card(
        tr(loc, "容器与虚拟化引擎", "Containers & Virtualization"),
        Some(tr(
            loc,
            "检测并通过 Polkit 启停容器运行时、移动应用沙盒与硬件加速虚拟化守护服务。",
            "Inspect and start/stop container runtimes, mobile sandboxes, and KVM virtualization daemons via Polkit.",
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
    let containers_virt_rc = Rc::new(RefCell::new(initial.containers_virt.clone()));
    let podman_active_rc = Rc::new(Cell::new(false));

    let refresh_virt_grid: Rc<dyn Fn()> = {
        let vg = virt_grid.clone();
        let cv_ref = Rc::clone(&containers_virt_rc);
        let pod_ref = Rc::clone(&podman_active_rc);
        let idx_ref = Rc::clone(&shared.app_index);
        let rt_c = runtime.clone();
        let coord_c = coord.clone();
        Rc::new(move || {
            let cv = cv_ref.borrow().clone();
            let pod_active = pod_ref.get();
            let idx = idx_ref.borrow().clone();
            populate_virt_grid(
                &vg,
                &cv,
                pod_active,
                &idx,
                &rt_c,
                &coord_c,
                &cv_ref,
                &pod_ref,
                loc,
            );
        })
    };

    refresh_virt_grid();

    if initial.containers_virt.podman_installed && !runtime.read_only_mode {
        let pod_ref = Rc::clone(&podman_active_rc);
        let reb = Rc::clone(&refresh_virt_grid);
        coord.spawn_scoped(runtime, probe_podman_socket_active(), move |active| {
            if active != pod_ref.get() {
                pod_ref.set(active);
                reb();
            }
        });
    }

    {
        let rt = runtime.clone();
        let cv_ref = Rc::clone(&containers_virt_rc);
        let pod_ref = Rc::clone(&podman_active_rc);
        let reb = Rc::clone(&refresh_virt_grid);
        let coord_c = coord.clone();
        virt_refresh_btn.connect_clicked(move |btn| {
            btn.set_sensitive(false);
            let btn_done = btn.clone();
            let cv_done = Rc::clone(&cv_ref);
            let pod_done = Rc::clone(&pod_ref);
            let reb_done = Rc::clone(&reb);
            let coord_done = coord_c.clone();
            coord_c.spawn_scoped(
                &rt,
                async move {
                    tokio::join!(probe_containers_and_virt(), probe_podman_socket_active())
                },
                move |(cv, pod_active)| {
                    btn_done.set_sensitive(true);
                    *cv_done.borrow_mut() = cv;
                    pod_done.set(pod_active);
                    reb_done();
                    coord_done.toast(tr(
                        loc,
                        "已刷新容器与虚拟化引擎状态。",
                        "Refreshed container and virtualization status.",
                    ));
                },
            );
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
            "核验并一键启停主机防火墙，检查 Polkit 权限认证、加密密钥环与屏幕共享敏感图层自动隐身机制。",
            "Inspect and toggle host firewall via Polkit, and verify secret keyring and screencast privacy block-out.",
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
    let fw_backend = detect_installed_host_firewall();
    let remote_sec_rc = Rc::new(RefCell::new(initial.remote_security.clone()));

    let refresh_sec_rows: Rc<dyn Fn()> = {
        let sb = sec_body;
        let rs_ref = Rc::clone(&remote_sec_rc);
        let rt_c = runtime.clone();
        let coord_c = coord.clone();
        Rc::new(move || {
            let rs = rs_ref.borrow().clone();
            populate_security_rows(
                &sb,
                &rs,
                fw_backend,
                polkit_ok,
                screencast_ok,
                &rt_c,
                &coord_c,
                &rs_ref,
                loc,
            );
        })
    };

    refresh_sec_rows();
    {
        let rt = runtime.clone();
        let rs_ref = Rc::clone(&remote_sec_rc);
        let reb = Rc::clone(&refresh_sec_rows);
        let coord_c = coord.clone();
        sec_refresh_btn.connect_clicked(move |btn| {
            btn.set_sensitive(false);
            let btn_done = btn.clone();
            let rs_done = Rc::clone(&rs_ref);
            let reb_done = Rc::clone(&reb);
            let coord_done = coord_c.clone();
            coord_c.spawn_scoped(&rt, probe_remote_and_security(), move |rs| {
                btn_done.set_sensitive(true);
                *rs_done.borrow_mut() = rs;
                reb_done();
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
    shared: &AppControlShared,
    state: &BrowserRenderState<'_>,
    rt: &StudioRuntime,
    cmd_lbl: &gtk4::Label,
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
            state,
            rt,
            cmd_lbl,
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
        empty.add_css_class("nyx-caption");
        empty.set_halign(gtk4::Align::Start);
        container.append(&empty);
        return;
    }

    for (_, app) in matched.into_iter().take(display_cap) {
        let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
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
        configure_ellipsize(&title_lbl, 40);

        let sub_lbl = gtk4::Label::new(Some(&sub_text));
        sub_lbl.add_css_class("nyx-caption");
        sub_lbl.add_css_class("nyx-user-content");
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
        manage_btn.add_css_class("nyx-cpu-menu");
        set_pointer(&manage_btn);

        let cur_autostart = autostart_map.get(app.desktop_id.as_str()).copied() == Some(true);
        let cur_gpu = gpu_prefs
            .get(&app.desktop_id)
            .copied()
            .unwrap_or(GpuLaunchMode::Auto);
        let cur_cpus = cpu_prefs.get(&app.desktop_id).map(Vec::as_slice);
        refresh_desktop_row_status(
            &status_pills_box,
            &manage_btn,
            app.prefers_dgpu,
            cur_autostart,
            cur_gpu,
            cur_cpus,
            &shared.cpu_topo,
            locale,
        );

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
            let pills_c = status_pills_box.clone();
            let rt_c = rt.clone();
            let coord_c = coord.clone();
            manage_btn.set_create_popup_func(move |mb| {
                let pop = build_app_manage_popover(
                    mb,
                    &pills_c,
                    &app_owned,
                    &shared_c,
                    &rt_c,
                    &coord_c,
                    locale,
                );
                mb.set_popover(Some(&pop));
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
        container.append(&row);
    }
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
        b.add_css_class("nyx-badge");
        b.add_css_class("nyx-badge-ok");
        status_box.append(&b);
    }

    match gpu_mode {
        GpuLaunchMode::Dgpu => {
            let b = gtk4::Label::new(Some(tr(locale, "独显", "dGPU")));
            b.add_css_class("nyx-badge");
            b.add_css_class("nyx-badge-accent");
            status_box.append(&b);
        }
        GpuLaunchMode::Igpu => {
            let b = gtk4::Label::new(Some(tr(locale, "核显", "iGPU")));
            b.add_css_class("nyx-badge");
            b.add_css_class("nyx-badge-accent");
            status_box.append(&b);
        }
        GpuLaunchMode::Auto => {
            if prefers_dgpu {
                let b = gtk4::Label::new(Some(tr(locale, "首选独显", "Prefers dGPU")));
                b.add_css_class("nyx-badge");
                b.add_css_class("nyx-badge-accent");
                status_box.append(&b);
            }
        }
    }

    let has_cpu_pin = cpu_cpus.is_some_and(|v| !v.is_empty());
    if let Some(cpus) = cpu_cpus.filter(|v| !v.is_empty()) {
        let txt = format_compact_cpu_pin_badge(cpus, topo, locale);
        let b = gtk4::Label::new(Some(&txt));
        b.add_css_class("nyx-badge");
        b.add_css_class("nyx-badge-accent");
        b.add_css_class("nyx-tabular");
        status_box.append(&b);
    }

    if autostart_enabled || gpu_mode != GpuLaunchMode::Auto || has_cpu_pin {
        manage_btn.add_css_class("active");
    } else {
        manage_btn.remove_css_class("active");
    }
}

fn format_compact_cpu_pin_badge(
    cpus: &[u32],
    topo: &CpuTopologyInfo,
    locale: UiLocale,
) -> String {
    let mut sorted = cpus.to_vec();
    sorted.sort_unstable();
    sorted.dedup();
    if !topo.p_core_ids.is_empty() && sorted == topo.p_core_ids {
        tr(locale, "仅 P 核", "P-Cores").to_string()
    } else if !topo.e_core_ids.is_empty() && sorted == topo.e_core_ids {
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

#[derive(Clone, Copy, PartialEq, Eq)]
enum CpuPresetKind {
    Auto,
    PCores,
    ECores,
    Physical,
}

fn cpu_preset_label(kind: CpuPresetKind, locale: UiLocale) -> &'static str {
    match kind {
        CpuPresetKind::Auto => tr(locale, "自动调度", "Auto"),
        CpuPresetKind::PCores => tr(locale, "仅 P 核", "P-Cores"),
        CpuPresetKind::ECores => tr(locale, "仅 E 核", "E-Cores"),
        CpuPresetKind::Physical => tr(locale, "物理核", "Physical"),
    }
}

fn matching_cpu_preset(cpus: Option<&[u32]>, topo: &CpuTopologyInfo) -> Option<CpuPresetKind> {
    let Some(list) = cpus.filter(|v| !v.is_empty()) else {
        return Some(CpuPresetKind::Auto);
    };
    let mut sorted = list.to_vec();
    sorted.sort_unstable();
    sorted.dedup();
    if !topo.all_online_ids.is_empty() && sorted == topo.all_online_ids {
        Some(CpuPresetKind::Auto)
    } else if !topo.p_core_ids.is_empty() && sorted == topo.p_core_ids {
        Some(CpuPresetKind::PCores)
    } else if !topo.e_core_ids.is_empty() && sorted == topo.e_core_ids {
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
    status_box: &gtk4::Box,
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
    root.add_css_class("nyx-cpu-popover-body");
    root.set_size_request(360, -1);

    // Header
    let head = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let icon_w = app_icon_widget(app.icon.as_deref(), "application-x-executable-symbolic", 24);
    head.append(&icon_w);

    let title_col = gtk4::Box::new(gtk4::Orientation::Vertical, 1);
    title_col.add_css_class("nyx-user-content");
    title_col.set_hexpand(true);
    let app_title = app.localized_name(loc.as_code()).to_string();
    let app_lbl = gtk4::Label::new(Some(&app_title));
    app_lbl.add_css_class("nyx-nav-title");
    app_lbl.add_css_class("nyx-user-content");
    app_lbl.set_halign(gtk4::Align::Start);
    configure_ellipsize(&app_lbl, 28);

    let id_lbl = gtk4::Label::new(Some(&app.desktop_id));
    id_lbl.add_css_class("nyx-caption");
    id_lbl.add_css_class("nyx-user-content");
    id_lbl.set_halign(gtk4::Align::Start);
    configure_ellipsize(&id_lbl, 34);

    title_col.append(&app_lbl);
    title_col.append(&id_lbl);
    head.append(&title_col);
    root.append(&head);

    // Shared row badge refresher
    let sync_row_badges: Rc<dyn Fn()> = {
        let sb_w = status_box.clone();
        let mb_w = manage_btn.clone();
        let did = app.desktop_id.clone();
        let prefers_dgpu = app.prefers_dgpu;
        let shared_c = shared.clone();
        Rc::new(move || {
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
            refresh_desktop_row_status(
                &sb_w,
                &mb_w,
                prefers_dgpu,
                auto_on,
                gpu_m,
                cpus.as_deref(),
                &shared_c.cpu_topo,
                loc,
            );
        })
    };

    // 1. Autostart Toggle Section
    let auto_card = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    auto_card.add_css_class("nyx-subcard");
    let auto_col = gtk4::Box::new(gtk4::Orientation::Vertical, 1);
    auto_col.set_hexpand(true);
    let auto_title = gtk4::Label::new(Some(tr(loc, "开机自启", "Autostart on Login")));
    auto_title.add_css_class("nyx-nav-title");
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
    auto_cap.add_css_class("nyx-caption");
    auto_cap.set_halign(gtk4::Align::Start);
    auto_col.append(&auto_title);
    auto_col.append(&auto_cap);

    let auto_sw = gtk4::Switch::builder()
        .active(cur_auto_on)
        .valign(gtk4::Align::Center)
        .build();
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
    gpu_card.add_css_class("nyx-subcard");
    let gpu_title = gtk4::Label::new(Some(tr(loc, "显卡运行策略", "GPU Routing Policy")));
    gpu_title.add_css_class("nyx-nav-title");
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
            let title_done = title_c.clone();
            let coord_done = coord_c.clone();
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
    cpu_card.add_css_class("nyx-subcard");
    let cpu_head = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    let cpu_title = gtk4::Label::new(Some(tr(loc, "CPU 核心绑定", "CPU Core Affinity")));
    cpu_title.add_css_class("nyx-nav-title");
    cpu_title.set_halign(gtk4::Align::Start);
    cpu_title.set_hexpand(true);

    let cur_cpus = shared.cpu_prefs.borrow().get(&app.desktop_id).cloned();
    let cpu_state_badge = gtk4::Label::new(Some(&match cur_cpus.as_deref() {
        Some(list) if !list.is_empty() => format_compact_cpu_pin_badge(list, &shared.cpu_topo, loc),
        _ => tr(loc, "自动调度", "Auto").to_string(),
    }));
    cpu_state_badge.add_css_class("nyx-badge");
    cpu_state_badge.add_css_class("nyx-tabular");
    if cur_cpus.as_ref().is_some_and(|v| !v.is_empty()) {
        cpu_state_badge.add_css_class("nyx-badge-accent");
    }
    cpu_head.append(&cpu_title);
    cpu_head.append(&cpu_state_badge);
    cpu_card.append(&cpu_head);

    let topo = &shared.cpu_topo;
    let mut presets: Vec<(CpuPresetKind, Option<Vec<u32>>)> =
        vec![(CpuPresetKind::Auto, None)];
    if !topo.p_core_ids.is_empty() && (topo.is_hybrid || topo.has_smt) {
        presets.push((CpuPresetKind::PCores, Some(topo.p_core_ids.clone())));
    }
    if !topo.e_core_ids.is_empty() {
        presets.push((CpuPresetKind::ECores, Some(topo.e_core_ids.clone())));
    }
    if topo.has_smt {
        presets.push((CpuPresetKind::Physical, Some(topo.physical_core_ids())));
    }

    let cur_preset = matching_cpu_preset(cur_cpus.as_deref(), topo);
    let cpu_flow = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    cpu_flow.set_homogeneous(true);
    type CpuPresetButtons = Rc<RefCell<Vec<(CpuPresetKind, Option<Vec<u32>>, gtk4::Button)>>>;
    let cpu_btns: CpuPresetButtons = Rc::new(RefCell::new(Vec::new()));
    for (kind, target_ids) in presets {
        let b = make_pill_button(cpu_preset_label(kind, loc), cur_preset == Some(kind));
        if rt.read_only_mode {
            b.set_sensitive(false);
        }
        cpu_flow.append(&b);
        cpu_btns.borrow_mut().push((kind, target_ids, b));
    }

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
            for (k, _, bv) in all_cb.borrow().iter() {
                set_pill_active(bv, *k == t_kind);
            }
            let effective_opt = t_ids.clone().and_then(|mut list| {
                list.sort_unstable();
                list.dedup();
                if list.is_empty()
                    || (!shared_c.cpu_topo.all_online_ids.is_empty()
                        && list == shared_c.cpu_topo.all_online_ids)
                {
                    None
                } else {
                    Some(list)
                }
            });

            let did_bg = did.clone();
            let did_done = did.clone();
            let title_done = title_c.clone();
            let idx_bg = (*shared_c.app_index.borrow()).clone();
            let live_target_cpus = effective_opt
                .clone()
                .unwrap_or_else(|| shared_c.cpu_topo.all_online_ids.clone());
            let save_opt = effective_opt;
            let cpu_prefs_done = Rc::clone(&shared_c.cpu_prefs);
            let topo_done = Rc::clone(&shared_c.cpu_topo);
            let badge_done = badge_w.clone();
            let sync_done = Rc::clone(&sync_fn);
            let coord_done = coord_c.clone();
            let lock = Arc::clone(&rt_c.perf_write_lock);

            rt_c.spawn_on_main(
                async move {
                    let _guard = lock.lock().await;
                    tokio::task::spawn_blocking(move || -> Result<(Option<Vec<u32>>, usize), SystemOpsError> {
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
                            let (host_ok, _) =
                                if !host_pids.is_empty() && !live_target_cpus.is_empty() {
                                    apply_cpu_affinity_to_pids(&host_pids, &live_target_cpus)
                                } else {
                                    (0, 0)
                                };
                            return Ok((save_opt, outcome.container_procs + host_ok));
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
                            let pinned = if !matched_pids.is_empty() && !live_target_cpus.is_empty() {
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
                            return Ok((save_opt, pinned));
                        }

                        set_cpu_affinity_pref(&state_root_dir(), &did_bg, save_opt.as_deref())?;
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
                        let (procs_ok, _) =
                            if !matched_pids.is_empty() && !live_target_cpus.is_empty() {
                                apply_cpu_affinity_to_pids(&matched_pids, &live_target_cpus)
                            } else {
                                (0, 0)
                            };
                        Ok((save_opt, procs_ok))
                    })
                    .await
                    .map_err(|e| SystemOpsError::CommandFailed(e.to_string()))?
                },
                move |res| match res {
                    Ok((saved, live_procs)) => {
                        match saved.as_deref() {
                            Some(list) => {
                                cpu_prefs_done.borrow_mut().insert(did_done.clone(), list.to_vec());
                                badge_done.set_text(&format_compact_cpu_pin_badge(
                                    list,
                                    &topo_done,
                                    loc,
                                ));
                                badge_done.add_css_class("nyx-badge-accent");
                            }
                            None => {
                                cpu_prefs_done.borrow_mut().remove(&did_done);
                                badge_done.set_text(tr(loc, "自动调度", "Auto"));
                                badge_done.remove_css_class("nyx-badge-accent");
                            }
                        }
                        sync_done();
                        let preset_lbl = cpu_preset_label(t_kind, loc);
                        let msg = match (live_procs, loc) {
                            (n, UiLocale::ZhCn) if n > 0 => format!(
                                "已保存 {title_done} 核心策略为{preset_lbl}（已实时作用于 {n} 个进程）"
                            ),
                            (_, UiLocale::ZhCn) => {
                                format!("已保存 {title_done} 核心策略为{preset_lbl}")
                            }
                            (n, UiLocale::EnUs) if n > 0 => format!(
                                "Saved CPU affinity for {title_done}: {preset_lbl} (applied to {n} live processes)"
                            ),
                            (_, UiLocale::EnUs) => {
                                format!("Saved CPU affinity for {title_done}: {preset_lbl}")
                            }
                        };
                        coord_done.toast(&msg);
                    }
                    Err(SystemOpsError::PermissionDenied(_)) => {
                        coord_done.toast(tr(
                            loc,
                            "已取消 Polkit 授权，CPU 核心绑定未变更。",
                            "Polkit authentication cancelled; CPU affinity unchanged.",
                        ));
                    }
                    Err(err) => {
                        let msg = match loc {
                            UiLocale::ZhCn => format!("保存 CPU 核心绑定失败：{err}"),
                            UiLocale::EnUs => format!("Failed saving CPU affinity: {err}"),
                        };
                        coord_done.toast(&msg);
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

fn autostart_status_caption(entry: Option<&AutostartEntry>, locale: UiLocale) -> &'static str {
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
        empty.add_css_class("nyx-caption");
        empty.set_halign(gtk4::Align::Start);
        container.append(&empty);
        return;
    }

    for (_, entry) in matched.into_iter().take(display_cap) {
        let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
        row.add_css_class("nyx-subcard");

        let resolved_icon = resolve_autostart_icon(entry, &desktop_apps, &app_index);
        let icon_w = app_icon_widget(
            resolved_icon.as_deref(),
            "application-x-executable-symbolic",
            28,
        );
        row.append(&icon_w);

        let sub_text = if !entry.comment.trim().is_empty() {
            format!("{} · {}", entry.comment, entry.desktop_id)
        } else {
            format!("{} · {}", entry.exec, entry.desktop_id)
        };

        let col = gtk4::Box::new(gtk4::Orientation::Vertical, 1);
        col.add_css_class("nyx-user-content");
        col.set_hexpand(true);

        let title_lbl = gtk4::Label::new(Some(&entry.name));
        title_lbl.add_css_class("nyx-nav-title");
        title_lbl.add_css_class("nyx-user-content");
        title_lbl.set_halign(gtk4::Align::Start);
        configure_ellipsize(&title_lbl, 40);

        let sub_lbl = gtk4::Label::new(Some(&sub_text));
        sub_lbl.add_css_class("nyx-caption");
        sub_lbl.add_css_class("nyx-user-content");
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
            b.add_css_class("nyx-badge");
            b
        } else {
            let b = gtk4::Label::new(Some(tr(locale, "用户自启", "User")));
            b.add_css_class("nyx-badge");
            b.add_css_class("nyx-badge-accent");
            b
        };
        row.append(&origin_badge);

        let sw = gtk4::Switch::builder()
            .active(entry.enabled)
            .valign(gtk4::Align::Center)
            .build();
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
        container.append(&row);
    }
}

#[allow(clippy::too_many_arguments)]
fn populate_arch_packages_tab(
    container: &gtk4::Box,
    count_badge: &gtk4::Label,
    summary_lbl: &gtk4::Label,
    expand_btn: &gtk4::Button,
    shared: &AppControlShared,
    state: &BrowserRenderState<'_>,
    rt: &StudioRuntime,
    cmd_lbl: &gtk4::Label,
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
                "在交互式终端中安全卸载此软件包",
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
                    "将打开外部终端安全卸载 {}（不会自动级联删除其他软件依赖），请在终端内核对后输入密码确认。",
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
                    spawn_terminal_command(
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
                        &cmd_run,
                        &coord_run,
                        locale,
                    );
                },
            );
        });
        row.append(&uninstall_btn);
        container.append(&row);
    }
}

fn spawn_terminal_command(
    argv_res: Result<Vec<String>, SystemOpsError>,
    ok_msg: &str,
    err_prefix: &str,
    invalid_msg: &str,
    cmd_lbl: &gtk4::Label,
    coord: &DomainCoordinator,
    locale: UiLocale,
) {
    let Ok(argv) = argv_res else {
        cmd_lbl.set_text(invalid_msg);
        coord.toast(invalid_msg);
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
            cmd_lbl.set_text(ok_msg);
            coord.toast(ok_msg);
        }
        Err(err) => {
            let msg = match locale {
                UiLocale::ZhCn => format!("{err_prefix}：{err}"),
                UiLocale::EnUs => format!("{err_prefix}: {err}"),
            };
            cmd_lbl.set_text(&msg);
            coord.toast(&msg);
        }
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

fn format_autostart_summary(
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

#[allow(clippy::too_many_arguments)]
fn populate_virt_grid(
    grid: &gtk4::Grid,
    cv: &ContainerVirtReport,
    podman_active: bool,
    app_index: &DesktopAppIndex,
    rt: &StudioRuntime,
    coord: &DomainCoordinator,
    cv_ref: &Rc<RefCell<ContainerVirtReport>>,
    pod_ref: &Rc<Cell<bool>>,
    loc: UiLocale,
) {
    while let Some(c) = grid.first_child() {
        grid.remove(&c);
    }
    let waydroid_icon = app_index.resolve_icon_for_package("waydroid");
    let virt_items = [
        (
            "Docker",
            "docker.service",
            "drive-multidisk-symbolic",
            cv.docker_installed,
            cv.docker_active,
            tr(loc, "容器编排与镜像构建守护服务", "Container runtime and image builder"),
        ),
        (
            "Podman",
            "podman.socket",
            "drive-multidisk-symbolic",
            cv.podman_installed,
            podman_active,
            tr(loc, "无守护进程根隔离容器引擎", "Daemonless rootless container engine"),
        ),
        (
            "Waydroid",
            "waydroid-container.service",
            waydroid_icon.as_str(),
            cv.waydroid_installed,
            cv.waydroid_active,
            tr(loc, "Wayland 原生移动应用容器环境", "Wayland native mobile container"),
        ),
        (
            "Libvirt / KVM",
            "libvirtd.service",
            "computer-symbolic",
            cv.libvirt_installed,
            cv.libvirt_active,
            tr(loc, "QEMU/KVM 硬件虚拟化管理器", "QEMU/KVM hardware virtualization"),
        ),
    ];

    for (idx, (name, unit, icon_name, installed, active, desc)) in
        virt_items.into_iter().enumerate()
    {
        let cell = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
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
            tr(loc, "已停止", "Stopped")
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

        if installed {
            let footer = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
            let unit_lbl = gtk4::Label::new(Some(unit));
            unit_lbl.add_css_class("nyx-caption");
            unit_lbl.add_css_class("nyx-user-content");
            unit_lbl.set_halign(gtk4::Align::Start);
            unit_lbl.set_hexpand(true);

            let want_start = !active;
            let action_btn = make_pill_button(
                if want_start {
                    tr(loc, "启动", "Start")
                } else {
                    tr(loc, "停止", "Stop")
                },
                false,
            );
            if rt.read_only_mode {
                action_btn.set_sensitive(false);
                action_btn.set_tooltip_text(Some(tr(loc, "只读预览模式", "Read-only preview")));
            } else {
                action_btn.set_tooltip_text(Some(if want_start {
                    tr(
                        loc,
                        "通过 Polkit 授权启动此容器或虚拟化守护服务",
                        "Start this container or virtualization unit via Polkit",
                    )
                } else {
                    tr(
                        loc,
                        "通过 Polkit 授权停止此容器或虚拟化守护服务",
                        "Stop this container or virtualization unit via Polkit",
                    )
                }));
            }

            let grid_c = grid.clone();
            let idx_c = app_index.clone();
            let rt_c = rt.clone();
            let coord_c = coord.clone();
            let cv_c = Rc::clone(cv_ref);
            let pod_c = Rc::clone(pod_ref);
            action_btn.connect_clicked(move |btn| {
                if rt_c.read_only_mode {
                    return;
                }
                let heading = match (want_start, loc) {
                    (true, UiLocale::ZhCn) => format!("启动 {name} 服务？"),
                    (false, UiLocale::ZhCn) => format!("停止 {name} 服务？"),
                    (true, UiLocale::EnUs) => format!("Start {name} service?"),
                    (false, UiLocale::EnUs) => format!("Stop {name} service?"),
                };
                let body = match (want_start, loc) {
                    (true, UiLocale::ZhCn) => format!(
                        "将通过 Polkit 弹窗请求管理员权限启动系统服务单元 {unit}。"
                    ),
                    (false, UiLocale::ZhCn) => format!(
                        "将通过 Polkit 弹窗请求管理员权限停止系统服务单元 {unit}，运行中的容器会话将会中断。"
                    ),
                    (true, UiLocale::EnUs) => format!(
                        "Requests Polkit authorization to start systemd unit {unit}."
                    ),
                    (false, UiLocale::EnUs) => format!(
                        "Requests Polkit authorization to stop systemd unit {unit}, interrupting active sessions."
                    ),
                };
                let accept = if want_start {
                    tr(loc, "授权启动", "Start Service")
                } else {
                    tr(loc, "授权停止", "Stop Service")
                };
                let btn_run = btn.clone();
                let grid_run = grid_c.clone();
                let idx_run = idx_c.clone();
                let rt_run = rt_c.clone();
                let coord_run = coord_c.clone();
                let cv_run = Rc::clone(&cv_c);
                let pod_run = Rc::clone(&pod_c);

                confirm_destructive(Some(btn), &heading, &body, accept, move || {
                    btn_run.set_sensitive(false);
                    let btn_done = btn_run.clone();
                    let grid_done = grid_run.clone();
                    let idx_done = idx_run.clone();
                    let rt_done = rt_run.clone();
                    let coord_done = coord_run.clone();
                    let cv_done = Rc::clone(&cv_run);
                    let pod_done = Rc::clone(&pod_run);

                    coord_run.spawn_scoped(
                        &rt_run,
                        async move {
                            let res = tokio::task::spawn_blocking(move || {
                                control_container_runtime_via_polkit(unit, want_start)
                            })
                            .await
                            .map_err(|e| SystemOpsError::CommandFailed(e.to_string()))?;
                            res?;
                            Ok::<(ContainerVirtReport, bool), SystemOpsError>(tokio::join!(
                                probe_containers_and_virt(),
                                probe_podman_socket_active()
                            ))
                        },
                        move |res| {
                            btn_done.set_sensitive(true);
                            match res {
                                Ok((new_cv, new_pod)) => {
                                    *cv_done.borrow_mut() = new_cv.clone();
                                    pod_done.set(new_pod);
                                    populate_virt_grid(
                                        &grid_done,
                                        &new_cv,
                                        new_pod,
                                        &idx_done,
                                        &rt_done,
                                        &coord_done,
                                        &cv_done,
                                        &pod_done,
                                        loc,
                                    );
                                    let msg = match (want_start, loc) {
                                        (true, UiLocale::ZhCn) => format!("已启动 {name}"),
                                        (false, UiLocale::ZhCn) => format!("已停止 {name}"),
                                        (true, UiLocale::EnUs) => format!("Started {name}"),
                                        (false, UiLocale::EnUs) => format!("Stopped {name}"),
                                    };
                                    coord_done.toast(&msg);
                                }
                                Err(SystemOpsError::PermissionDenied(_)) => {
                                    coord_done.toast(tr(
                                        loc,
                                        "已取消 Polkit 授权，服务状态未变更。",
                                        "Polkit authentication cancelled; service unchanged.",
                                    ));
                                }
                                Err(err) => {
                                    let msg = match loc {
                                        UiLocale::ZhCn => format!("控制 {name} 失败：{err}"),
                                        UiLocale::EnUs => {
                                            format!("Failed controlling {name}: {err}")
                                        }
                                    };
                                    coord_done.toast(&msg);
                                }
                            }
                        },
                    );
                });
            });

            footer.append(&unit_lbl);
            footer.append(&action_btn);
            cell.append(&footer);
        }

        grid.attach(&cell, (idx % 2) as i32, (idx / 2) as i32, 1, 1);
    }
}

#[allow(clippy::too_many_arguments)]
fn populate_security_rows(
    sec_body: &gtk4::Box,
    rs: &RemoteSecurityReport,
    fw_backend: Option<HostFirewallBackend>,
    polkit_ok: bool,
    screencast_ok: bool,
    rt: &StudioRuntime,
    coord: &DomainCoordinator,
    rs_ref: &Rc<RefCell<RemoteSecurityReport>>,
    loc: UiLocale,
) {
    clear_box_children(sec_body);
    let fw_ok =
        (rs.ufw_service_active && rs.ufw_conf_enabled == Some(true)) || rs.firewalld_active;

    let fw_desc = if fw_ok {
        tr(loc, "入站流量过滤保护已启用。", "Inbound packet filtering is active.")
    } else if fw_backend.is_some() {
        tr(
            loc,
            "当前未启用主机防火墙服务。",
            "Host firewall service is currently inactive.",
        )
    } else {
        tr(
            loc,
            "未检测到 UFW 或 firewalld 防火墙组件。",
            "Neither UFW nor firewalld is installed.",
        )
    };

    let sec_rows = [
        (
            "security-high-symbolic",
            tr(loc, "主机网络防火墙 (UFW / firewalld)", "Host Firewall (UFW / firewalld)"),
            fw_desc,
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

    for (idx, (icon_name, title_txt, desc_txt, ok)) in sec_rows.into_iter().enumerate() {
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

        if idx == 0 && fw_backend.is_some() {
            let want_enable = !fw_ok;
            let fw_btn = make_pill_button(
                if want_enable {
                    tr(loc, "启用防火墙", "Enable Firewall")
                } else {
                    tr(loc, "停用防火墙", "Disable Firewall")
                },
                false,
            );
            if rt.read_only_mode {
                fw_btn.set_sensitive(false);
                fw_btn.set_tooltip_text(Some(tr(loc, "只读预览模式", "Read-only preview")));
            } else {
                fw_btn.set_tooltip_text(Some(if want_enable {
                    tr(
                        loc,
                        "通过 Polkit 授权启用系统网络防火墙",
                        "Enable host firewall protection via Polkit",
                    )
                } else {
                    tr(
                        loc,
                        "通过 Polkit 授权停用系统网络防火墙",
                        "Disable host firewall protection via Polkit",
                    )
                }));
            }

            let sb_c = sec_body.clone();
            let rt_c = rt.clone();
            let coord_c = coord.clone();
            let rs_c = Rc::clone(rs_ref);
            fw_btn.connect_clicked(move |btn| {
                if rt_c.read_only_mode {
                    return;
                }
                let heading = if want_enable {
                    tr(loc, "启用主机网络防火墙？", "Enable Host Firewall?")
                } else {
                    tr(loc, "停用主机网络防火墙？", "Disable Host Firewall?")
                };
                let body = if want_enable {
                    tr(
                        loc,
                        "将通过 Polkit 弹窗请求管理员权限，启用本机入站网络防火墙保护。",
                        "Requests Polkit authorization to enable host inbound packet filtering.",
                    )
                } else {
                    tr(
                        loc,
                        "将通过 Polkit 弹窗请求管理员权限，停用本机网络防火墙保护。",
                        "Requests Polkit authorization to disable host firewall protection.",
                    )
                };
                let accept = if want_enable {
                    tr(loc, "授权启用", "Enable Firewall")
                } else {
                    tr(loc, "授权停用", "Disable Firewall")
                };

                let btn_run = btn.clone();
                let sb_run = sb_c.clone();
                let rt_run = rt_c.clone();
                let coord_run = coord_c.clone();
                let rs_run = Rc::clone(&rs_c);

                confirm_destructive(Some(btn), heading, body, accept, move || {
                    btn_run.set_sensitive(false);
                    let btn_done = btn_run.clone();
                    let sb_done = sb_run.clone();
                    let rt_done = rt_run.clone();
                    let coord_done = coord_run.clone();
                    let rs_done = Rc::clone(&rs_run);

                    coord_run.spawn_scoped(
                        &rt_run,
                        async move {
                            let res = tokio::task::spawn_blocking(move || {
                                toggle_host_firewall_via_polkit(want_enable)
                            })
                            .await
                            .map_err(|e| SystemOpsError::CommandFailed(e.to_string()))?;
                            res?;
                            Ok::<RemoteSecurityReport, SystemOpsError>(
                                probe_remote_and_security().await,
                            )
                        },
                        move |res| {
                            btn_done.set_sensitive(true);
                            match res {
                                Ok(new_rs) => {
                                    *rs_done.borrow_mut() = new_rs.clone();
                                    populate_security_rows(
                                        &sb_done,
                                        &new_rs,
                                        fw_backend,
                                        polkit_ok,
                                        screencast_ok,
                                        &rt_done,
                                        &coord_done,
                                        &rs_done,
                                        loc,
                                    );
                                    coord_done.toast(if want_enable {
                                        tr(
                                            loc,
                                            "已启用主机网络防火墙。",
                                            "Host firewall enabled.",
                                        )
                                    } else {
                                        tr(
                                            loc,
                                            "已停用主机网络防火墙。",
                                            "Host firewall disabled.",
                                        )
                                    });
                                }
                                Err(SystemOpsError::PermissionDenied(_)) => {
                                    coord_done.toast(tr(
                                        loc,
                                        "已取消 Polkit 授权，防火墙状态未变更。",
                                        "Polkit authentication cancelled; firewall unchanged.",
                                    ));
                                }
                                Err(err) => {
                                    let msg = match loc {
                                        UiLocale::ZhCn => format!("防火墙切换失败：{err}"),
                                        UiLocale::EnUs => format!("Firewall toggle failed: {err}"),
                                    };
                                    coord_done.toast(&msg);
                                }
                            }
                        },
                    );
                });
            });
            row.append(&fw_btn);
        }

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
                spawn_terminal_command(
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
                    &cmd_c,
                    &coord_c,
                    locale,
                );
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
    fn browser_summary_and_unified_control_copy_pass_strict_single_language_validation() {
        let topo = CpuTopologyInfo {
            model_name: "Test CPU".into(),
            cpus: Vec::new(),
            p_core_ids: vec![0, 2],
            e_core_ids: vec![4, 5],
            ht_thread_ids: vec![1, 3],
            all_online_ids: vec![0, 1, 2, 3, 4, 5],
            is_hybrid: true,
            has_smt: true,
        };
        let sample_autostart_sys = AutostartEntry {
            desktop_id: "foo.desktop".into(),
            name: "Foo".into(),
            comment: String::new(),
            icon: None,
            exec: "foo".into(),
            enabled: true,
            is_system_provided: true,
            user_override_path: None,
            source_path: PathBuf::from("/etc/xdg/autostart/foo.desktop"),
        };

        for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
            for is_apps in [true, false] {
                let s = format_browser_summary(42, 42, 120, is_apps, loc);
                assert!(
                    validate_single_language_copy(loc, &s).is_ok(),
                    "invalid browser summary ({loc:?}): {s}"
                );
            }
            let auto_sum = format_autostart_summary(5, 5, 3, 7, loc);
            assert!(
                validate_single_language_copy(loc, &auto_sum).is_ok(),
                "invalid autostart summary ({loc:?}): {auto_sum}"
            );
            for kind in [
                CpuPresetKind::Auto,
                CpuPresetKind::PCores,
                CpuPresetKind::ECores,
                CpuPresetKind::Physical,
            ] {
                let lbl = cpu_preset_label(kind, loc);
                assert!(
                    validate_single_language_copy(loc, lbl).is_ok(),
                    "invalid preset label ({loc:?}): {lbl}"
                );
            }
            for sample_cpus in [&[0, 2][..], &[4, 5][..], &[0, 2, 4, 5][..], &[0][..]] {
                let badge = format_compact_cpu_pin_badge(sample_cpus, &topo, loc);
                assert!(
                    validate_single_language_copy(loc, &badge).is_ok(),
                    "invalid cpu badge ({loc:?}): {badge}"
                );
            }
            for e in [None, Some(&sample_autostart_sys)] {
                let cap = autostart_status_caption(e, loc);
                assert!(
                    validate_single_language_copy(loc, cap).is_ok(),
                    "invalid autostart caption ({loc:?}): {cap}"
                );
            }
            for s in [
                tr(loc, "开机自启", "Autostart"),
                tr(loc, "系统自启", "System"),
                tr(loc, "用户自启", "User"),
                tr(loc, "控制", "Manage"),
                tr(loc, "显卡运行策略", "GPU Routing Policy"),
                tr(loc, "CPU 核心绑定", "CPU Core Affinity"),
                tr(loc, "清理孤立依赖", "Clean Orphans"),
                tr(loc, "清理软件缓存", "Clean Cache"),
                tr(loc, "启用防火墙", "Enable Firewall"),
                tr(loc, "停用防火墙", "Disable Firewall"),
                tr(
                    loc,
                    "未检测到 UFW 或 firewalld 防火墙组件。",
                    "Neither UFW nor firewalld is installed.",
                ),
            ] {
                assert!(
                    validate_single_language_copy(loc, s).is_ok(),
                    "invalid static copy ({loc:?}): {s}"
                );
            }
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
