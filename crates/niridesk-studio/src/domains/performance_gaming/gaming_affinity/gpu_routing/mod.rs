//! Card `"perf-gpu-routing"` (also anchored as `"perf-app-profiles"`): per-application
//! `Auto` / `dGPU` / `iGPU` routing, unified launch recipes, and CPU affinity entry rows.
//!
//! Decomposed into cohesive submodules under `gaming_affinity/gpu_routing/`:
//! - `app_row`: per-app row builder with weak GPU mode pills (`mode_btns_weak`) eliminating
//!   3×N strong button self-cycles on every search keystroke.
//! - `recipe_controls`: GameMode / MangoHud / Force Wayland / custom-env / Launch row using
//!   signal-ref + weak rollback closures eliminating 3×N strong recipe button cycles.

mod app_row;
mod recipe_controls;

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, HashMap};
use std::rc::Rc;
use std::time::Duration;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    AppLaunchProfile, CpuTopologyInfo, DesktopAppEntry, GpuLaunchMode, load_app_launch_profiles,
    state_root_dir,
};

use super::cpu_affinity_popover::format_cpu_topology_badge;
use app_row::{AppRowCtx, build_app_routing_row};
use crate::domains::{
    DesktopAppIndex, DomainCoordinator, build_list, build_section_card, clear_box_children,
    make_pill_button, score_search_match, set_pill_active,
};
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
        let search_w = route_search.downgrade();
        let list_w = route_list_box.downgrade();
        let count_w = route_count_lbl.downgrade();
        let badge_w = route_badge.downgrade();

        Rc::new(move || {
            let (Some(list_box), Some(search_entry)) = (list_w.upgrade(), search_w.upgrade())
            else {
                return;
            };
            clear_box_children(&list_box);
            let prof_ready = prof_loaded_ref.get();
            let q = search_entry.text().trim().to_lowercase();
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

            if let Some(count_lbl) = count_w.upgrade() {
                count_lbl.set_text(&match loc {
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
            }

            if matched_apps.is_empty() {
                let empty = gtk4::Label::new(Some(tr(
                    loc,
                    "未找到匹配的已安装桌面应用。",
                    "No matching installed desktop applications found.",
                )));
                empty.add_css_class("nd-caption");
                empty.set_halign(gtk4::Align::Start);
                list_box.append(&empty);
                return;
            }

            let row_ctx = AppRowCtx {
                rt: &rt,
                coord: &coord_c,
                app_index: &idx_ref,
                cpu_topo: &topo_ref,
                gpu_prefs: &prefs_ref,
                cpu_prefs: &cpu_prefs_ref,
                launch_profiles: &profiles_ref,
                badge_weak: &badge_w,
                prof_ready,
                gamemode_installed,
                mangohud_installed,
                loc,
            };
            for app in matched_apps {
                list_box.append(&build_app_routing_row(app, &row_ctx));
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
            let pending = timer_slot.try_borrow_mut().ok().and_then(|mut s| s.take());
            if let Some(id) = pending {
                id.remove();
            }
            let reb_cb = reb_weak.clone();
            let slot_cb = Rc::clone(&timer_slot);
            let source_id = glib::timeout_add_local_once(Duration::from_millis(120), move || {
                if let Ok(mut s) = slot_cb.try_borrow_mut() {
                    *s = None;
                }
                if let Some(reb) = reb_cb.upgrade() {
                    reb();
                }
            });
            if let Ok(mut s) = timer_slot.try_borrow_mut() {
                *s = Some(source_id);
            } else {
                source_id.remove();
            }
        });
    }
    {
        let timer_unmap = Rc::clone(&search_debounce);
        route_card.connect_unmap(move |_| {
            let pending = timer_unmap.try_borrow_mut().ok().and_then(|mut s| s.take());
            if let Some(id) = pending {
                id.remove();
            }
        });
    }
    {
        let timer_destroy = search_debounce;
        route_card.connect_destroy(move |_| {
            let pending = timer_destroy.try_borrow_mut().ok().and_then(|mut s| s.take());
            if let Some(id) = pending {
                id.remove();
            }
        });
    }

    // Break `btn_all_apps <-> btn_custom_apps` mutual & self cycles via weak refs.
    {
        let cust = Rc::clone(&customized_only);
        let b_all_w = btn_all_apps.downgrade();
        let b_cust_w = btn_custom_apps.downgrade();
        let reb = Rc::clone(&rebuild_gpu_routing);
        btn_all_apps.connect_clicked(move |_| {
            cust.set(false);
            if let Some(b) = b_all_w.upgrade() {
                set_pill_active(&b, true);
            }
            if let Some(b) = b_cust_w.upgrade() {
                set_pill_active(&b, false);
            }
            reb();
        });
    }
    {
        let cust = customized_only;
        let b_all_w = btn_all_apps.downgrade();
        let b_cust_w = btn_custom_apps.downgrade();
        let reb = rebuild_gpu_routing;
        btn_custom_apps.connect_clicked(move |_| {
            cust.set(true);
            if let Some(b) = b_all_w.upgrade() {
                set_pill_active(&b, false);
            }
            if let Some(b) = b_cust_w.upgrade() {
                set_pill_active(&b, true);
            }
            reb();
        });
    }

    route_card
}
