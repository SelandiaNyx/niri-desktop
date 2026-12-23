//! Card `"perf-gpu-routing"` (also anchored as `"perf-app-profiles"`): per-application
//! `Auto` / `dGPU` / `iGPU` routing, unified launch recipes, and CPU affinity entry rows.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, HashMap};
use std::rc::Rc;
use std::time::Duration;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    AppLaunchProfile, CpuTopologyInfo, DesktopAppEntry, GpuLaunchMode,
    launch_desktop_app_with_profile, load_app_launch_profiles,
    set_gpu_app_routing_pref, state_root_dir,
};

use super::cpu_affinity_popover::{
    build_cpu_affinity_popover, format_cpu_binding_button_label, format_cpu_topology_badge,
};
use super::custom_env::{
    build_custom_env_popover, format_custom_env_button_label, persist_launch_profile_async,
};
use crate::domains::{
    BadgeKind, DesktopAppIndex, DomainCoordinator, app_icon_widget, build_list,
    build_section_card, clear_box_children, configure_ellipsize, make_pill_button,
    score_search_match, set_badge_state, set_pill_active, set_pointer,
};
use crate::i18n_helpers::gpu_launch_mode_label;
use crate::runtime::{StudioInitialData, StudioRuntime};

/// Build Card `"perf-gpu-routing"` for Sub-Tab 3 (`"gaming"`).
pub fn build_gpu_routing_card(
    runtime: &StudioRuntime,
    initial: &StudioInitialData,
    coord: &DomainCoordinator,
    app_index_rc: &Rc<DesktopAppIndex>,
    cpu_topo_rc: &Rc<CpuTopologyInfo>,
    loc: UiLocale,
) -> gtk4::Box {
    let (route_card, route_actions, route_body) = build_section_card(
        tr(
            loc,
            "应用启动配方、显卡路由与 CPU 核心绑定",
            "Per-App Launch Recipes, GPU Routing & CPU Affinity",
        ),
        Some(tr(
            loc,
            "为已安装软件分配独显 (dGPU) / 核显 (iGPU)、CPU 核心绑定与启动配方（GameMode、MangoHud、强制 Wayland 与自定义环境变量），保存后对桌面与 Studio 启动自动生效。",
            "Assign dGPU/iGPU routing, CPU core pinning, GameMode, MangoHud, Force Wayland, and custom environment recipes; applies automatically across Omni-Ray, Dock, and Studio.",
        )),
    );

    let gpu_prefs_rc: Rc<RefCell<HashMap<String, GpuLaunchMode>>> =
        Rc::new(RefCell::new(initial.gpu_app_prefs.clone()));
    let cpu_prefs_rc: Rc<RefCell<HashMap<String, Vec<u32>>>> =
        Rc::new(RefCell::new(initial.cpu_affinity_prefs.clone()));
    let launch_profiles_rc: Rc<RefCell<BTreeMap<String, AppLaunchProfile>>> =
        Rc::new(RefCell::new(BTreeMap::new()));
    let profiles_loaded_rc = Rc::new(Cell::new(false));

    let topo_badge_txt = format_cpu_topology_badge(cpu_topo_rc, loc);
    let topo_badge = gtk4::Label::new(Some(&topo_badge_txt));
    topo_badge.add_css_class("nd-badge");
    topo_badge.add_css_class("nd-badge-accent");
    topo_badge.add_css_class("nd-tabular");
    topo_badge.set_visible(!cpu_topo_rc.all_online_ids.is_empty());

    let route_badge = gtk4::Label::new(Some(tr(loc, "启动配方", "Launch Recipes")));
    route_badge.add_css_class("nd-badge");
    route_badge.set_tooltip_text(Some("app_launch_profiles.json"));
    route_actions.append(&topo_badge);
    route_actions.append(&route_badge);

    let route_search = gtk4::SearchEntry::builder()
        .placeholder_text(tr(
            loc,
            "搜索桌面应用名称以设置显卡、CPU 绑核、GameMode、MangoHud 或环境变量…",
            "Filter desktop apps to set GPU routing, CPU affinity, GameMode, MangoHud, or custom env...",
        ))
        .hexpand(true)
        .build();
    route_search.update_property(&[gtk4::accessible::Property::Label(tr(
        loc,
        "搜索桌面应用",
        "Filter desktop apps",
    ))]);
    route_body.append(&route_search);

    let customized_only = Rc::new(Cell::new(false));
    let filter_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    let btn_all_apps = make_pill_button(tr(loc, "全部应用", "All Apps"), true);
    let btn_custom_apps = make_pill_button(tr(loc, "仅已配置配方", "Customized Only"), false);
    filter_row.append(&btn_all_apps);
    filter_row.append(&btn_custom_apps);
    route_body.append(&filter_row);

    let route_count_lbl = gtk4::Label::new(None);
    route_count_lbl.add_css_class("nd-caption");
    route_count_lbl.set_halign(gtk4::Align::Start);
    route_body.append(&route_count_lbl);

    let route_list_box = build_list();
    let route_scroller = gtk4::ScrolledWindow::builder()
        .hscrollbar_policy(gtk4::PolicyType::Never)
        .vscrollbar_policy(gtk4::PolicyType::Automatic)
        .min_content_height(260)
        .max_content_height(460)
        .propagate_natural_height(true)
        .hexpand(true)
        .child(&route_list_box)
        .build();
    route_body.append(&route_scroller);

    let gamemode_installed = initial.gaming_sched.gamemoded_installed;
    let mangohud_installed = initial.mangohud.installed;
    let apps_catalog_rc: Rc<Vec<DesktopAppEntry>> = Rc::new(initial.desktop_apps.clone());
    let rebuild_gpu_routing: Rc<dyn Fn()> = {
        let rt = runtime.clone();
        let coord_c = coord.clone();
        let apps_ref = Rc::clone(&apps_catalog_rc);
        let idx_ref = Rc::clone(app_index_rc);
        let prefs_ref = Rc::clone(&gpu_prefs_rc);
        let cpu_prefs_ref = Rc::clone(&cpu_prefs_rc);
        let profiles_ref = Rc::clone(&launch_profiles_rc);
        let prof_loaded_ref = Rc::clone(&profiles_loaded_rc);
        let cust_only_r = Rc::clone(&customized_only);
        let topo_ref = Rc::clone(cpu_topo_rc);
        let search_w = route_search.clone();
        let list_w = route_list_box;
        let count_w = route_count_lbl;
        let badge_w = route_badge;

        Rc::new(move || {
            clear_box_children(&list_w);
            let prof_ready = prof_loaded_ref.get();
            let q = search_w.text().trim().to_lowercase();
            let only_cust = cust_only_r.get();

            let total_all = apps_ref.len();
            let mut scored_apps: Vec<(u32, &DesktopAppEntry)> = apps_ref
                .iter()
                .filter_map(|app| {
                    if only_cust {
                        let has_gpu = prefs_ref
                            .borrow()
                            .get(&app.desktop_id)
                            .is_some_and(|&m| m != GpuLaunchMode::Auto);
                        let has_cpu = cpu_prefs_ref
                            .borrow()
                            .get(&app.desktop_id)
                            .is_some_and(|v| !v.is_empty());
                        let has_prof = profiles_ref
                            .borrow()
                            .get(&app.desktop_id)
                            .is_some_and(|p| !p.is_default());
                        if !has_gpu && !has_cpu && !has_prof {
                            return None;
                        }
                    }
                    let kw_joined = app.keywords.join(" ");
                    let score = score_search_match(
                        &q,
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
            if !q.is_empty() {
                scored_apps.sort_by(|a, b| {
                    b.0.cmp(&a.0).then_with(|| {
                        a.1.localized_name(loc.as_code())
                            .to_lowercase()
                            .cmp(&b.1.localized_name(loc.as_code()).to_lowercase())
                    })
                });
            }
            let matched_apps: Vec<&DesktopAppEntry> =
                scored_apps.into_iter().map(|(_, app)| app).collect();

            count_w.set_text(&match loc {
                UiLocale::ZhCn => {
                    if q.is_empty() && !only_cust {
                        format!("共显示全部 {total_all} 项已安装桌面应用")
                    } else {
                        format!("已筛选 {} / {total_all} 项匹配应用", matched_apps.len())
                    }
                }
                UiLocale::EnUs => {
                    if q.is_empty() && !only_cust {
                        format!("Showing all {total_all} installed desktop applications")
                    } else {
                        format!("Showing {} of {total_all} matching apps", matched_apps.len())
                    }
                }
            });

            if matched_apps.is_empty() {
                let empty = gtk4::Label::new(Some(tr(
                    loc,
                    "未找到匹配的已安装桌面应用。",
                    "No matching installed desktop applications found.",
                )));
                empty.add_css_class("nd-caption");
                empty.set_halign(gtk4::Align::Start);
                list_w.append(&empty);
                return;
            }

            for app in matched_apps {
                let desktop_id = app.desktop_id.clone();
                let card_row = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
                card_row.add_css_class("nd-row");

                let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);

                let icon_w = app_icon_widget(
                    app.icon.as_deref(),
                    "application-x-executable-symbolic",
                    20,
                );
                row.append(&icon_w);

                let text_col = gtk4::Box::new(gtk4::Orientation::Vertical, 1);
                text_col.set_hexpand(true);
                let disp_title = app.localized_name(loc.as_code());
                let lbl = gtk4::Label::new(Some(disp_title));
                lbl.add_css_class("nd-row-title");
                lbl.add_css_class("nd-user-content");
                lbl.set_halign(gtk4::Align::Start);
                configure_ellipsize(&lbl, 30);

                let id_lbl = gtk4::Label::new(Some(&desktop_id));
                id_lbl.add_css_class("nd-caption");
                id_lbl.add_css_class("nd-user-content");
                id_lbl.set_halign(gtk4::Align::Start);
                configure_ellipsize(&id_lbl, 34);

                text_col.append(&lbl);
                text_col.append(&id_lbl);
                row.append(&text_col);

                let cur_mode = prefs_ref
                    .borrow()
                    .get(&desktop_id)
                    .copied()
                    .unwrap_or(GpuLaunchMode::Auto);

                let gpu_flow = gtk4::FlowBox::builder()
                    .selection_mode(gtk4::SelectionMode::None)
                    .row_spacing(4)
                    .column_spacing(4)
                    .max_children_per_line(4)
                    .valign(gtk4::Align::Center)
                    .build();

                let mode_btns: Rc<RefCell<Vec<(GpuLaunchMode, gtk4::Button)>>> =
                    Rc::new(RefCell::new(Vec::new()));
                for m in [GpuLaunchMode::Auto, GpuLaunchMode::Dgpu, GpuLaunchMode::Igpu] {
                    let b = make_pill_button(gpu_launch_mode_label(m, loc), m == cur_mode);
                    if rt.read_only_mode {
                        b.set_sensitive(false);
                        b.set_tooltip_text(Some(tr(loc, "只读预览模式", "Read-only preview")));
                    } else {
                        let tip = match m {
                            GpuLaunchMode::Auto => tr(
                                loc,
                                "沿用桌面默认显卡调度策略",
                                "Use default system GPU selection",
                            ),
                            GpuLaunchMode::Dgpu => tr(
                                loc,
                                "启动时优先路由至独立显卡 (dGPU)",
                                "Prefer discrete GPU (dGPU) on launch",
                            ),
                            GpuLaunchMode::Igpu => tr(
                                loc,
                                "启动时优先路由至核显以降低功耗 (iGPU)",
                                "Prefer integrated GPU (iGPU) to save power",
                            ),
                        };
                        b.set_tooltip_text(Some(tip));
                    }
                    gpu_flow.insert(&b, -1);
                    if let Some(child) = gpu_flow.last_child() {
                        child.set_focusable(false);
                    }
                    mode_btns.borrow_mut().push((m, b));
                }

                for (m, btn) in mode_btns.borrow().iter() {
                    let target_m = *m;
                    let id_c = desktop_id.clone();
                    let prefs_c = Rc::clone(&prefs_ref);
                    let all_b = Rc::clone(&mode_btns);
                    let rt_c = rt.clone();
                    let badge_c = badge_w.clone();
                    let coord_done = coord_c.clone();

                    btn.connect_clicked(move |_| {
                        if rt_c.read_only_mode {
                            return;
                        }
                        let prev_mode = prefs_c
                            .borrow()
                            .get(&id_c)
                            .copied()
                            .unwrap_or(GpuLaunchMode::Auto);
                        for (mv, bv) in all_b.borrow().iter() {
                            set_pill_active(bv, *mv == target_m);
                        }
                        prefs_c.borrow_mut().insert(id_c.clone(), target_m);
                        let id_bg = id_c.clone();
                        let id_rb = id_c.clone();
                        let prefs_rb = Rc::clone(&prefs_c);
                        let all_b_rb = Rc::clone(&all_b);
                        let badge_fin = badge_c.clone();
                        let coord_fin = coord_done.clone();
                        coord_done.spawn_scoped(
                            &rt_c,
                            async move {
                                let id_inner = id_bg.clone();
                                tokio::task::spawn_blocking(move || {
                                    set_gpu_app_routing_pref(&state_root_dir(), &id_inner, target_m)
                                        .map_err(|e| e.to_string())
                                })
                                .await
                                .map_err(|e| e.to_string())?
                                .map(|()| id_bg)
                            },
                            move |res| match res {
                                Ok(id) => {
                                    set_badge_state(
                                        &badge_fin,
                                        BadgeKind::Ok,
                                        tr(loc, "已保存", "Saved"),
                                    );
                                    badge_fin.set_tooltip_text(Some(&id));
                                }
                                Err(err) => {
                                    // Roll back optimistic GPU pill state on write failure.
                                    if prev_mode == GpuLaunchMode::Auto {
                                        prefs_rb.borrow_mut().remove(&id_rb);
                                    } else {
                                        prefs_rb.borrow_mut().insert(id_rb, prev_mode);
                                    }
                                    for (mv, bv) in all_b_rb.borrow().iter() {
                                        set_pill_active(bv, *mv == prev_mode);
                                    }
                                    set_badge_state(
                                        &badge_fin,
                                        BadgeKind::Err,
                                        tr(loc, "保存失败", "Save Failed"),
                                    );
                                    badge_fin.set_tooltip_text(Some(&err));
                                    coord_fin.toast(&match loc {
                                        UiLocale::ZhCn => format!("保存显卡分配失败：{err}"),
                                        UiLocale::EnUs => format!("Failed saving GPU routing: {err}"),
                                    });
                                }
                            },
                        );
                    });
                }
                row.append(&gpu_flow);

                let cur_cpus = cpu_prefs_ref.borrow().get(&desktop_id).cloned();
                let cpu_btn_label = format_cpu_binding_button_label(
                    cur_cpus.as_deref(),
                    &topo_ref,
                    loc,
                );
                let cpu_menu_btn = gtk4::MenuButton::builder()
                    .label(&cpu_btn_label)
                    .valign(gtk4::Align::Center)
                    .build();
                cpu_menu_btn.add_css_class("nd-cpu-menu");
                if cur_cpus.as_ref().is_some_and(|v| !v.is_empty()) {
                    cpu_menu_btn.add_css_class("active");
                }
                set_pointer(&cpu_menu_btn);
                if rt.read_only_mode {
                    cpu_menu_btn.set_sensitive(false);
                    cpu_menu_btn.set_tooltip_text(Some(tr(loc, "只读预览模式", "Read-only preview")));
                } else {
                    cpu_menu_btn.set_tooltip_text(Some(tr(
                        loc,
                        "打开 CPU 核心选择子菜单（按 P 核、E 核与超线程分类绑定）",
                        "Open CPU core selector submenu grouped by P-Cores, E-Cores, and Hyper-Threading",
                    )));
                }

                {
                    let app_owned = app.clone();
                    let cpu_prefs_c = Rc::clone(&cpu_prefs_ref);
                    let topo_c = Rc::clone(&topo_ref);
                    let idx_c = Rc::clone(&idx_ref);
                    let rt_c = rt.clone();
                    let badge_c = badge_w.clone();
                    let coord_done = coord_c.clone();

                    cpu_menu_btn.set_create_popup_func(move |mb| {
                        let pop = build_cpu_affinity_popover(
                            mb,
                            &app_owned,
                            &topo_c,
                            &cpu_prefs_c,
                            &idx_c,
                            &rt_c,
                            &badge_c,
                            &coord_done,
                            loc,
                        );
                        mb.set_popover(Some(&pop));
                    });
                }

                row.append(&cpu_menu_btn);
                card_row.append(&row);

                // Bottom row: Unified per-app launch recipe controls (`app_launch_profiles.json`)
                let cur_profile = profiles_ref
                    .borrow()
                    .get(&desktop_id)
                    .cloned()
                    .unwrap_or_default();

                let recipe_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
                let recipe_lbl = gtk4::Label::new(Some(tr(loc, "启动配方：", "Recipe:")));
                recipe_lbl.add_css_class("nd-caption");
                recipe_lbl.set_valign(gtk4::Align::Center);
                recipe_row.append(&recipe_lbl);

                let recipe_flow = gtk4::FlowBox::builder()
                    .selection_mode(gtk4::SelectionMode::None)
                    .row_spacing(4)
                    .column_spacing(6)
                    .max_children_per_line(4)
                    .hexpand(true)
                    .valign(gtk4::Align::Center)
                    .build();

                let gm_btn = make_pill_button("GameMode", cur_profile.gamemode);
                gm_btn.set_tooltip_text(Some(if gamemode_installed {
                    tr(
                        loc,
                        "启动该应用时自动启用 GameMode 游戏性能守护",
                        "Wrap launch with gamemoderun when enabled",
                    )
                } else {
                    tr(
                        loc,
                        "当前未检测到 gamemoded，开启后将在安装完成时自动生效",
                        "gamemoderun not detected; applies automatically once installed",
                    )
                }));

                let mh_btn = make_pill_button("MangoHud", cur_profile.mangohud);
                mh_btn.set_tooltip_text(Some(if mangohud_installed {
                    tr(
                        loc,
                        "启动该应用时自动注入 MangoHud 性能浮层",
                        "Wrap launch with MangoHud overlay when enabled",
                    )
                } else {
                    tr(
                        loc,
                        "当前未检测到 MangoHud，开启后将在安装完成时自动生效",
                        "mangohud not detected; applies automatically once installed",
                    )
                }));

                let wl_btn = make_pill_button(
                    tr(loc, "强制 Wayland", "Force Wayland"),
                    cur_profile.force_wayland,
                );
                wl_btn.set_tooltip_text(Some(tr(
                    loc,
                    "自动注入 Proton 与图形应用原生 Wayland 环境变量",
                    "Set PROTON_ENABLE_WAYLAND=1, SDL_VIDEODRIVER=wayland, and ELECTRON_OZONE_PLATFORM_HINT=wayland",
                )));

                let env_btn_lbl =
                    format_custom_env_button_label(cur_profile.custom_env.len(), loc);
                let env_menu_btn = gtk4::MenuButton::builder()
                    .label(&env_btn_lbl)
                    .valign(gtk4::Align::Center)
                    .build();
                env_menu_btn.add_css_class("nd-cpu-menu");
                if !cur_profile.custom_env.is_empty() {
                    env_menu_btn.add_css_class("active");
                }
                set_pointer(&env_menu_btn);
                env_menu_btn.set_tooltip_text(Some(tr(
                    loc,
                    "管理此应用的专属自定义环境变量",
                    "Manage validated custom environment variables for this application",
                )));

                let launch_btn = make_pill_button(tr(loc, "启动", "Launch"), false);
                launch_btn.set_tooltip_text(Some(tr(
                    loc,
                    "立即按当前显卡、CPU 绑核与启动配方启动此应用",
                    "Launch this application immediately with its GPU, CPU affinity, and launch recipe",
                )));

                if rt.read_only_mode || !prof_ready {
                    let reason = if rt.read_only_mode {
                        tr(loc, "只读预览模式", "Read-only preview")
                    } else {
                        tr(loc, "正在加载已保存的启动配方…", "Loading saved launch recipes...")
                    };
                    for w in [
                        gm_btn.upcast_ref::<gtk4::Widget>(),
                        mh_btn.upcast_ref::<gtk4::Widget>(),
                        wl_btn.upcast_ref::<gtk4::Widget>(),
                        env_menu_btn.upcast_ref::<gtk4::Widget>(),
                        launch_btn.upcast_ref::<gtk4::Widget>(),
                    ] {
                        w.set_sensitive(false);
                        w.set_tooltip_text(Some(reason));
                    }
                } else {
                    let wire_recipe_toggle =
                        |btn: &gtk4::Button, field_selector: fn(&mut AppLaunchProfile) -> &mut bool| {
                            let id_c = desktop_id.clone();
                            let prof_map = Rc::clone(&profiles_ref);
                            let rt_c = rt.clone();
                            let badge_c = badge_w.clone();
                            let coord_done = coord_c.clone();
                            let btn_c = btn.clone();

                            btn.connect_clicked(move |_| {
                                if rt_c.read_only_mode {
                                    return;
                                }
                                let (prev_profile, prev_flag, updated) = {
                                    let mut map = prof_map.borrow_mut();
                                    let prev_profile = map.get(&id_c).cloned();
                                    let entry = map.entry(id_c.clone()).or_default();
                                    let flag = field_selector(entry);
                                    let prev_flag = *flag;
                                    *flag = !prev_flag;
                                    set_pill_active(&btn_c, *flag);
                                    let snapshot = entry.clone();
                                    if snapshot.is_default() {
                                        map.remove(&id_c);
                                    }
                                    (prev_profile, prev_flag, snapshot)
                                };
                                let map_rb = Rc::clone(&prof_map);
                                let id_rb = id_c.clone();
                                let btn_rb = btn_c.clone();
                                persist_launch_profile_async(
                                    &rt_c,
                                    &coord_done,
                                    &badge_c,
                                    &id_c,
                                    updated,
                                    loc,
                                    move || {
                                        let mut map = map_rb.borrow_mut();
                                        match prev_profile {
                                            Some(p) => {
                                                map.insert(id_rb, p);
                                            }
                                            None => {
                                                map.remove(&id_rb);
                                            }
                                        }
                                        set_pill_active(&btn_rb, prev_flag);
                                    },
                                );
                            });
                        };

                    wire_recipe_toggle(&gm_btn, |p| &mut p.gamemode);
                    wire_recipe_toggle(&mh_btn, |p| &mut p.mangohud);
                    wire_recipe_toggle(&wl_btn, |p| &mut p.force_wayland);

                    {
                        let app_owned = app.clone();
                        let prof_map = Rc::clone(&profiles_ref);
                        let rt_c = rt.clone();
                        let badge_c = badge_w.clone();
                        let coord_done = coord_c.clone();
                        env_menu_btn.set_create_popup_func(move |mb| {
                            let pop = build_custom_env_popover(
                                mb,
                                &app_owned,
                                &prof_map,
                                &rt_c,
                                &badge_c,
                                &coord_done,
                                loc,
                            );
                            mb.set_popover(Some(&pop));
                        });
                    }

                    {
                        let app_owned = app.clone();
                        let app_title = disp_title.to_string();
                        let prefs_c = Rc::clone(&prefs_ref);
                        let cpu_prefs_c = Rc::clone(&cpu_prefs_ref);
                        let prof_map = Rc::clone(&profiles_ref);
                        let rt_c = rt.clone();
                        let coord_done = coord_c.clone();

                        launch_btn.connect_clicked(move |_| {
                            if rt_c.read_only_mode {
                                return;
                            }
                            let gpu_mode = prefs_c
                                .borrow()
                                .get(&app_owned.desktop_id)
                                .copied()
                                .unwrap_or(GpuLaunchMode::Auto);
                            let cpu_aff = cpu_prefs_c
                                .borrow()
                                .get(&app_owned.desktop_id)
                                .cloned();
                            let prof = prof_map
                                .borrow()
                                .get(&app_owned.desktop_id)
                                .cloned()
                                .unwrap_or_default();
                            let entry_bg = app_owned.clone();
                            let name_done = app_title.clone();
                            let coord_fin = coord_done.clone();

                            coord_done.spawn_scoped(
                                &rt_c,
                                async move {
                                    tokio::task::spawn_blocking(move || {
                                        launch_desktop_app_with_profile(
                                            &entry_bg,
                                            gpu_mode,
                                            cpu_aff.as_deref(),
                                            &prof,
                                        )
                                        .map_err(|e| e.to_string())
                                    })
                                    .await
                                    .map_err(|e| e.to_string())?
                                },
                                move |res| match res {
                                    Ok(_pid) => coord_fin.toast(&match loc {
                                        UiLocale::ZhCn => format!("已按启动配方启动：{name_done}"),
                                        UiLocale::EnUs => format!("Launched {name_done} with recipe"),
                                    }),
                                    Err(err) => coord_fin.toast(&match loc {
                                        UiLocale::ZhCn => format!("启动 {name_done} 失败：{err}"),
                                        UiLocale::EnUs => format!("Failed launching {name_done}: {err}"),
                                    }),
                                },
                            );
                        });
                    }
                }

                for w in [
                    gm_btn.upcast_ref::<gtk4::Widget>(),
                    mh_btn.upcast_ref::<gtk4::Widget>(),
                    wl_btn.upcast_ref::<gtk4::Widget>(),
                    env_menu_btn.upcast_ref::<gtk4::Widget>(),
                ] {
                    recipe_flow.insert(w, -1);
                    if let Some(child) = recipe_flow.last_child() {
                        child.set_focusable(false);
                    }
                }
                launch_btn.set_valign(gtk4::Align::Center);
                recipe_row.append(&recipe_flow);
                recipe_row.append(&launch_btn);
                card_row.append(&recipe_row);

                list_w.append(&card_row);
            }
        })
    };
    rebuild_gpu_routing();
    // Load `app_launch_profiles.json` off the GTK main thread, then re-render with live recipes.
    {
        let rt_load = runtime.clone();
        let coord_load = coord.clone();
        let prof_done = Rc::clone(&launch_profiles_rc);
        let loaded_done = Rc::clone(&profiles_loaded_rc);
        let reb_done = Rc::clone(&rebuild_gpu_routing);
        coord.spawn_scoped(
            &rt_load,
            async move {
                tokio::task::spawn_blocking(move || load_app_launch_profiles(&state_root_dir()))
                    .await
                    .map_err(|e| e.to_string())
            },
            move |res| {
                match res {
                    Ok(profiles) => {
                        *prof_done.borrow_mut() = profiles;
                    }
                    Err(err) => {
                        coord_load.toast(&match loc {
                            UiLocale::ZhCn => format!("加载应用启动配方失败：{err}"),
                            UiLocale::EnUs => format!("Failed loading app launch recipes: {err}"),
                        });
                    }
                }
                loaded_done.set(true);
                reb_done();
            },
        );
    }
    let search_debounce: Rc<RefCell<Option<glib::SourceId>>> = Rc::new(RefCell::new(None));
    {
        let reb_weak = Rc::downgrade(&rebuild_gpu_routing);
        let timer_slot = Rc::clone(&search_debounce);
        route_search.connect_search_changed(move |_| {
            if let Some(id) = timer_slot.borrow_mut().take() {
                id.remove();
            }
            let reb_cb = reb_weak.clone();
            let slot_cb = Rc::clone(&timer_slot);
            let source_id = glib::timeout_add_local_once(Duration::from_millis(120), move || {
                *slot_cb.borrow_mut() = None;
                if let Some(reb) = reb_cb.upgrade() {
                    reb();
                }
            });
            *timer_slot.borrow_mut() = Some(source_id);
        });
    }
    {
        let timer_destroy = search_debounce;
        route_card.connect_destroy(move |_| {
            if let Some(id) = timer_destroy.borrow_mut().take() {
                id.remove();
            }
        });
    }
    {
        let cust = Rc::clone(&customized_only);
        let b_all = btn_all_apps.clone();
        let b_cust = btn_custom_apps.clone();
        let reb = Rc::clone(&rebuild_gpu_routing);
        btn_all_apps.connect_clicked(move |_| {
            cust.set(false);
            set_pill_active(&b_all, true);
            set_pill_active(&b_cust, false);
            reb();
        });
    }
    {
        let cust = Rc::clone(&customized_only);
        let b_all = btn_all_apps;
        let b_cust = btn_custom_apps.clone();
        let reb = Rc::clone(&rebuild_gpu_routing);
        btn_custom_apps.connect_clicked(move |_| {
            cust.set(true);
            set_pill_active(&b_all, false);
            set_pill_active(&b_cust, true);
            reb();
        });
    }

    route_card
}

