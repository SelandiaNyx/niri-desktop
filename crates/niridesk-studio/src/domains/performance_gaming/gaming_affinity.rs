//! Domain 6 Submodule — MangoHud Gaming Overlay Presets, Per-Application GPU Routing,
//! and Categorized CPU Core Affinity (`P-Core` / `E-Core` / `Hyper-Threading` / `Waydroid` LXC).
//!
//! - **What this file owns**:
//!   1. Card `"perf-mangohud"` (sub-tab `"gaming"`): 4-preset MangoHud gaming HUD switcher
//!      (`Minimal` / `Horizontal` / `Detailed` / `Full`), 4-corner HUD placement pills, and
//!      atomic `MangoHud.conf` persistence with dynamically discovered `pci_dev`.
//!   2. Card `"perf-gpu-routing"` (also anchored as `"perf-app-profiles"`, sub-tab `"gaming"`):
//!      Per-application `Auto` / `dGPU` / `iGPU` routing (`gpu_app_prefs.json`), categorized CPU core
//!      affinity popover (`P-Cores`, `E-Cores`, `SMT` / `Hyper-Threading`, live `/proc` PID
//!      re-pinning, and Polkit-backed `Waydroid` container/sub-app `cgroup v2 cpuset` pinning),
//!      plus inline unified launch recipe controls (`GameMode`, `MangoHud`, `Force Wayland`, and
//!      validated `custom_env` variables synced live to `app_launch_profiles.json`).
//! - **Explicitly does NOT touch**: Never builds the outer 5-sub-tab workspace, never hardcodes
//!   CPU topologies or PCI BDFs (Rule 1), and never runs Polkit calls in `read_only_mode`.
//! - **Fault-isolation & safety boundaries**: Uses `coord.spawn_scoped` for async persistence and
//!   Polkit elevation; dynamic app names, desktop IDs, and CPU models carry `"nd-user-content"`.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::rc::{Rc, Weak};
use std::sync::Arc;
use std::time::Duration;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    AppLaunchProfile, CpuCoreClass, CpuTopologyInfo, DesktopAppEntry, GpuLaunchMode,
    LogicalCpuInfo, MangoHudPosition, MangoHudPreset, SystemOpsError, WaydroidAffinityOutcome,
    apply_cpu_affinity_to_pids, apply_mangohud_preset, apply_privileged_pids_cpu_affinity,
    apply_waydroid_container_cpu_affinity, format_linux_cpulist, is_waydroid_container_desktop_id,
    launch_desktop_app_with_profile, load_app_launch_profiles, read_waydroid_effective_cpuset,
    set_app_launch_profile, set_cpu_affinity_pref, set_gpu_app_routing_pref, state_root_dir,
    validate_env_var_name, validate_env_var_value, waydroid_subapp_android_package,
};

use crate::domains::{
    BadgeKind, DesktopAppIndex, DomainCoordinator, app_icon_widget, append_tile_to_grid,
    build_disclosure, build_list, build_list_row, build_section_card, build_segmented,
    build_tile_grid, clear_box_children, configure_ellipsize, make_pill_button, score_search_match,
    set_badge_state, set_pill_active, set_pointer,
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
        mh_install_badge.set_tooltip_text(Some(tr(
            loc,
            "可前往「软件包与安全 → 仓库搜索」安装 mangohud",
            "Install mangohud from Packages & Security → Repo Search",
        )));
    }

    let mh_status_badge = gtk4::Label::new(None);
    set_badge_state(
        &mh_status_badge,
        BadgeKind::Neutral,
        tr(loc, "配置文件", "Config"),
    );
    mh_status_badge.set_tooltip_text(Some("MangoHud.conf"));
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

    let mh_grid = build_tile_grid(4);

    let mh_buttons: Rc<RefCell<Vec<(MangoHudPreset, gtk4::Button)>>> =
        Rc::new(RefCell::new(Vec::new()));

    for preset in MangoHudPreset::ALL {
        let (title, tag, desc) = mangohud_preset_copy(preset, loc);
        let btn = gtk4::Button::new();
        btn.add_css_class("nd-tile");
        if preset == initial.mangohud.active_preset {
            btn.add_css_class("selected");
        }
        set_pointer(&btn);

        let top = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        top.set_valign(gtk4::Align::Center);
        let t_lbl = gtk4::Label::new(Some(title));
        t_lbl.add_css_class("nd-row-title");
        t_lbl.set_halign(gtk4::Align::Start);
        t_lbl.set_hexpand(true);
        configure_ellipsize(&t_lbl, 16);

        let tag_lbl = gtk4::Label::new(Some(tag));
        tag_lbl.add_css_class("nd-badge");
        tag_lbl.add_css_class("nd-badge-accent");
        tag_lbl.set_valign(gtk4::Align::Center);
        top.append(&t_lbl);
        top.append(&tag_lbl);

        btn.set_child(Some(&top));

        let full_tip = format!("{title} · {tag}\n{desc}");
        if runtime.read_only_mode {
            btn.set_sensitive(false);
            btn.set_tooltip_text(Some(&match loc {
                UiLocale::ZhCn => format!("只读预览模式\n{full_tip}"),
                UiLocale::EnUs => format!("Read-only preview\n{full_tip}"),
            }));
        } else {
            btn.set_tooltip_text(Some(&full_tip));
        }

        append_tile_to_grid(&mh_grid, &btn, 155);
        mh_buttons.borrow_mut().push((preset, btn));
    }
    mh_body.append(&mh_grid);

    let mh_details_list = build_list();
    let mh_pos_row = build_list_row(
        None,
        tr(loc, "浮层角落位置", "HUD Corner"),
        None,
        false,
    );

    let pos_opts: Vec<(MangoHudPosition, &str, Option<&str>)> = MangoHudPosition::ALL
        .iter()
        .map(|&pos| {
            let lbl = mangohud_position_label(pos, loc);
            (pos, lbl, Some(lbl))
        })
        .collect();
    type MangoHudSaveSlot = Rc<
        RefCell<Option<Rc<dyn Fn(MangoHudPreset, MangoHudPosition, MangoHudPreset, MangoHudPosition)>>>,
    >;
    let mh_pos_seg_slot: Rc<RefCell<Option<crate::domains::SegmentedControl<MangoHudPosition>>>> =
        Rc::new(RefCell::new(None));
    let mh_save_slot: MangoHudSaveSlot = Rc::new(RefCell::new(None));
    let mh_pos_seg = {
        let cur_preset = Rc::clone(&active_mh_preset);
        let cur_pos = Rc::clone(&active_mh_pos);
        let save_slot = Rc::clone(&mh_save_slot);
        let read_only = runtime.read_only_mode;
        build_segmented(&pos_opts, initial.mangohud.position, move |target_pos| {
            if read_only {
                return;
            }
            let preset_now = cur_preset.get();
            let prev_pos = cur_pos.get();
            if prev_pos == target_pos {
                return;
            }
            cur_pos.set(target_pos);
            if let Some(ref save_mh) = *save_slot.borrow() {
                save_mh(preset_now, target_pos, preset_now, prev_pos);
            }
        })
    };
    if runtime.read_only_mode {
        mh_pos_seg.set_sensitive(false);
    }
    *mh_pos_seg_slot.borrow_mut() = Some(mh_pos_seg.clone());
    mh_pos_row.trailing.append(&mh_pos_seg.container);
    mh_details_list.append(&mh_pos_row.root);

    let pci_caption_txt = preferred_pci_bdf
        .as_deref()
        .map(|bdf| format!("pci_dev={bdf}"))
        .unwrap_or_default();
    let mh_pci_row = build_list_row(
        None,
        tr(loc, "目标显卡 PCIe 总线", "Target GPU PCIe Bus"),
        None,
        false,
    );
    let mh_pci_lbl = gtk4::Label::new(Some(&pci_caption_txt));
    mh_pci_lbl.add_css_class("nd-caption");
    mh_pci_lbl.add_css_class("nd-tabular");
    mh_pci_lbl.add_css_class("nd-user-content");
    mh_pci_row.trailing.append(&mh_pci_lbl);
    mh_pci_row.root.set_visible(!pci_caption_txt.is_empty());
    mh_details_list.append(&mh_pci_row.root);

    let mh_details_disc = build_disclosure(
        tr(loc, "MangoHud 位置与显卡细项", "MangoHud Placement & PCIe Details"),
        None,
        false,
        &mh_details_list,
    );
    mh_body.append(&mh_details_disc);

    let mh_req_seq = Rc::new(Cell::new(0_u64));
    let persist_mangohud: Rc<dyn Fn(MangoHudPreset, MangoHudPosition, MangoHudPreset, MangoHudPosition)> = {
        let rt = runtime.clone();
        let badge = mh_status_badge;
        let pci_lbl = mh_pci_lbl;
        let pci_row_w = mh_pci_row.root;
        let coord_c = coord.clone();
        let pref_pci = preferred_pci_bdf;
        let seq_r = Rc::clone(&mh_req_seq);
        let cur_preset_r = Rc::clone(&active_mh_preset);
        let cur_pos_r = Rc::clone(&active_mh_pos);
        let all_mh_r = Rc::clone(&mh_buttons);
        let pos_seg_r = Rc::clone(&mh_pos_seg_slot);
        Rc::new(move |preset, pos, prev_preset, prev_pos| {
            if rt.read_only_mode {
                return;
            }
            let seq = seq_r.get().wrapping_add(1);
            seq_r.set(seq);
            let lock = Arc::clone(&rt.perf_write_lock);
            let badge_done = badge.clone();
            let pci_done = pci_lbl.clone();
            let pci_row_done = pci_row_w.clone();
            let coord_done = coord_c.clone();
            let pci_bg = pref_pci.clone();
            let seq_done = Rc::clone(&seq_r);
            let preset_done = Rc::clone(&cur_preset_r);
            let pos_done = Rc::clone(&cur_pos_r);
            let mh_btns_done = Rc::clone(&all_mh_r);
            let pos_seg_done = Rc::clone(&pos_seg_r);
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
                        if seq_done.get() == seq {
                            set_badge_state(
                                &badge_done,
                                BadgeKind::Ok,
                                tr(loc, "已应用", "Applied"),
                            );
                            badge_done.set_tooltip_text(Some("MangoHud.conf"));
                        }
                        if let Some(bdf) = status.pci_dev {
                            pci_done.set_text(&format!("pci_dev={bdf}"));
                            pci_row_done.set_visible(true);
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
                        // Roll back the optimistic selection if no newer click superseded this save.
                        if seq_done.get() == seq {
                            preset_done.set(prev_preset);
                            pos_done.set(prev_pos);
                            for (p, b) in mh_btns_done.borrow().iter() {
                                if *p == prev_preset {
                                    b.add_css_class("selected");
                                } else {
                                    b.remove_css_class("selected");
                                }
                            }
                            if let Some(seg) = pos_seg_done.borrow().as_ref() {
                                seg.set_active(prev_pos);
                            }
                            set_badge_state(
                                &badge_done,
                                BadgeKind::Err,
                                tr(loc, "写入失败", "Save Failed"),
                            );
                            badge_done.set_tooltip_text(Some(&err));
                        }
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
    *mh_save_slot.borrow_mut() = Some(Rc::clone(&persist_mangohud));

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
            let prev_preset = cur_preset.get();
            let pos_now = cur_pos.get();
            cur_preset.set(target_preset);
            for (p, b) in all_mh.borrow().iter() {
                if *p == target_preset {
                    b.add_css_class("selected");
                } else {
                    b.remove_css_class("selected");
                }
            }
            save_mh(target_preset, pos_now, prev_preset, pos_now);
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

pub(crate) fn format_custom_env_button_label(count: usize, locale: UiLocale) -> String {
    if count == 0 {
        tr(locale, "环境变量", "Custom Env").to_string()
    } else {
        match locale {
            UiLocale::ZhCn => format!("环境变量 ({count})"),
            UiLocale::EnUs => format!("Custom Env ({count})"),
        }
    }
}

fn persist_launch_profile_async<F>(
    rt: &StudioRuntime,
    coord: &DomainCoordinator,
    badge: &gtk4::Label,
    desktop_id: &str,
    profile: AppLaunchProfile,
    loc: UiLocale,
    on_err: F,
) where
    F: FnOnce() + 'static,
{
    let lock = Arc::clone(&rt.perf_write_lock);
    let id_bg = desktop_id.to_string();
    let badge_fin = badge.clone();
    let coord_fin = coord.clone();
    set_badge_state(
        badge,
        BadgeKind::Neutral,
        tr(loc, "保存中…", "Saving..."),
    );
    coord.spawn_scoped(
        rt,
        async move {
            let _guard = lock.lock().await;
            tokio::task::spawn_blocking(move || {
                set_app_launch_profile(&state_root_dir(), &id_bg, &profile)
                    .map_err(|e| e.to_string())
            })
            .await
            .map_err(|e| e.to_string())?
        },
        move |res| match res {
            Ok(()) => {
                set_badge_state(&badge_fin, BadgeKind::Ok, tr(loc, "已保存", "Saved"));
                badge_fin.set_tooltip_text(Some("app_launch_profiles.json"));
            }
            Err(err) => {
                on_err();
                set_badge_state(
                    &badge_fin,
                    BadgeKind::Err,
                    tr(loc, "保存失败", "Save Failed"),
                );
                badge_fin.set_tooltip_text(Some(&err));
                coord_fin.toast(&match loc {
                    UiLocale::ZhCn => format!("保存应用启动配方失败：{err}"),
                    UiLocale::EnUs => format!("Failed saving app launch profile: {err}"),
                });
            }
        },
    );
}

fn build_custom_env_popover(
    menu_btn: &gtk4::MenuButton,
    app: &DesktopAppEntry,
    profiles_map: &Rc<RefCell<BTreeMap<String, AppLaunchProfile>>>,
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
    root.add_css_class("nd-cpu-popover-body");
    root.set_size_request(390, -1);

    let head = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let icon_w = app_icon_widget(app.icon.as_deref(), "application-x-executable-symbolic", 22);
    let title_lbl = gtk4::Label::new(Some(app.localized_name(loc.as_code())));
    title_lbl.add_css_class("nd-nav-title");
    title_lbl.add_css_class("nd-user-content");
    title_lbl.set_halign(gtk4::Align::Start);
    title_lbl.set_hexpand(true);
    configure_ellipsize(&title_lbl, 28);

    let tag = gtk4::Label::new(Some("custom_env"));
    tag.add_css_class("nd-badge");
    tag.add_css_class("nd-user-content");
    head.append(&icon_w);
    head.append(&title_lbl);
    head.append(&tag);
    root.append(&head);

    let hint_lbl = gtk4::Label::new(Some(tr(
        loc,
        "变量名须由大写字母、数字与下划线组成（不能以数字开头），禁止注入高危系统与链接器变量。",
        "Variable names must match ^[A-Z_][A-Z0-9_]*$; dangerous linker and session variables are blocked.",
    )));
    hint_lbl.add_css_class("nd-caption");
    hint_lbl.set_halign(gtk4::Align::Start);
    hint_lbl.set_xalign(0.0);
    hint_lbl.set_wrap(true);
    root.append(&hint_lbl);

    let env_list_box = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    let env_scroller = gtk4::ScrolledWindow::builder()
        .hscrollbar_policy(gtk4::PolicyType::Never)
        .vscrollbar_policy(gtk4::PolicyType::Automatic)
        .max_content_height(180)
        .propagate_natural_height(true)
        .hexpand(true)
        .child(&env_list_box)
        .build();
    root.append(&env_scroller);

    let add_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    let key_entry = gtk4::Entry::builder()
        .placeholder_text(tr(loc, "变量名", "VAR_NAME"))
        .hexpand(true)
        .build();
    key_entry.add_css_class("nd-user-content");
    key_entry.update_property(&[gtk4::accessible::Property::Label(tr(
        loc,
        "环境变量名",
        "Environment variable name",
    ))]);

    let val_entry = gtk4::Entry::builder()
        .placeholder_text(tr(loc, "变量值", "value"))
        .hexpand(true)
        .build();
    val_entry.add_css_class("nd-user-content");
    val_entry.update_property(&[gtk4::accessible::Property::Label(tr(
        loc,
        "环境变量值",
        "Environment variable value",
    ))]);

    let add_btn = gtk4::Button::with_label(tr(loc, "添加", "Add"));
    add_btn.add_css_class("nd-action-primary");
    set_pointer(&add_btn);
    add_row.append(&key_entry);
    add_row.append(&val_entry);
    add_row.append(&add_btn);
    root.append(&add_row);

    let err_lbl = gtk4::Label::new(None);
    err_lbl.add_css_class("nd-caption");
    err_lbl.add_css_class("nd-user-content");
    err_lbl.set_halign(gtk4::Align::Start);
    err_lbl.set_xalign(0.0);
    err_lbl.set_wrap(true);
    err_lbl.set_visible(false);
    root.append(&err_lbl);

    let footer = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let clear_btn = make_pill_button(tr(loc, "清空环境变量", "Clear Env"), false);
    footer.append(&clear_btn);
    root.append(&footer);

    let sync_btn_badge = move |mb: &gtk4::MenuButton, count: usize| {
        mb.set_label(&format_custom_env_button_label(count, loc));
        if count > 0 {
            mb.add_css_class("active");
        } else {
            mb.remove_css_class("active");
        }
    };

    type CallbackSlot = Rc<RefCell<Option<Rc<dyn Fn()>>>>;
    type CallbackWeakSlot = Weak<RefCell<Option<Rc<dyn Fn()>>>>;
    let render_env_rows: CallbackSlot = Rc::new(RefCell::new(None));
    let render_env_weak: CallbackWeakSlot = Rc::downgrade(&render_env_rows);
    let render_fn: Rc<dyn Fn()> = {
        let lb = env_list_box;
        let mb = menu_btn.clone();
        let did = app.desktop_id.clone();
        let map_r = Rc::clone(profiles_map);
        let rt_c = rt.clone();
        let coord_c = coord.clone();
        let badge_c = card_badge.clone();
        let render_slot = render_env_weak.clone();

        Rc::new(move || {
            clear_box_children(&lb);
            let env_entries: Vec<(String, String)> = map_r
                .borrow()
                .get(&did)
                .map(|p| p.custom_env.iter().map(|(k, v)| (k.clone(), v.clone())).collect())
                .unwrap_or_default();
            sync_btn_badge(&mb, env_entries.len());

            if env_entries.is_empty() {
                let empty = gtk4::Label::new(Some(tr(
                    loc,
                    "尚未配置自定义环境变量。",
                    "No custom environment variables configured.",
                )));
                empty.add_css_class("nd-caption");
                empty.set_halign(gtk4::Align::Start);
                lb.append(&empty);
                return;
            }

            for (k, v) in env_entries {
                let erow = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
                erow.add_css_class("nd-row");
                erow.add_css_class("compact");
                let kv_lbl = gtk4::Label::new(Some(&format!("{k}={v}")));
                kv_lbl.add_css_class("nd-caption");
                kv_lbl.add_css_class("nd-tabular");
                kv_lbl.add_css_class("nd-user-content");
                kv_lbl.set_halign(gtk4::Align::Start);
                kv_lbl.set_hexpand(true);
                configure_ellipsize(&kv_lbl, 34);

                let rm_btn = make_pill_button(tr(loc, "移除", "Remove"), false);
                let key_del = k;
                let id_c = did.clone();
                let map_c = Rc::clone(&map_r);
                let rt_inner = rt_c.clone();
                let coord_inner = coord_c.clone();
                let badge_inner = badge_c.clone();
                let slot_c = render_slot.clone();

                rm_btn.connect_clicked(move |_| {
                    if rt_inner.read_only_mode {
                        return;
                    }
                    let (prev_profile, updated) = {
                        let mut m = map_c.borrow_mut();
                        let prev = m.get(&id_c).cloned();
                        let entry = m.entry(id_c.clone()).or_default();
                        entry.custom_env.remove(&key_del);
                        let snap = entry.clone();
                        if snap.is_default() {
                            m.remove(&id_c);
                        }
                        (prev, snap)
                    };
                    let map_rb = Rc::clone(&map_c);
                    let id_rb = id_c.clone();
                    let slot_rb = slot_c.clone();
                    persist_launch_profile_async(
                        &rt_inner,
                        &coord_inner,
                        &badge_inner,
                        &id_c,
                        updated,
                        loc,
                        move || {
                            let mut m = map_rb.borrow_mut();
                            match prev_profile {
                                Some(p) => {
                                    m.insert(id_rb, p);
                                }
                                None => {
                                    m.remove(&id_rb);
                                }
                            }
                            drop(m);
                            if let Some(rc) = slot_rb.upgrade()
                                && let Some(ref f) = *rc.borrow()
                            {
                                f();
                            }
                        },
                    );
                    if let Some(rc) = slot_c.upgrade()
                        && let Some(ref f) = *rc.borrow()
                    {
                        f();
                    }
                });

                erow.append(&kv_lbl);
                erow.append(&rm_btn);
                lb.append(&erow);
            }
        })
    };
    *render_env_rows.borrow_mut() = Some(Rc::clone(&render_fn));
    render_fn();
    {
        let slot_clear = Rc::clone(&render_env_rows);
        popover.connect_destroy(move |_| {
            *slot_clear.borrow_mut() = None;
        });
    }

    let do_add: Rc<dyn Fn()> = {
        let did = app.desktop_id.clone();
        let map_c = Rc::clone(profiles_map);
        let rt_c = rt.clone();
        let coord_c = coord.clone();
        let badge_c = card_badge.clone();
        let k_ent = key_entry.clone();
        let v_ent = val_entry.clone();
        let e_lbl = err_lbl;
        let slot_c = render_env_weak.clone();

        Rc::new(move || {
            if rt_c.read_only_mode {
                return;
            }
            let k_raw = k_ent.text();
            let key = k_raw.trim();
            let val = v_ent.text().to_string();
            if let Err(err) =
                validate_env_var_name(key).and_then(|()| validate_env_var_value(&val))
            {
                let msg = match loc {
                    UiLocale::ZhCn => format!("变量校验失败：{err}"),
                    UiLocale::EnUs => format!("Validation error: {err}"),
                };
                e_lbl.set_text(&msg);
                e_lbl.set_visible(true);
                return;
            }
            e_lbl.set_visible(false);
            let (prev_profile, updated) = {
                let mut m = map_c.borrow_mut();
                let prev = m.get(&did).cloned();
                let entry = m.entry(did.clone()).or_default();
                entry.custom_env.insert(key.to_string(), val);
                (prev, entry.clone())
            };
            k_ent.set_text("");
            v_ent.set_text("");
            let map_rb = Rc::clone(&map_c);
            let id_rb = did.clone();
            let slot_rb = slot_c.clone();
            persist_launch_profile_async(
                &rt_c,
                &coord_c,
                &badge_c,
                &did,
                updated,
                loc,
                move || {
                    let mut m = map_rb.borrow_mut();
                    match prev_profile {
                        Some(p) => {
                            m.insert(id_rb, p);
                        }
                        None => {
                            m.remove(&id_rb);
                        }
                    }
                    drop(m);
                    if let Some(rc) = slot_rb.upgrade()
                        && let Some(ref f) = *rc.borrow()
                    {
                        f();
                    }
                },
            );
            if let Some(rc) = slot_c.upgrade()
                && let Some(ref f) = *rc.borrow()
            {
                f();
            }
        })
    };
    {
        let add_fn = Rc::clone(&do_add);
        add_btn.connect_clicked(move |_| add_fn());
    }
    {
        let add_fn = Rc::clone(&do_add);
        key_entry.connect_activate(move |_| add_fn());
    }
    {
        let add_fn = do_add;
        val_entry.connect_activate(move |_| add_fn());
    }

    {
        let did = app.desktop_id.clone();
        let map_c = Rc::clone(profiles_map);
        let rt_c = rt.clone();
        let coord_c = coord.clone();
        let badge_c = card_badge.clone();
        let slot_c = render_env_weak;

        clear_btn.connect_clicked(move |_| {
            if rt_c.read_only_mode {
                return;
            }
            let (prev_profile, updated) = {
                let mut m = map_c.borrow_mut();
                let prev = m.get(&did).cloned();
                let entry = m.entry(did.clone()).or_default();
                entry.custom_env.clear();
                let snap = entry.clone();
                if snap.is_default() {
                    m.remove(&did);
                }
                (prev, snap)
            };
            let map_rb = Rc::clone(&map_c);
            let id_rb = did.clone();
            let slot_rb = slot_c.clone();
            persist_launch_profile_async(
                &rt_c,
                &coord_c,
                &badge_c,
                &did,
                updated,
                loc,
                move || {
                    let mut m = map_rb.borrow_mut();
                    match prev_profile {
                        Some(p) => {
                            m.insert(id_rb, p);
                        }
                        None => {
                            m.remove(&id_rb);
                        }
                    }
                    drop(m);
                    if let Some(rc) = slot_rb.upgrade()
                        && let Some(ref f) = *rc.borrow()
                    {
                        f();
                    }
                },
            );
            if let Some(rc) = slot_c.upgrade()
                && let Some(ref f) = *rc.borrow()
            {
                f();
            }
        });
    }

    popover.set_child(Some(&root));
    popover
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
        return match locale {
            UiLocale::ZhCn => format!("P 核 + 超线程 ({compact})"),
            UiLocale::EnUs => format!("P+HT ({compact})"),
        };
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
    root.add_css_class("nd-cpu-popover-body");
    root.set_size_request(410, -1);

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

    let model_lbl = gtk4::Label::new(Some(&topo.model_name));
    model_lbl.add_css_class("nd-caption");
    model_lbl.add_css_class("nd-user-content");
    model_lbl.set_halign(gtk4::Align::Start);
    configure_ellipsize(&model_lbl, 38);
    title_col.append(&app_lbl);
    title_col.append(&model_lbl);
    head.append(&title_col);

    let sel_badge = gtk4::Label::new(None);
    sel_badge.add_css_class("nd-badge");
    sel_badge.add_css_class("nd-badge-accent");
    sel_badge.add_css_class("nd-tabular");
    sel_badge.set_valign(gtk4::Align::Center);
    head.append(&sel_badge);
    root.append(&head);

    let is_waydroid_container = is_waydroid_container_desktop_id(&app.desktop_id);
    let waydroid_subapp_pkg = waydroid_subapp_android_package(&app.desktop_id);
    if is_waydroid_container {
        let note_lbl = gtk4::Label::new(Some(tr(
            loc,
            "正在读取当前 Waydroid 容器 cgroup cpuset 状态…",
            "Checking live Waydroid container cgroup cpuset...",
        )));
        note_lbl.add_css_class("nd-caption");
        note_lbl.set_halign(gtk4::Align::Start);
        note_lbl.set_xalign(0.0);
        note_lbl.set_wrap(true);
        root.append(&note_lbl);
        let note_w = note_lbl.downgrade();
        coord.spawn_scoped(
            rt,
            async move {
                tokio::task::spawn_blocking(read_waydroid_effective_cpuset)
                    .await
                    .ok()
                    .flatten()
            },
            move |live_eff| {
                let Some(lbl) = note_w.upgrade() else {
                    return;
                };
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
                lbl.set_text(&note_txt);
            },
        );
    } else if waydroid_subapp_pkg.is_some() {
        let note_lbl = gtk4::Label::new(Some(tr(
            loc,
            "Waydroid 安卓子应用：保存将通过 Polkit 实时绑定当前运行中的安卓进程；若需所有安卓应用持久运行于指定核心，请直接为 Waydroid 容器绑核。",
            "Waydroid Android app: pins live processes via Polkit; to persist across all Android launches, pin the main Waydroid container entry.",
        )));
        note_lbl.add_css_class("nd-caption");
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
        if let Some(child) = quick_flow.last_child() {
            child.set_focusable(false);
        }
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
        card.add_css_class("nd-inset");

        let g_head = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        let g_title = gtk4::Label::new(Some(title));
        g_title.add_css_class("nd-row-title");
        g_title.set_halign(gtk4::Align::Start);
        g_title.set_hexpand(true);

        let g_badge = gtk4::Label::new(None);
        set_badge_state(&g_badge, badge_kind, badge_txt);
        g_badge.add_css_class("nd-tabular");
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
            empty.add_css_class("nd-caption");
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
            tb.add_css_class("nd-pill-btn");
            tb.add_css_class("nd-tabular");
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
            tr(loc, "物理主核", "Primary Physical Cores")
        },
        &p_badge,
        BadgeKind::Accent,
        &p_cpus,
        tr(loc, "未检测到在线性能核心。", "No online performance cores detected."),
    ));
    if topo.is_hybrid || !e_cpus.is_empty() {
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
    }
    if topo.has_smt || !ht_cpus.is_empty() {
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
    }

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
    apply_btn.add_css_class("nd-action-primary");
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

    enum CpuCommitError {
        Cancelled,
        Failed(String),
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
            let rt_exec = rt_c.clone();
            let coord_exec = coord_c.clone();
            let lock = Arc::clone(&rt_c.perf_write_lock);

            let needs_polkit = is_waydroid_container || subapp_bg.is_some();
            let execute_commit = move || {
                set_badge_state(
                    &badge_fin,
                    BadgeKind::Neutral,
                    tr(loc, "应用中…", "Applying..."),
                );
                let badge_done = badge_fin.clone();
                coord_exec.spawn_scoped(
                    &rt_exec,
                    async move {
                        let _guard = lock.lock().await;
                        tokio::task::spawn_blocking(
                            move || -> Result<CpuCommitReport, CpuCommitError> {
                                if is_waydroid_container {
                                    let outcome = apply_waydroid_container_cpu_affinity(
                                        save_opt.as_deref(),
                                    )
                                    .map_err(|e| match e {
                                        SystemOpsError::PermissionDenied(_) => {
                                            CpuCommitError::Cancelled
                                        }
                                        other => CpuCommitError::Failed(other.to_string()),
                                    })?;
                                    set_cpu_affinity_pref(
                                        &state_root_dir(),
                                        &id_bg,
                                        save_opt.as_deref(),
                                    )
                                    .map_err(|e| CpuCommitError::Failed(e.to_string()))?;

                                    let mut sampler = niridesk_sys::ProcessSampler::new();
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
                                            apply_cpu_affinity_to_pids(
                                                &host_pids,
                                                &live_target_cpus,
                                            )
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
                                    let mut sampler = niridesk_sys::ProcessSampler::new();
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
                                        if !matched_pids.is_empty() && !live_target_cpus.is_empty()
                                        {
                                            apply_privileged_pids_cpu_affinity(
                                                &matched_pids,
                                                &live_target_cpus,
                                            )
                                            .map_err(|e| match e {
                                                SystemOpsError::PermissionDenied(_) => {
                                                    CpuCommitError::Cancelled
                                                }
                                                other => CpuCommitError::Failed(other.to_string()),
                                            })?
                                        } else {
                                            0
                                        };
                                    set_cpu_affinity_pref(
                                        &state_root_dir(),
                                        &id_bg,
                                        save_opt.as_deref(),
                                    )
                                    .map_err(|e| CpuCommitError::Failed(e.to_string()))?;
                                    return Ok(CpuCommitReport::WaydroidSubapp {
                                        saved: save_opt,
                                        pinned_procs,
                                    });
                                }

                                set_cpu_affinity_pref(
                                    &state_root_dir(),
                                    &id_bg,
                                    save_opt.as_deref(),
                                )
                                .map_err(|e| CpuCommitError::Failed(e.to_string()))?;

                                let mut sampler = niridesk_sys::ProcessSampler::new();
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
                                        apply_cpu_affinity_to_pids(
                                            &matched_pids,
                                            &live_target_cpus,
                                        )
                                    } else {
                                        (0, 0)
                                    };
                                Ok(CpuCommitReport::Native {
                                    saved: save_opt,
                                    procs_ok,
                                    threads_ok,
                                })
                            },
                        )
                        .await
                        .map_err(|e| CpuCommitError::Failed(e.to_string()))?
                    },
                    move |res| match res {
                        Ok(report) => {
                            let saved_ref = match &report {
                                CpuCommitReport::Native { saved, .. }
                                | CpuCommitReport::WaydroidContainer { saved, .. }
                                | CpuCommitReport::WaydroidSubapp { saved, .. } => {
                                    saved.as_deref()
                                }
                            };
                            match saved_ref {
                                Some(list) => {
                                    prefs_fin
                                        .borrow_mut()
                                        .insert(id_fin.clone(), list.to_vec());
                                    mb_fin.add_css_class("active");
                                }
                                None => {
                                    prefs_fin.borrow_mut().remove(&id_fin);
                                    mb_fin.remove_css_class("active");
                                }
                            }
                            let new_lbl =
                                format_cpu_binding_button_label(saved_ref, &topo_fin, loc);
                            mb_fin.set_label(&new_lbl);

                            set_badge_state(
                                &badge_done,
                                BadgeKind::Ok,
                                tr(loc, "已保存", "Saved"),
                            );
                            badge_done.set_tooltip_text(Some("cpu_affinity_prefs.json"));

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
                        Err(CpuCommitError::Cancelled) => {
                            set_badge_state(
                                &badge_done,
                                BadgeKind::Neutral,
                                tr(loc, "未变更", "Unchanged"),
                            );
                            coord_fin.toast(tr(
                                loc,
                                "已取消 Polkit 授权，容器核心绑定未变更。",
                                "Polkit authentication cancelled; CPU binding unchanged.",
                            ));
                        }
                        Err(CpuCommitError::Failed(err)) => {
                            set_badge_state(
                                &badge_done,
                                BadgeKind::Err,
                                tr(loc, "未生效", "Not Applied"),
                            );
                            badge_done.set_tooltip_text(Some(&err));
                            coord_fin.toast(&match loc {
                                UiLocale::ZhCn => format!("保存 CPU 绑核配置失败：{err}"),
                                UiLocale::EnUs => format!("Failed saving CPU affinity: {err}"),
                            });
                        }
                    },
                );
            };

            if needs_polkit {
                let heading = if is_waydroid_container {
                    tr(
                        loc,
                        "通过 Polkit 应用 Waydroid 容器 CPU 绑核？",
                        "Apply Waydroid container CPU affinity via Polkit?",
                    )
                } else {
                    tr(
                        loc,
                        "通过 Polkit 为安卓子应用绑核？",
                        "Pin Android sub-app processes via Polkit?",
                    )
                };
                let body = if is_waydroid_container {
                    tr(
                        loc,
                        "将请求管理员授权以更新实时 cgroup cpuset 与持久化 LXC 配置，可随时恢复自动。",
                        "Requests Polkit authorization to update live cgroup cpuset and persistent LXC config. Reset to Auto at any time.",
                    )
                } else {
                    tr(
                        loc,
                        "将请求管理员授权以实时调整运行中的 Waydroid 安卓进程亲和性，可随时恢复自动。",
                        "Requests Polkit authorization to pin live Waydroid Android processes. Reset to Auto at any time.",
                    )
                };
                super::confirm_suggested(
                    Some(&mb_w),
                    heading,
                    body,
                    tr(loc, "授权并应用", "Authorize & Apply"),
                    loc,
                    execute_commit,
                    || {},
                );
            } else {
                execute_commit();
            }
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
    use niridesk_design::validate_single_language_copy;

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
            for count in [0, 3] {
                let env_lbl = format_custom_env_button_label(count, loc);
                assert!(
                    validate_single_language_copy(loc, &env_lbl).is_ok(),
                    "invalid custom env button label ({loc:?}): {env_lbl}"
                );
            }
        }
    }
}
