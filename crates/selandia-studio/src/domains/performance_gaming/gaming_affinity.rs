//! Domain 6 Submodule — MangoHud Gaming Overlay Presets, Per-Application GPU Routing,
//! and Categorized CPU Core Affinity (`P-Core` / `E-Core` / `Hyper-Threading` / `Waydroid` LXC).
//!
//! - **What this file owns**:
//!   1. Card `"perf-mangohud"` (sub-tab `"gaming"`): 4-preset MangoHud gaming HUD switcher
//!      (`Minimal` / `Horizontal` / `Detailed` / `Full`), 4-corner HUD placement pills, and
//!      atomic `MangoHud.conf` persistence with dynamically discovered `pci_dev`.
//!   2. Card `"perf-gpu-routing"` (sub-tab `"gaming"`): Per-application `Auto` / `dGPU` / `iGPU`
//!      routing (`gpu_app_prefs.json`) plus a categorized CPU core affinity popover (`P-Cores`,
//!      `E-Cores`, `SMT` / `Hyper-Threading`, live `/proc` PID re-pinning, and Polkit-backed
//!      `Waydroid` container/sub-app `cgroup v2 cpuset` pinning).
//! - **Explicitly does NOT touch**: Never builds the outer 5-sub-tab workspace, never hardcodes
//!   CPU topologies or PCI BDFs (Rule 1), and never runs Polkit calls in `read_only_mode`.
//! - **Fault-isolation & safety boundaries**: Uses `coord.spawn_scoped` for async persistence and
//!   Polkit elevation; dynamic app names, desktop IDs, and CPU models carry `"nyx-user-content"`.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::Arc;

use gtk4::prelude::*;
use selandia_design::tr;
use selandia_ipc::UiLocale;
use selandia_sys::{
    CpuCoreClass, CpuTopologyInfo, DesktopAppEntry, GpuLaunchMode, LogicalCpuInfo,
    MangoHudPosition, MangoHudPreset, WaydroidAffinityOutcome, apply_cpu_affinity_to_pids,
    apply_mangohud_preset, apply_privileged_pids_cpu_affinity,
    apply_waydroid_container_cpu_affinity, format_linux_cpulist, is_waydroid_container_desktop_id,
    read_waydroid_effective_cpuset, set_cpu_affinity_pref, set_gpu_app_routing_pref,
    state_root_dir, waydroid_subapp_android_package,
};

use crate::domains::{
    BadgeKind, DesktopAppIndex, DomainCoordinator, app_icon_widget, build_section_card,
    clear_box_children, configure_ellipsize, make_pill_button, score_search_match, set_badge_state,
    set_pill_active, set_pointer,
};
use crate::i18n_helpers::gpu_launch_mode_label;
use crate::runtime::{StudioInitialData, StudioRuntime};

/// Build Card `"perf-mangohud"` for Sub-Tab 3 (`"gaming"`).
pub fn build_mangohud_card(
    runtime: &StudioRuntime,
    initial: &StudioInitialData,
    coord: &DomainCoordinator,
    loc: UiLocale,
) -> gtk4::Box {
    let (mh_card, mh_actions, mh_body) = build_section_card(
        tr(loc, "MangoHud 游戏性能浮层预设", "MangoHud Gaming Overlay Presets"),
        Some(tr(
            loc,
            "一键切换游戏内性能监控信息密度并原子写入 MangoHud.conf，保留自定义限帧与快捷键；运行中游戏按 Shift+F4 热重载、Shift+F12 开关显隐。",
            "Switch in-game overlay density and atomically save MangoHud.conf while preserving custom FPS limits and hotkeys (Shift+F4 reloads, Shift+F12 toggles).",
        )),
    );

    let mh_install_badge = gtk4::Label::new(None);
    if initial.mangohud.installed {
        set_badge_state(
            &mh_install_badge,
            BadgeKind::Ok,
            tr(loc, "MangoHud 已就绪", "MangoHud Ready"),
        );
    } else {
        set_badge_state(
            &mh_install_badge,
            BadgeKind::Warn,
            tr(loc, "未安装 MangoHud", "MangoHud Missing"),
        );
    }

    let mh_status_badge = gtk4::Label::new(None);
    set_badge_state(&mh_status_badge, BadgeKind::Neutral, "MangoHud.conf");
    mh_actions.append(&mh_install_badge);
    mh_actions.append(&mh_status_badge);

    let active_mh_preset = Rc::new(Cell::new(initial.mangohud.active_preset));
    let active_mh_pos = Rc::new(Cell::new(initial.mangohud.position));
    let preferred_pci_bdf: Option<String> = initial
        .mangohud
        .pci_dev
        .clone()
        .or_else(|| {
            initial
                .telemetry
                .as_ref()
                .and_then(|t| t.primary_gpu())
                .map(|g| g.info.pci_bdf.clone())
        });

    let mh_grid = gtk4::Grid::builder()
        .column_spacing(10)
        .row_spacing(10)
        .column_homogeneous(true)
        .hexpand(true)
        .build();

    let mh_buttons: Rc<RefCell<Vec<(MangoHudPreset, gtk4::Button)>>> =
        Rc::new(RefCell::new(Vec::new()));

    for (idx, preset) in MangoHudPreset::ALL.into_iter().enumerate() {
        let (title, tag, desc) = mangohud_preset_copy(preset, loc);
        let btn = gtk4::Button::new();
        btn.add_css_class("nyx-archetype-card");
        if preset == initial.mangohud.active_preset {
            btn.add_css_class("selected");
        }
        set_pointer(&btn);

        let vbox = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
        let top = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        let t_lbl = gtk4::Label::new(Some(title));
        t_lbl.add_css_class("nyx-nav-title");
        t_lbl.set_halign(gtk4::Align::Start);
        t_lbl.set_hexpand(true);

        let tag_lbl = gtk4::Label::new(Some(tag));
        tag_lbl.add_css_class("nyx-badge");
        tag_lbl.add_css_class("nyx-badge-accent");
        top.append(&t_lbl);
        top.append(&tag_lbl);

        let d_lbl = gtk4::Label::new(Some(desc));
        d_lbl.add_css_class("nyx-caption");
        d_lbl.set_halign(gtk4::Align::Start);
        d_lbl.set_xalign(0.0);
        d_lbl.set_wrap(true);

        vbox.append(&top);
        vbox.append(&d_lbl);
        btn.set_child(Some(&vbox));

        if runtime.read_only_mode {
            btn.set_sensitive(false);
            btn.set_tooltip_text(Some(tr(loc, "只读预览模式", "Read-only preview")));
        }

        mh_grid.attach(&btn, idx as i32, 0, 1, 1);
        mh_buttons.borrow_mut().push((preset, btn));
    }
    mh_body.append(&mh_grid);

    let mh_footer = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let pos_lbl = gtk4::Label::new(Some(tr(loc, "浮层角落位置：", "HUD Corner:")));
    pos_lbl.add_css_class("nyx-caption");
    pos_lbl.set_halign(gtk4::Align::Start);
    mh_footer.append(&pos_lbl);

    let mh_pos_buttons: Rc<RefCell<Vec<(MangoHudPosition, gtk4::Button)>>> =
        Rc::new(RefCell::new(Vec::new()));
    for pos in MangoHudPosition::ALL {
        let b = make_pill_button(
            mangohud_position_label(pos, loc),
            pos == initial.mangohud.position,
        );
        if runtime.read_only_mode {
            b.set_sensitive(false);
            b.set_tooltip_text(Some(tr(loc, "只读预览模式", "Read-only preview")));
        }
        mh_footer.append(&b);
        mh_pos_buttons.borrow_mut().push((pos, b));
    }

    let mh_spacer = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
    mh_spacer.set_hexpand(true);
    mh_footer.append(&mh_spacer);

    let pci_caption_txt = preferred_pci_bdf
        .as_deref()
        .map(|bdf| format!("pci_dev={bdf}"))
        .unwrap_or_default();
    let mh_pci_lbl = gtk4::Label::new(Some(&pci_caption_txt));
    mh_pci_lbl.add_css_class("nyx-caption");
    mh_pci_lbl.add_css_class("nyx-tabular");
    mh_pci_lbl.add_css_class("nyx-user-content");
    mh_pci_lbl.set_visible(!pci_caption_txt.is_empty());
    mh_footer.append(&mh_pci_lbl);
    mh_body.append(&mh_footer);

    let persist_mangohud: Rc<dyn Fn(MangoHudPreset, MangoHudPosition)> = {
        let rt = runtime.clone();
        let badge = mh_status_badge;
        let pci_lbl = mh_pci_lbl;
        let coord_c = coord.clone();
        let pref_pci = preferred_pci_bdf;
        Rc::new(move |preset, pos| {
            if rt.read_only_mode {
                return;
            }
            let lock = Arc::clone(&rt.perf_write_lock);
            let badge_done = badge.clone();
            let pci_done = pci_lbl.clone();
            let coord_done = coord_c.clone();
            let pci_bg = pref_pci.clone();
            set_badge_state(
                &badge,
                BadgeKind::Neutral,
                tr(loc, "写入中…", "Saving..."),
            );
            coord_c.spawn_scoped(
                &rt,
                async move {
                    let _guard = lock.lock().await;
                    tokio::task::spawn_blocking(move || {
                        apply_mangohud_preset(preset, pos, pci_bg.as_deref())
                            .map_err(|e| e.to_string())
                    })
                    .await
                    .map_err(|e| e.to_string())?
                },
                move |res| match res {
                    Ok(status) => {
                        let (title, _, _) = mangohud_preset_copy(status.active_preset, loc);
                        set_badge_state(
                            &badge_done,
                            BadgeKind::Ok,
                            tr(loc, "已应用", "Applied"),
                        );
                        if let Some(bdf) = status.pci_dev {
                            pci_done.set_text(&format!("pci_dev={bdf}"));
                            pci_done.set_visible(true);
                        }
                        let msg = match loc {
                            UiLocale::ZhCn => format!(
                                "已切换 MangoHud 预设：{title}（{}）",
                                mangohud_position_label(status.position, loc)
                            ),
                            UiLocale::EnUs => format!(
                                "Applied MangoHud preset: {title} ({})",
                                mangohud_position_label(status.position, loc)
                            ),
                        };
                        coord_done.toast(&msg);
                    }
                    Err(err) => {
                        set_badge_state(
                            &badge_done,
                            BadgeKind::Err,
                            tr(loc, "写入失败", "Save Failed"),
                        );
                        let msg = match loc {
                            UiLocale::ZhCn => format!("保存 MangoHud 配置失败：{err}"),
                            UiLocale::EnUs => format!("Failed saving MangoHud config: {err}"),
                        };
                        coord_done.toast(&msg);
                    }
                },
            );
        })
    };

    for (preset, btn) in mh_buttons.borrow().iter() {
        let target_preset = *preset;
        let all_mh = Rc::clone(&mh_buttons);
        let cur_preset = Rc::clone(&active_mh_preset);
        let cur_pos = Rc::clone(&active_mh_pos);
        let save_mh = Rc::clone(&persist_mangohud);
        let read_only = runtime.read_only_mode;

        btn.connect_clicked(move |_| {
            if read_only {
                return;
            }
            cur_preset.set(target_preset);
            for (p, b) in all_mh.borrow().iter() {
                if *p == target_preset {
                    b.add_css_class("selected");
                } else {
                    b.remove_css_class("selected");
                }
            }
            save_mh(target_preset, cur_pos.get());
        });
    }

    for (pos, btn) in mh_pos_buttons.borrow().iter() {
        let target_pos = *pos;
        let all_pos = Rc::clone(&mh_pos_buttons);
        let cur_preset = Rc::clone(&active_mh_preset);
        let cur_pos = Rc::clone(&active_mh_pos);
        let save_mh = Rc::clone(&persist_mangohud);
        let read_only = runtime.read_only_mode;

        btn.connect_clicked(move |_| {
            if read_only {
                return;
            }
            cur_pos.set(target_pos);
            for (p, b) in all_pos.borrow().iter() {
                set_pill_active(b, *p == target_pos);
            }
            save_mh(cur_preset.get(), target_pos);
        });
    }

    mh_card
}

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
            "应用级显卡路由与 CPU 核心绑定",
            "Per-Application GPU Routing & CPU Core Affinity",
        ),
        Some(tr(
            loc,
            "为已安装软件分配独显 (dGPU) / 核显 (iGPU) 并绑定运行 CPU 核心（子菜单自动识别分类 P 核、E 核与超线程），保存后自动作用于后续启动并实时同步到运行中进程。",
            "Assign dGPU/iGPU preferences and pin installed apps to specific CPU cores grouped by P-Cores, E-Cores, and Hyper-Threading; applies on launch and live to running processes.",
        )),
    );

    let gpu_prefs_rc: Rc<RefCell<HashMap<String, GpuLaunchMode>>> =
        Rc::new(RefCell::new(initial.gpu_app_prefs.clone()));
    let cpu_prefs_rc: Rc<RefCell<HashMap<String, Vec<u32>>>> =
        Rc::new(RefCell::new(initial.cpu_affinity_prefs.clone()));

    let topo_badge_txt = format_cpu_topology_badge(cpu_topo_rc, loc);
    let topo_badge = gtk4::Label::new(Some(&topo_badge_txt));
    topo_badge.add_css_class("nyx-badge");
    topo_badge.add_css_class("nyx-badge-accent");
    topo_badge.add_css_class("nyx-tabular");
    topo_badge.set_visible(!cpu_topo_rc.all_online_ids.is_empty());

    let route_badge = gtk4::Label::new(Some("gpu_app_prefs.json"));
    route_badge.add_css_class("nyx-badge");
    route_actions.append(&topo_badge);
    route_actions.append(&route_badge);

    let route_search = gtk4::SearchEntry::builder()
        .placeholder_text(tr(
            loc,
            "搜索桌面应用程序名称以设置显卡路由或绑定 CPU 核心…",
            "Filter desktop applications to assign GPU routing or bind CPU cores...",
        ))
        .hexpand(true)
        .build();
    route_body.append(&route_search);

    let route_count_lbl = gtk4::Label::new(None);
    route_count_lbl.add_css_class("nyx-caption");
    route_count_lbl.set_halign(gtk4::Align::Start);
    route_body.append(&route_count_lbl);

    let route_list_box = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    let route_scroller = gtk4::ScrolledWindow::builder()
        .hscrollbar_policy(gtk4::PolicyType::Never)
        .vscrollbar_policy(gtk4::PolicyType::Automatic)
        .min_content_height(240)
        .max_content_height(400)
        .propagate_natural_height(true)
        .hexpand(true)
        .child(&route_list_box)
        .build();
    route_body.append(&route_scroller);

    let apps_catalog_rc: Rc<Vec<DesktopAppEntry>> = Rc::new(initial.desktop_apps.clone());
    let rebuild_gpu_routing: Rc<dyn Fn()> = {
        let rt = runtime.clone();
        let coord_c = coord.clone();
        let apps_ref = Rc::clone(&apps_catalog_rc);
        let idx_ref = Rc::clone(app_index_rc);
        let prefs_ref = Rc::clone(&gpu_prefs_rc);
        let cpu_prefs_ref = Rc::clone(&cpu_prefs_rc);
        let topo_ref = Rc::clone(cpu_topo_rc);
        let search_w = route_search.clone();
        let list_w = route_list_box;
        let count_w = route_count_lbl;
        let badge_w = route_badge;

        Rc::new(move || {
            clear_box_children(&list_w);
            let q = search_w.text().trim().to_lowercase();

            let total_all = apps_ref.len();
            let mut scored_apps: Vec<(u32, &DesktopAppEntry)> = apps_ref
                .iter()
                .filter_map(|app| {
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
                    if q.is_empty() {
                        format!("共显示全部 {total_all} 项已安装桌面应用")
                    } else {
                        format!("已筛选 {} / {total_all} 项匹配应用", matched_apps.len())
                    }
                }
                UiLocale::EnUs => {
                    if q.is_empty() {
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
                empty.add_css_class("nyx-caption");
                empty.set_halign(gtk4::Align::Start);
                list_w.append(&empty);
                return;
            }

            for app in matched_apps {
                let desktop_id = app.desktop_id.clone();
                let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
                row.add_css_class("nyx-subcard");

                let icon_w = app_icon_widget(
                    app.icon.as_deref(),
                    "application-x-executable-symbolic",
                    24,
                );
                row.append(&icon_w);

                let text_col = gtk4::Box::new(gtk4::Orientation::Vertical, 1);
                text_col.set_hexpand(true);
                let disp_title = app.localized_name(loc.as_code());
                let lbl = gtk4::Label::new(Some(disp_title));
                lbl.add_css_class("nyx-nav-title");
                lbl.add_css_class("nyx-user-content");
                lbl.set_halign(gtk4::Align::Start);
                configure_ellipsize(&lbl, 30);

                let id_lbl = gtk4::Label::new(Some(&desktop_id));
                id_lbl.add_css_class("nyx-caption");
                id_lbl.add_css_class("nyx-user-content");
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

                let mode_btns: Rc<RefCell<Vec<(GpuLaunchMode, gtk4::Button)>>> =
                    Rc::new(RefCell::new(Vec::new()));
                for m in [GpuLaunchMode::Auto, GpuLaunchMode::Dgpu, GpuLaunchMode::Igpu] {
                    let b = make_pill_button(gpu_launch_mode_label(m, loc), m == cur_mode);
                    if rt.read_only_mode {
                        b.set_sensitive(false);
                        b.set_tooltip_text(Some(tr(loc, "只读预览模式", "Read-only preview")));
                    }
                    row.append(&b);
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
                        for (mv, bv) in all_b.borrow().iter() {
                            set_pill_active(bv, *mv == target_m);
                        }
                        prefs_c.borrow_mut().insert(id_c.clone(), target_m);
                        let id_bg = id_c.clone();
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
                                    set_badge_state(&badge_fin, BadgeKind::Ok, &id);
                                    badge_fin.set_tooltip_text(Some(&id));
                                }
                                Err(err) => {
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
                cpu_menu_btn.add_css_class("nyx-cpu-menu");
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
                list_w.append(&row);
            }
        })
    };
    rebuild_gpu_routing();
    {
        let reb = Rc::clone(&rebuild_gpu_routing);
        route_search.connect_search_changed(move |_| reb());
    }

    route_card
}

pub(crate) fn mangohud_preset_copy(
    preset: MangoHudPreset,
    locale: UiLocale,
) -> (&'static str, &'static str, &'static str) {
    match preset {
        MangoHudPreset::Minimal => (
            tr(locale, "极简", "Minimal"),
            tr(locale, "仅帧率", "FPS Only"),
            tr(
                locale,
                "仅显示实时 FPS 数值，透明无底框，完全不遮挡画面。",
                "Real-time FPS counter only with transparent outline and zero clutter.",
            ),
        ),
        MangoHudPreset::Horizontal => (
            tr(locale, "横条", "Horizontal"),
            tr(locale, "基础信息", "Basic Bar"),
            tr(
                locale,
                "顶部单行横条展示帧率、帧时间、CPU/GPU 与显存内存占用。",
                "Compact single-row bar with FPS, frametime, CPU/GPU, VRAM & RAM.",
            ),
        ),
        MangoHudPreset::Detailed => (
            tr(locale, "详细", "Detailed"),
            tr(locale, "常用监控", "Detailed"),
            tr(
                locale,
                "纵向面板含 1% 低帧、帧时间曲线、温度频率功耗、驱动与 Wine/GameMode。",
                "Vertical HUD with 1% lows, frametime graph, temps, clocks, power & Wine/GameMode.",
            ),
        ),
        MangoHudPreset::Full => (
            tr(locale, "完整", "Full"),
            tr(locale, "全部信息", "All Metrics"),
            tr(
                locale,
                "完整诊断视图，启用全核心负载柱、直方图、进程内存、磁盘网络与版本时钟。",
                "Full diagnostic suite with per-core bars, histogram, process memory, IO, network & clock.",
            ),
        ),
    }
}

pub(crate) fn mangohud_position_label(pos: MangoHudPosition, locale: UiLocale) -> &'static str {
    match pos {
        MangoHudPosition::TopLeft => tr(locale, "左上", "Top Left"),
        MangoHudPosition::TopRight => tr(locale, "右上", "Top Right"),
        MangoHudPosition::BottomLeft => tr(locale, "左下", "Bottom Left"),
        MangoHudPosition::BottomRight => tr(locale, "右下", "Bottom Right"),
    }
}

pub(crate) fn format_cpu_topology_badge(topo: &CpuTopologyInfo, locale: UiLocale) -> String {
    let p = topo.p_core_ids.len();
    let e = topo.e_core_ids.len();
    let ht = topo.ht_thread_ids.len();
    match locale {
        UiLocale::ZhCn => {
            if topo.is_hybrid && topo.has_smt {
                format!("{p} P 核 · {e} E 核 · {ht} 超线程")
            } else if topo.is_hybrid {
                format!("{p} P 核 · {e} E 核")
            } else if topo.has_smt {
                format!("{p} 物理核 · {ht} 超线程")
            } else {
                format!("{} 物理核", topo.all_online_ids.len())
            }
        }
        UiLocale::EnUs => {
            if topo.is_hybrid && topo.has_smt {
                format!("{p} P · {e} E · {ht} HT")
            } else if topo.is_hybrid {
                format!("{p} P-Cores · {e} E-Cores")
            } else if topo.has_smt {
                format!("{p} Physical · {ht} HT")
            } else {
                format!("{} Cores", topo.all_online_ids.len())
            }
        }
    }
}

pub(crate) fn format_cpu_binding_button_label(
    bound: Option<&[u32]>,
    topo: &CpuTopologyInfo,
    locale: UiLocale,
) -> String {
    let Some(cpus) = bound.filter(|v| !v.is_empty()) else {
        return tr(locale, "CPU：自动", "CPU: Auto").to_string();
    };
    let mut sorted = cpus.to_vec();
    sorted.sort_unstable();
    sorted.dedup();

    if !topo.all_online_ids.is_empty() && sorted == topo.all_online_ids {
        return tr(locale, "CPU：自动", "CPU: Auto").to_string();
    }
    let compact = format_linux_cpulist(&sorted);

    if !topo.p_core_ids.is_empty() && sorted == topo.p_core_ids {
        return match locale {
            UiLocale::ZhCn => format!("P 核 ({compact})"),
            UiLocale::EnUs => format!("P-Cores ({compact})"),
        };
    }
    if !topo.e_core_ids.is_empty() && sorted == topo.e_core_ids {
        return match locale {
            UiLocale::ZhCn => format!("E 核 ({compact})"),
            UiLocale::EnUs => format!("E-Cores ({compact})"),
        };
    }
    if topo.has_smt && !topo.ht_thread_ids.is_empty() && sorted == topo.ht_thread_ids {
        return match locale {
            UiLocale::ZhCn => format!("超线程 ({compact})"),
            UiLocale::EnUs => format!("HT ({compact})"),
        };
    }
    if topo.has_smt && !topo.p_core_ids.is_empty() && sorted == topo.p_cores_with_ht_ids() {
        return format!("P+HT ({compact})");
    }
    if topo.has_smt && sorted == topo.physical_core_ids() {
        return match locale {
            UiLocale::ZhCn => format!("物理核 ({})", sorted.len()),
            UiLocale::EnUs => format!("Physical ({})", sorted.len()),
        };
    }
    if compact.len() <= 11 {
        match locale {
            UiLocale::ZhCn => format!("CPU：{compact}"),
            UiLocale::EnUs => format!("CPU: {compact}"),
        }
    } else {
        match locale {
            UiLocale::ZhCn => format!("CPU：{} 核", sorted.len()),
            UiLocale::EnUs => format!("CPU: {} cores", sorted.len()),
        }
    }
}

fn format_freq_ghz(khz_opt: Option<u32>) -> Option<String> {
    let khz = khz_opt?;
    if khz == 0 {
        return None;
    }
    Some(format!("{:.1} GHz", f64::from(khz) / 1_000_000.0))
}

type CpuSelectionFn = Rc<dyn Fn(&[u32])>;

#[allow(clippy::too_many_arguments)]
fn build_cpu_affinity_popover(
    menu_btn: &gtk4::MenuButton,
    app: &DesktopAppEntry,
    topo: &Rc<CpuTopologyInfo>,
    cpu_prefs: &Rc<RefCell<HashMap<String, Vec<u32>>>>,
    app_index: &Rc<DesktopAppIndex>,
    rt: &StudioRuntime,
    card_badge: &gtk4::Label,
    coord: &DomainCoordinator,
    loc: UiLocale,
) -> gtk4::Popover {
    let popover = gtk4::Popover::builder()
        .has_arrow(true)
        .autohide(true)
        .build();

    let root = gtk4::Box::new(gtk4::Orientation::Vertical, 10);
    root.add_css_class("nyx-cpu-popover-body");
    root.set_size_request(470, -1);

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

    let model_lbl = gtk4::Label::new(Some(&topo.model_name));
    model_lbl.add_css_class("nyx-caption");
    model_lbl.add_css_class("nyx-user-content");
    model_lbl.set_halign(gtk4::Align::Start);
    configure_ellipsize(&model_lbl, 38);
    title_col.append(&app_lbl);
    title_col.append(&model_lbl);
    head.append(&title_col);

    let sel_badge = gtk4::Label::new(None);
    sel_badge.add_css_class("nyx-badge");
    sel_badge.add_css_class("nyx-badge-accent");
    sel_badge.add_css_class("nyx-tabular");
    sel_badge.set_valign(gtk4::Align::Center);
    head.append(&sel_badge);
    root.append(&head);

    let is_waydroid_container = is_waydroid_container_desktop_id(&app.desktop_id);
    let waydroid_subapp_pkg = waydroid_subapp_android_package(&app.desktop_id);
    if is_waydroid_container {
        let live_eff = read_waydroid_effective_cpuset();
        let note_txt = match (loc, live_eff.as_deref()) {
            (UiLocale::ZhCn, Some(eff)) => format!(
                "Waydroid 容器通过 Polkit 实时写入 cgroup cpuset（当前内核生效：{eff}）并持久化到 LXC 配置，覆盖容器内全部安卓进程。"
            ),
            (UiLocale::ZhCn, None) => {
                "Waydroid 容器通过 Polkit 写入 LXC cpuset 配置，启动后对容器内全部安卓进程生效。"
                    .to_string()
            }
            (UiLocale::EnUs, Some(eff)) => format!(
                "Waydroid container updates live cgroup cpuset (currently {eff}) and LXC config via Polkit for all Android processes."
            ),
            (UiLocale::EnUs, None) => {
                "Waydroid container persists LXC cpuset via Polkit for all Android processes on next start."
                    .to_string()
            }
        };
        let note_lbl = gtk4::Label::new(Some(&note_txt));
        note_lbl.add_css_class("nyx-caption");
        note_lbl.set_halign(gtk4::Align::Start);
        note_lbl.set_xalign(0.0);
        note_lbl.set_wrap(true);
        root.append(&note_lbl);
    } else if waydroid_subapp_pkg.is_some() {
        let note_lbl = gtk4::Label::new(Some(tr(
            loc,
            "Waydroid 安卓子应用：保存将通过 Polkit 实时绑定当前运行中的安卓进程；若需所有安卓应用持久运行于指定核心，请直接为 Waydroid 容器绑核。",
            "Waydroid Android app: pins live processes via Polkit; to persist across all Android launches, pin the main Waydroid container entry.",
        )));
        note_lbl.add_css_class("nyx-caption");
        note_lbl.set_halign(gtk4::Align::Start);
        note_lbl.set_xalign(0.0);
        note_lbl.set_wrap(true);
        root.append(&note_lbl);
    }

    let initial_selected: HashSet<u32> = cpu_prefs
        .borrow()
        .get(&app.desktop_id)
        .filter(|v| !v.is_empty())
        .map(|v| v.iter().copied().collect())
        .unwrap_or_else(|| topo.all_online_ids.iter().copied().collect());
    let selected_rc: Rc<RefCell<HashSet<u32>>> = Rc::new(RefCell::new(initial_selected));
    let toggles_rc: Rc<RefCell<Vec<(u32, gtk4::ToggleButton)>>> =
        Rc::new(RefCell::new(Vec::new()));
    let syncing = Rc::new(Cell::new(false));

    let total_online = topo.all_online_ids.len();
    let update_sel_badge: Rc<dyn Fn()> = {
        let sel_r = Rc::clone(&selected_rc);
        let badge_w = sel_badge.clone();
        Rc::new(move || {
            let cnt = sel_r.borrow().len();
            badge_w.set_text(&match loc {
                UiLocale::ZhCn => format!("已选 {cnt} / {total_online} 核"),
                UiLocale::EnUs => format!("{cnt} / {total_online} CPUs"),
            });
        })
    };

    let apply_selection_set: CpuSelectionFn = {
        let sel_r = Rc::clone(&selected_rc);
        let togs_r = Rc::clone(&toggles_rc);
        let sync_flag = Rc::clone(&syncing);
        let upd_badge = Rc::clone(&update_sel_badge);
        Rc::new(move |ids: &[u32]| {
            let new_set: HashSet<u32> = ids.iter().copied().collect();
            *sel_r.borrow_mut() = new_set.clone();
            sync_flag.set(true);
            for (cpu_id, tb) in togs_r.borrow().iter() {
                tb.set_active(new_set.contains(cpu_id));
            }
            sync_flag.set(false);
            upd_badge();
        })
    };

    let quick_flow = gtk4::FlowBox::builder()
        .selection_mode(gtk4::SelectionMode::None)
        .row_spacing(6)
        .column_spacing(6)
        .max_children_per_line(6)
        .hexpand(true)
        .build();

    let add_quick_btn = |label: &str, ids: Vec<u32>| {
        let b = make_pill_button(label, false);
        let apply_fn = Rc::clone(&apply_selection_set);
        b.connect_clicked(move |_| apply_fn(&ids));
        quick_flow.insert(&b, -1);
    };

    add_quick_btn(
        tr(loc, "全选（自动）", "All (Auto)"),
        topo.all_online_ids.clone(),
    );
    if !topo.p_core_ids.is_empty() {
        add_quick_btn(tr(loc, "仅 P 核", "P-Cores Only"), topo.p_core_ids.clone());
    }
    if !topo.e_core_ids.is_empty() {
        add_quick_btn(tr(loc, "仅 E 核", "E-Cores Only"), topo.e_core_ids.clone());
    }
    if topo.has_smt && !topo.p_core_ids.is_empty() {
        add_quick_btn(
            tr(loc, "P 核 + 超线程", "P + HT"),
            topo.p_cores_with_ht_ids(),
        );
    }
    if topo.has_smt {
        add_quick_btn(
            tr(loc, "仅物理核", "Physical Only"),
            topo.physical_core_ids(),
        );
        add_quick_btn(
            tr(loc, "仅超线程", "HT Only"),
            topo.ht_thread_ids.clone(),
        );
    }
    add_quick_btn(tr(loc, "清空勾选", "Clear"), Vec::new());
    root.append(&quick_flow);

    let sections_box = gtk4::Box::new(gtk4::Orientation::Vertical, 8);

    let p_cpus: Vec<&LogicalCpuInfo> = topo
        .cpus
        .iter()
        .filter(|c| c.online && c.class == CpuCoreClass::Performance)
        .collect();
    let e_cpus: Vec<&LogicalCpuInfo> = topo
        .cpus
        .iter()
        .filter(|c| c.online && c.class == CpuCoreClass::Efficiency)
        .collect();
    let ht_cpus: Vec<&LogicalCpuInfo> = topo
        .cpus
        .iter()
        .filter(|c| c.online && c.class == CpuCoreClass::HyperThread)
        .collect();

    let p_freq = p_cpus
        .iter()
        .filter_map(|c| c.max_freq_khz)
        .max()
        .and_then(|f| format_freq_ghz(Some(f)));
    let e_freq = e_cpus
        .iter()
        .filter_map(|c| c.max_freq_khz)
        .max()
        .and_then(|f| format_freq_ghz(Some(f)));

    let p_badge = match (loc, p_freq.as_deref()) {
        (UiLocale::ZhCn, Some(f)) => format!("{} 核 · {f}", p_cpus.len()),
        (UiLocale::ZhCn, None) => format!("{} 核", p_cpus.len()),
        (UiLocale::EnUs, Some(f)) => format!("{} Cores · {f}", p_cpus.len()),
        (UiLocale::EnUs, None) => format!("{} Cores", p_cpus.len()),
    };
    let e_badge = match (loc, e_freq.as_deref()) {
        (UiLocale::ZhCn, Some(f)) => format!("{} 核 · {f}", e_cpus.len()),
        (UiLocale::ZhCn, None) => format!("{} 核", e_cpus.len()),
        (UiLocale::EnUs, Some(f)) => format!("{} Cores · {f}", e_cpus.len()),
        (UiLocale::EnUs, None) => format!("{} Cores", e_cpus.len()),
    };
    let ht_badge = match loc {
        UiLocale::ZhCn => format!("{} 逻辑核", ht_cpus.len()),
        UiLocale::EnUs => format!("{} Threads", ht_cpus.len()),
    };

    let build_core_group = |title: &str,
                            badge_txt: &str,
                            badge_kind: BadgeKind,
                            group_cpus: &[&LogicalCpuInfo],
                            empty_msg: &str| {
        let card = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
        card.add_css_class("nyx-subcard");

        let g_head = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        let g_title = gtk4::Label::new(Some(title));
        g_title.add_css_class("nyx-nav-title");
        g_title.set_halign(gtk4::Align::Start);
        g_title.set_hexpand(true);

        let g_badge = gtk4::Label::new(None);
        set_badge_state(&g_badge, badge_kind, badge_txt);
        g_badge.add_css_class("nyx-tabular");
        g_head.append(&g_title);
        g_head.append(&g_badge);

        if !group_cpus.is_empty() {
            let group_ids: Vec<u32> = group_cpus.iter().map(|c| c.cpu_id).collect();
            let toggle_group_btn = make_pill_button(tr(loc, "全选/取消", "Toggle All"), false);
            let sel_r = Rc::clone(&selected_rc);
            let togs_r = Rc::clone(&toggles_rc);
            let sync_flag = Rc::clone(&syncing);
            let upd_badge = Rc::clone(&update_sel_badge);
            toggle_group_btn.connect_clicked(move |_| {
                let all_checked = {
                    let s = sel_r.borrow();
                    group_ids.iter().all(|id| s.contains(id))
                };
                {
                    let mut s = sel_r.borrow_mut();
                    for &id in &group_ids {
                        if all_checked {
                            s.remove(&id);
                        } else {
                            s.insert(id);
                        }
                    }
                }
                let snap = sel_r.borrow().clone();
                sync_flag.set(true);
                for (cid, tb) in togs_r.borrow().iter() {
                    if group_ids.contains(cid) {
                        tb.set_active(snap.contains(cid));
                    }
                }
                sync_flag.set(false);
                upd_badge();
            });
            g_head.append(&toggle_group_btn);
        }
        card.append(&g_head);

        if group_cpus.is_empty() {
            let empty = gtk4::Label::new(Some(empty_msg));
            empty.add_css_class("nyx-caption");
            empty.set_halign(gtk4::Align::Start);
            empty.set_wrap(true);
            card.append(&empty);
            return card;
        }

        let grid = gtk4::Grid::builder()
            .column_spacing(6)
            .row_spacing(6)
            .column_homogeneous(true)
            .hexpand(true)
            .build();
        let cols: usize = 4;
        for (idx, info) in group_cpus.iter().enumerate() {
            let chip_lbl = match info.class {
                CpuCoreClass::Performance | CpuCoreClass::Efficiency => {
                    format!("CPU {}", info.cpu_id)
                }
                CpuCoreClass::HyperThread => {
                    let parent_tag = if info.parent_is_efficiency { "E" } else { "P" };
                    format!("CPU {} ({}{})", info.cpu_id, parent_tag, info.sibling_primary_cpu)
                }
            };
            let tb = gtk4::ToggleButton::with_label(&chip_lbl);
            tb.add_css_class("nyx-pill-btn");
            tb.add_css_class("nyx-tabular");
            tb.set_active(selected_rc.borrow().contains(&info.cpu_id));
            set_pointer(&tb);

            let freq_tip = format_freq_ghz(info.max_freq_khz).unwrap_or_default();
            let tip = match (info.class, loc) {
                (CpuCoreClass::Performance, UiLocale::ZhCn) => format!(
                    "P 核主线程 · 逻辑核 CPU {} · 物理核 #{} {}",
                    info.cpu_id, info.physical_core_id, freq_tip
                ),
                (CpuCoreClass::Performance, UiLocale::EnUs) => format!(
                    "P-Core primary · Logical CPU {} · Core #{} {}",
                    info.cpu_id, info.physical_core_id, freq_tip
                ),
                (CpuCoreClass::Efficiency, UiLocale::ZhCn) => format!(
                    "E 核主线程 · 逻辑核 CPU {} · 物理核 #{} {}",
                    info.cpu_id, info.physical_core_id, freq_tip
                ),
                (CpuCoreClass::Efficiency, UiLocale::EnUs) => format!(
                    "E-Core primary · Logical CPU {} · Core #{} {}",
                    info.cpu_id, info.physical_core_id, freq_tip
                ),
                (CpuCoreClass::HyperThread, UiLocale::ZhCn) => format!(
                    "超线程 SMT 逻辑核 · CPU {}（共享 CPU {} 物理核）{}",
                    info.cpu_id, info.sibling_primary_cpu, freq_tip
                ),
                (CpuCoreClass::HyperThread, UiLocale::EnUs) => format!(
                    "Hyper-Threading SMT · CPU {} (sibling of CPU {}) {}",
                    info.cpu_id, info.sibling_primary_cpu, freq_tip
                ),
            };
            tb.set_tooltip_text(Some(tip.trim()));

            let cpu_id = info.cpu_id;
            let sel_r = Rc::clone(&selected_rc);
            let sync_flag = Rc::clone(&syncing);
            let upd_badge = Rc::clone(&update_sel_badge);
            tb.connect_toggled(move |b| {
                if sync_flag.get() {
                    return;
                }
                if b.is_active() {
                    sel_r.borrow_mut().insert(cpu_id);
                } else {
                    sel_r.borrow_mut().remove(&cpu_id);
                }
                upd_badge();
            });

            toggles_rc.borrow_mut().push((cpu_id, tb.clone()));
            grid.attach(&tb, (idx % cols) as i32, (idx / cols) as i32, 1, 1);
        }
        card.append(&grid);
        card
    };

    sections_box.append(&build_core_group(
        if topo.is_hybrid {
            tr(loc, "P 核（性能核心）", "P-Cores (Performance)")
        } else {
            tr(loc, "P 核 / 物理主核", "P-Cores / Primary Physical")
        },
        &p_badge,
        BadgeKind::Accent,
        &p_cpus,
        tr(loc, "未检测到在线性能核心。", "No online performance cores detected."),
    ));
    sections_box.append(&build_core_group(
        tr(loc, "E 核（能效核心）", "E-Cores (Efficiency)"),
        &e_badge,
        if e_cpus.is_empty() {
            BadgeKind::Neutral
        } else {
            BadgeKind::Ok
        },
        &e_cpus,
        tr(
            loc,
            "当前处理器无独立 E 核（非混合大小核架构）。",
            "No separate E-Cores on this processor (homogeneous architecture).",
        ),
    ));
    sections_box.append(&build_core_group(
        tr(loc, "超线程（SMT 逻辑核）", "Hyper-Threading (SMT)"),
        &ht_badge,
        if ht_cpus.is_empty() {
            BadgeKind::Neutral
        } else {
            BadgeKind::Warn
        },
        &ht_cpus,
        tr(
            loc,
            "当前处理器未启用超线程（全部为独立物理核心）。",
            "Hyper-Threading / SMT is not present or disabled on this processor.",
        ),
    ));

    update_sel_badge();

    let core_scroller = gtk4::ScrolledWindow::builder()
        .hscrollbar_policy(gtk4::PolicyType::Never)
        .vscrollbar_policy(gtk4::PolicyType::Automatic)
        .max_content_height(330)
        .propagate_natural_height(true)
        .hexpand(true)
        .child(&sections_box)
        .build();
    root.append(&core_scroller);

    let footer = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let reset_btn = make_pill_button(tr(loc, "恢复自动", "Reset to Auto"), false);
    let spacer = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
    spacer.set_hexpand(true);
    let apply_btn = gtk4::Button::with_label(tr(loc, "应用并保存", "Apply & Save"));
    apply_btn.add_css_class("nyx-action-primary");
    set_pointer(&apply_btn);

    footer.append(&reset_btn);
    footer.append(&spacer);
    footer.append(&apply_btn);
    root.append(&footer);

    enum CpuCommitReport {
        Native {
            saved: Option<Vec<u32>>,
            procs_ok: usize,
            threads_ok: usize,
        },
        WaydroidContainer {
            saved: Option<Vec<u32>>,
            outcome: WaydroidAffinityOutcome,
            host_procs_ok: usize,
        },
        WaydroidSubapp {
            saved: Option<Vec<u32>>,
            pinned_procs: usize,
        },
    }

    let commit_binding: Rc<dyn Fn(Option<Vec<u32>>)> = {
        let mb_w = menu_btn.clone();
        let pop_w = popover.clone();
        let desktop_id = app.desktop_id.clone();
        let app_name = app_title;
        let prefs_r = Rc::clone(cpu_prefs);
        let topo_r = Rc::clone(topo);
        let idx_r = Rc::clone(app_index);
        let rt_c = rt.clone();
        let badge_c = card_badge.clone();
        let coord_c = coord.clone();
        let subapp_pkg_c = waydroid_subapp_pkg;

        Rc::new(move |new_cpus_opt: Option<Vec<u32>>| {
            if rt_c.read_only_mode {
                return;
            }
            let effective_opt = new_cpus_opt.and_then(|mut list| {
                list.sort_unstable();
                list.dedup();
                if list.is_empty()
                    || (!topo_r.all_online_ids.is_empty() && list == topo_r.all_online_ids)
                {
                    None
                } else {
                    Some(list)
                }
            });

            pop_w.popdown();
            set_badge_state(
                &badge_c,
                BadgeKind::Neutral,
                tr(loc, "应用中…", "Applying..."),
            );

            let id_bg = desktop_id.clone();
            let app_bg = app_name.clone();
            let idx_bg = (*idx_r).clone();
            let live_target_cpus = effective_opt
                .clone()
                .unwrap_or_else(|| topo_r.all_online_ids.clone());
            let save_opt = effective_opt;
            let subapp_bg = subapp_pkg_c.clone();
            let mb_fin = mb_w.clone();
            let prefs_fin = Rc::clone(&prefs_r);
            let topo_fin = Rc::clone(&topo_r);
            let id_fin = desktop_id.clone();
            let badge_fin = badge_c.clone();
            let coord_fin = coord_c.clone();
            let lock = Arc::clone(&rt_c.perf_write_lock);

            coord_c.spawn_scoped(
                &rt_c,
                async move {
                    let _guard = lock.lock().await;
                    tokio::task::spawn_blocking(move || -> Result<CpuCommitReport, String> {
                        if is_waydroid_container {
                            let outcome =
                                apply_waydroid_container_cpu_affinity(save_opt.as_deref())
                                    .map_err(|e| e.to_string())?;
                            set_cpu_affinity_pref(&state_root_dir(), &id_bg, save_opt.as_deref())
                                .map_err(|e| e.to_string())?;

                            let mut sampler = selandia_sys::ProcessSampler::new();
                            let running = sampler.sample_all_processes();
                            let host_pids: Vec<i32> = running
                                .iter()
                                .filter(|p| {
                                    p.owned_by_current_user
                                        && idx_bg.resolve_desktop_id_for_process(p)
                                            == Some(id_bg.as_str())
                                })
                                .map(|p| p.pid)
                                .collect();
                            let (host_procs_ok, _) =
                                if !host_pids.is_empty() && !live_target_cpus.is_empty() {
                                    apply_cpu_affinity_to_pids(&host_pids, &live_target_cpus)
                                } else {
                                    (0, 0)
                                };
                            return Ok(CpuCommitReport::WaydroidContainer {
                                saved: save_opt,
                                outcome,
                                host_procs_ok,
                            });
                        }

                        if let Some(ref android_pkg) = subapp_bg {
                            let mut sampler = selandia_sys::ProcessSampler::new();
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
                                            == Some(id_bg.as_str())
                                })
                                .map(|p| p.pid)
                                .collect();
                            let pinned_procs =
                                if !matched_pids.is_empty() && !live_target_cpus.is_empty() {
                                    apply_privileged_pids_cpu_affinity(
                                        &matched_pids,
                                        &live_target_cpus,
                                    )
                                    .map_err(|e| e.to_string())?
                                } else {
                                    0
                                };
                            set_cpu_affinity_pref(&state_root_dir(), &id_bg, save_opt.as_deref())
                                .map_err(|e| e.to_string())?;
                            return Ok(CpuCommitReport::WaydroidSubapp {
                                saved: save_opt,
                                pinned_procs,
                            });
                        }

                        set_cpu_affinity_pref(&state_root_dir(), &id_bg, save_opt.as_deref())
                            .map_err(|e| e.to_string())?;

                        let mut sampler = selandia_sys::ProcessSampler::new();
                        let running = sampler.sample_all_processes();
                        let matched_pids: Vec<i32> = running
                            .iter()
                            .filter(|p| {
                                p.owned_by_current_user
                                    && idx_bg.resolve_desktop_id_for_process(p)
                                        == Some(id_bg.as_str())
                            })
                            .map(|p| p.pid)
                            .collect();
                        let (procs_ok, threads_ok) =
                            if !matched_pids.is_empty() && !live_target_cpus.is_empty() {
                                apply_cpu_affinity_to_pids(&matched_pids, &live_target_cpus)
                            } else {
                                (0, 0)
                            };
                        Ok(CpuCommitReport::Native {
                            saved: save_opt,
                            procs_ok,
                            threads_ok,
                        })
                    })
                    .await
                    .map_err(|e| e.to_string())?
                },
                move |res| match res {
                    Ok(report) => {
                        let saved_ref = match &report {
                            CpuCommitReport::Native { saved, .. }
                            | CpuCommitReport::WaydroidContainer { saved, .. }
                            | CpuCommitReport::WaydroidSubapp { saved, .. } => saved.as_deref(),
                        };
                        match saved_ref {
                            Some(list) => {
                                prefs_fin.borrow_mut().insert(id_fin.clone(), list.to_vec());
                                mb_fin.add_css_class("active");
                            }
                            None => {
                                prefs_fin.borrow_mut().remove(&id_fin);
                                mb_fin.remove_css_class("active");
                            }
                        }
                        let new_lbl = format_cpu_binding_button_label(saved_ref, &topo_fin, loc);
                        mb_fin.set_label(&new_lbl);

                        set_badge_state(&badge_fin, BadgeKind::Ok, "cpu_affinity_prefs.json");

                        let msg = match report {
                            CpuCommitReport::WaydroidContainer {
                                saved,
                                outcome,
                                host_procs_ok,
                            } => {
                                let eff = outcome.effective_cpuset.as_deref().unwrap_or("LXC");
                                let total_p = outcome.container_procs + host_procs_ok;
                                match (saved, loc) {
                                    (Some(list), UiLocale::ZhCn) => format!(
                                        "Waydroid 容器已切至核心 {}（cgroup 实效：{eff}，覆盖 {total_p} 个容器与会话进程并已持久化）",
                                        format_linux_cpulist(&list)
                                    ),
                                    (None, UiLocale::ZhCn) => format!(
                                        "Waydroid 容器已恢复自动调度（cgroup 实效：{eff}，共 {total_p} 个进程）"
                                    ),
                                    (Some(list), UiLocale::EnUs) => format!(
                                        "Waydroid container pinned to CPUs {} (cgroup effective: {eff}, {total_p} processes persisted)",
                                        format_linux_cpulist(&list)
                                    ),
                                    (None, UiLocale::EnUs) => format!(
                                        "Waydroid container reset to automatic scheduling (cgroup effective: {eff})"
                                    ),
                                }
                            }
                            CpuCommitReport::WaydroidSubapp {
                                saved,
                                pinned_procs,
                            } => match (saved, pinned_procs, loc) {
                                (Some(list), n, UiLocale::ZhCn) if n > 0 => format!(
                                    "已通过 Polkit 将运行中的 {app_bg}（{n} 个安卓进程）绑定到核心 {}",
                                    format_linux_cpulist(&list)
                                ),
                                (Some(list), _, UiLocale::ZhCn) => format!(
                                    "已保存 {app_bg} 核心 {}（当前未运行；建议为 Waydroid 容器统一绑核以覆盖所有安卓应用）",
                                    format_linux_cpulist(&list)
                                ),
                                (None, _, UiLocale::ZhCn) => {
                                    format!("已恢复 {app_bg} 为自动核心调度")
                                }
                                (Some(list), n, UiLocale::EnUs) if n > 0 => format!(
                                    "Pinned live {app_bg} ({n} Android processes) to CPUs {} via Polkit",
                                    format_linux_cpulist(&list)
                                ),
                                (Some(list), _, UiLocale::EnUs) => format!(
                                    "Saved CPU binding {} for {app_bg} (not currently running; pin Waydroid container for persistent Android defaults)",
                                    format_linux_cpulist(&list)
                                ),
                                (None, _, UiLocale::EnUs) => {
                                    format!("Reset {app_bg} to automatic CPU scheduling")
                                }
                            },
                            CpuCommitReport::Native {
                                saved,
                                procs_ok,
                                threads_ok,
                            } => match (saved, procs_ok, loc) {
                                (Some(list), n, UiLocale::ZhCn) if n > 0 => format!(
                                    "已为 {app_bg} 绑定核心 {}（已实时作用于 {n} 个运行中进程 / {threads_ok} 线程）",
                                    format_linux_cpulist(&list)
                                ),
                                (Some(list), _, UiLocale::ZhCn) => format!(
                                    "已为 {app_bg} 绑定核心 {}（下次启动生效）",
                                    format_linux_cpulist(&list)
                                ),
                                (None, n, UiLocale::ZhCn) if n > 0 => format!(
                                    "已恢复 {app_bg} 为自动调度（已解除 {n} 个运行中进程的绑核）"
                                ),
                                (None, _, UiLocale::ZhCn) => {
                                    format!("已恢复 {app_bg} 为自动调度全部 CPU 核心")
                                }
                                (Some(list), n, UiLocale::EnUs) if n > 0 => format!(
                                    "Pinned {app_bg} to CPUs {} (applied live to {n} processes / {threads_ok} threads)",
                                    format_linux_cpulist(&list)
                                ),
                                (Some(list), _, UiLocale::EnUs) => format!(
                                    "Pinned {app_bg} to CPUs {} (applies on next launch)",
                                    format_linux_cpulist(&list)
                                ),
                                (None, n, UiLocale::EnUs) if n > 0 => format!(
                                    "Reset {app_bg} to automatic CPU scheduling ({n} live processes restored)"
                                ),
                                (None, _, UiLocale::EnUs) => {
                                    format!("Reset {app_bg} to automatic CPU scheduling")
                                }
                            },
                        };
                        coord_fin.toast(&msg);
                    }
                    Err(err) => {
                        set_badge_state(
                            &badge_fin,
                            BadgeKind::Err,
                            tr(loc, "未生效", "Not Applied"),
                        );
                        let is_cancel = err.contains("cancelled");
                        let msg = if is_cancel {
                            tr(
                                loc,
                                "已取消 Polkit 授权，容器核心绑定未变更。",
                                "Polkit authentication cancelled; CPU binding unchanged.",
                            )
                            .to_string()
                        } else {
                            match loc {
                                UiLocale::ZhCn => format!("保存 CPU 绑核配置失败：{err}"),
                                UiLocale::EnUs => format!("Failed saving CPU affinity: {err}"),
                            }
                        };
                        coord_fin.toast(&msg);
                    }
                },
            );
        })
    };

    {
        let commit_fn = Rc::clone(&commit_binding);
        reset_btn.connect_clicked(move |_| commit_fn(None));
    }
    {
        let sel_r = Rc::clone(&selected_rc);
        let commit_fn = Rc::clone(&commit_binding);
        let coord_c = coord.clone();
        apply_btn.connect_clicked(move |_| {
            let chosen: Vec<u32> = sel_r.borrow().iter().copied().collect();
            if chosen.is_empty() {
                coord_c.toast(tr(
                    loc,
                    "请至少勾选 1 个 CPU 核心，或点击「恢复自动」。",
                    "Select at least 1 CPU core, or click Reset to Auto.",
                ));
                return;
            }
            commit_fn(Some(chosen));
        });
    }

    popover.set_child(Some(&root));
    popover
}

#[cfg(test)]
mod tests {
    use super::*;
    use selandia_design::validate_single_language_copy;

    #[test]
    fn mangohud_preset_and_position_copy_obeys_strict_single_language_rules() {
        for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
            for preset in MangoHudPreset::ALL {
                let (title, tag, desc) = mangohud_preset_copy(preset, loc);
                assert!(
                    validate_single_language_copy(loc, title).is_ok(),
                    "invalid title for {preset:?} ({loc:?}): {title}"
                );
                assert!(
                    validate_single_language_copy(loc, tag).is_ok(),
                    "invalid tag for {preset:?} ({loc:?}): {tag}"
                );
                assert!(
                    validate_single_language_copy(loc, desc).is_ok(),
                    "invalid desc for {preset:?} ({loc:?}): {desc}"
                );
            }
            for pos in MangoHudPosition::ALL {
                let lbl = mangohud_position_label(pos, loc);
                assert!(
                    validate_single_language_copy(loc, lbl).is_ok(),
                    "invalid pos for {pos:?} ({loc:?}): {lbl}"
                );
            }
        }
    }

    #[test]
    fn cpu_topology_and_affinity_badges_obey_strict_single_language_rules() {
        let hybrid_ht = CpuTopologyInfo {
            model_name: "Intel Core".into(),
            cpus: Vec::new(),
            p_core_ids: vec![0, 2, 4, 6],
            e_core_ids: vec![8, 9, 10, 11],
            ht_thread_ids: vec![1, 3, 5, 7],
            all_online_ids: (0..12).collect(),
            is_hybrid: true,
            has_smt: true,
        };
        for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
            let topo_lbl = format_cpu_topology_badge(&hybrid_ht, loc);
            assert!(
                validate_single_language_copy(loc, &topo_lbl).is_ok(),
                "invalid topo badge ({loc:?}): {topo_lbl}"
            );
            for sample in [
                None,
                Some(&[0, 2, 4, 6][..]),
                Some(&[8, 9, 10, 11][..]),
                Some(&[1, 3, 5, 7][..]),
                Some(&[0, 1, 2, 3, 4, 5, 6, 7][..]),
                Some(&[0, 1, 8][..]),
            ] {
                let lbl = format_cpu_binding_button_label(sample, &hybrid_ht, loc);
                assert!(
                    validate_single_language_copy(loc, &lbl).is_ok(),
                    "invalid cpu binding label ({loc:?}): {lbl}"
                );
            }
        }
    }
}
