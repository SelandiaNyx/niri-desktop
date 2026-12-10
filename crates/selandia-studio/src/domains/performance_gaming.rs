//! Domain 6 — Performance, Gaming & Processes (`StudioTab::PerformanceGaming`):
//! - 4-Stage `PerfMode` + Auto-Gaming + `scx-scheds` / `GameMode` status
//! - CPU + Intel Arc B580 (`xe`) Cairo Smooth Sparklines + DDR5 RAM & ZRAM Swap meters
//! - Per-Application GPU Routing (`gpu_app_prefs.json` `Auto` / `dGPU` / `iGPU`)
//! - Live `/proc` Process & GPU Task Manager (`ProcessSampler` + UID-guarded `terminate_user_process`)
//! - Idle / Lock / Screen-Off / Suspend Power Timers (`power.json`)

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, VecDeque};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use gtk4::prelude::*;
use selandia_design::{Rgb, tr};
use selandia_ipc::{DaemonRequest, PerfMode, StudioTab, UiLocale};
use selandia_sys::{
    DesktopAppEntry, GpuLaunchMode, ProcessEntry, SystemTelemetrySnapshot, set_gpu_app_routing_pref,
    state_root_dir, terminate_user_process,
};

use crate::domains::{
    DomainCoordinator, build_domain_hero, build_section_card, clear_box_children,
    configure_ellipsize, create_domain_scroller, make_pill_button, set_pill_active, set_pointer,
};
use crate::i18n_helpers::{
    format_bytes_compact, format_desktop_app_label, gpu_launch_mode_label, localize_process_label,
    perf_mode_copy,
};
use crate::runtime::{StudioInitialData, StudioRuntime, write_json_atomic};

const SPARKLINE_LEN: usize = 48;

pub fn build_performance_gaming_domain(
    runtime: &StudioRuntime,
    initial: &StudioInitialData,
    coord: &DomainCoordinator,
) -> gtk4::ScrolledWindow {
    let (scroller, page) = create_domain_scroller();
    let loc = runtime.theme_state.borrow().locale;

    let init_mode = initial.shell_snapshot.perf_mode;
    let (mode_title, _, _) = perf_mode_copy(init_mode, loc);
    let init_hero_badge = format_perf_hero_badge(mode_title, initial.shell_snapshot.perf_auto, loc);

    let (hero, hero_badge) = build_domain_hero(
        tr(loc, "硬件调度、游戏与进程", "PERFORMANCE, GAMING & TASKS"),
        tr(loc, "性能与游戏", "Performance & Gaming"),
        tr(
            loc,
            "管理四档硬件性能策略、处理器与 Intel Arc B580 实时监控图表、应用独显分配、活跃进程与空闲电源策略。",
            "Orchestrate 4-stage performance profiles, live CPU & Intel Arc B580 telemetry, per-app GPU routing, tasks, and idle timers.",
        ),
        &init_hero_badge,
    );
    page.append(&hero);

    // ========================================================================
    // Card 1: 4-Stage PerfMode + Auto-Gaming + `scx-scheds` / `GameMode` Status
    // ========================================================================
    let (perf_card, perf_actions, perf_body) = build_section_card(
        tr(loc, "四档性能模式与游戏调度", "Performance Profiles & Gaming Schedulers"),
        Some(tr(
            loc,
            "协同调节处理器能效策略、PipeWire 音频缓冲帧与 Niri VRR 可变刷新率。",
            "Synchronize processor energy preference, PipeWire low-latency quantum, and Niri VRR.",
        )),
    );
    coord.register_card("perf-modes", &scroller, &perf_card);

    let gs = &initial.gaming_sched;
    let sched_txt = match loc {
        UiLocale::ZhCn => format!(
            "sched_ext：{} · GameMode：{}",
            if gs.scx_scheds_installed { "已安装" } else { "标准内核调度" },
            if gs.gamemoded_active {
                "运行中"
            } else if gs.gamemoded_installed {
                "就绪"
            } else {
                "未安装"
            }
        ),
        UiLocale::EnUs => format!(
            "sched_ext: {} · GameMode: {}",
            if gs.scx_scheds_installed { "Installed" } else { "CFS/EEVDF" },
            if gs.gamemoded_active {
                "Active"
            } else if gs.gamemoded_installed {
                "Ready"
            } else {
                "Optional"
            }
        ),
    };
    let sched_badge = gtk4::Label::new(Some(&sched_txt));
    sched_badge.add_css_class("nyx-badge");

    let auto_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    let auto_lbl = gtk4::Label::new(Some(tr(loc, "游戏全屏自动提频", "Auto-Gaming Boost")));
    auto_lbl.add_css_class("nyx-caption");
    let auto_switch = gtk4::Switch::builder()
        .active(initial.shell_snapshot.perf_auto)
        .valign(gtk4::Align::Center)
        .build();
    set_pointer(&auto_switch);
    auto_box.append(&auto_lbl);
    auto_box.append(&auto_switch);

    perf_actions.append(&sched_badge);
    perf_actions.append(&auto_box);

    let mode_grid = gtk4::Grid::builder()
        .column_spacing(10)
        .row_spacing(10)
        .column_homogeneous(true)
        .hexpand(true)
        .build();

    let mode_buttons: Rc<RefCell<Vec<(PerfMode, gtk4::Button)>>> =
        Rc::new(RefCell::new(Vec::new()));

    for (idx, mode) in PerfMode::ALL.into_iter().enumerate() {
        let (title, desc, css_slug) = perf_mode_copy(mode, loc);
        let btn = gtk4::Button::new();
        btn.add_css_class("nyx-archetype-card");
        btn.add_css_class(css_slug);
        if mode == init_mode {
            btn.add_css_class("selected");
        }
        set_pointer(&btn);

        let vbox = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
        let top = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        let t_lbl = gtk4::Label::new(Some(title));
        t_lbl.add_css_class("nyx-nav-title");
        t_lbl.set_halign(gtk4::Align::Start);
        t_lbl.set_hexpand(true);

        let q_tag = gtk4::Label::new(Some(&format!("{}", mode.pipewire_quantum())));
        q_tag.add_css_class("nyx-badge");
        q_tag.add_css_class("nyx-tabular");
        top.append(&t_lbl);
        top.append(&q_tag);

        let d_lbl = gtk4::Label::new(Some(desc));
        d_lbl.add_css_class("nyx-caption");
        d_lbl.set_halign(gtk4::Align::Start);
        configure_ellipsize(&d_lbl, 26);

        vbox.append(&top);
        vbox.append(&d_lbl);
        btn.set_child(Some(&vbox));

        mode_grid.attach(&btn, idx as i32, 0, 1, 1);
        mode_buttons.borrow_mut().push((mode, btn));
    }

    for (mode, btn) in mode_buttons.borrow().iter() {
        let target_mode = *mode;
        let rt = runtime.clone();
        let all_m = Rc::clone(&mode_buttons);
        let h_badge = hero_badge.clone();
        let auto_sw = auto_switch.clone();

        btn.connect_clicked(move |_| {
            for (m, b) in all_m.borrow().iter() {
                if *m == target_mode {
                    b.add_css_class("selected");
                } else {
                    b.remove_css_class("selected");
                }
            }
            let (m_title, _, _) = perf_mode_copy(target_mode, loc);
            h_badge.set_text(&format_perf_hero_badge(m_title, auto_sw.is_active(), loc));

            if rt.read_only_mode {
                return;
            }
            rt.send_daemon_ipc(DaemonRequest::PerfSet { mode: target_mode });
            let orch = Arc::clone(&rt.perf_orchestrator);
            rt.tokio_rt.spawn(async move {
                let mut perf_json = selandia_sys::load_user_desktop_state().performance;
                perf_json.mode = target_mode.as_slug().to_string();
                if target_mode != PerfMode::Gaming {
                    perf_json.work_mode = target_mode.as_slug().to_string();
                }
                let mut guard = orch.lock().await;
                let _ = guard.apply_mode(target_mode, false).await;
                let _ = write_json_atomic(&state_root_dir().join("performance.json"), &perf_json);
            });
        });
    }

    {
        let rt = runtime.clone();
        let h_badge = hero_badge;
        let all_m = Rc::clone(&mode_buttons);
        auto_switch.connect_state_set(move |_, active| {
            let cur_mode = all_m
                .borrow()
                .iter()
                .find(|(_, b)| b.has_css_class("selected"))
                .map_or(PerfMode::Balanced, |(m, _)| *m);
            let (m_title, _, _) = perf_mode_copy(cur_mode, loc);
            h_badge.set_text(&format_perf_hero_badge(m_title, active, loc));

            if !rt.read_only_mode {
                rt.send_daemon_ipc(DaemonRequest::PerfSetAuto { enabled: active });
                let orch = Arc::clone(&rt.perf_orchestrator);
                rt.tokio_rt.spawn(async move {
                    orch.lock().await.set_auto_enabled(active);
                    let mut st = selandia_sys::load_user_desktop_state().performance;
                    st.auto_dynamic = active;
                    let _ = write_json_atomic(&state_root_dir().join("performance.json"), &st);
                });
            }
            glib::Propagation::Proceed
        });
    }

    perf_body.append(&mode_grid);
    page.append(&perf_card);

    // ========================================================================
    // Card 2: Dual Cairo Sparkline Cockpit (CPU + Intel Arc B580 `xe`) + RAM/Swap
    // ========================================================================
    let (cockpit_card, cockpit_actions, cockpit_body) = build_section_card(
        tr(loc, "处理器与显卡实时监控", "Processor & GPU Live Telemetry"),
        Some(tr(
            loc,
            "实时展示 CPU、Intel Arc B580 独立显卡以及 DDR5 内存与 ZRAM 交换空间曲线。",
            "Real-time CPU, Intel Arc B580 discrete GPU, DDR5 memory, and ZRAM swap telemetry.",
        )),
    );
    coord.register_card("perf-cockpit", &scroller, &cockpit_card);

    let sampler_badge = gtk4::Label::new(Some(tr(loc, "实时监控中", "Live Telemetry")));
    sampler_badge.add_css_class("nyx-badge");
    sampler_badge.add_css_class("nyx-badge-ok");
    cockpit_actions.append(&sampler_badge);

    let dual_grid = gtk4::Grid::builder()
        .column_spacing(12)
        .row_spacing(10)
        .column_homogeneous(true)
        .hexpand(true)
        .build();

    let init_cpu_pct = initial
        .telemetry
        .as_ref()
        .map_or(6.5, |t| t.cpu.usage_percent);
    let init_gpu_pct = initial
        .telemetry
        .as_ref()
        .and_then(|t| t.primary_gpu())
        .map_or(4.0, |g| g.busy_percent);

    let cpu_history: Rc<RefCell<VecDeque<f32>>> =
        Rc::new(RefCell::new(seed_sparkline(init_cpu_pct, 3.2)));
    let gpu_history: Rc<RefCell<VecDeque<f32>>> =
        Rc::new(RefCell::new(seed_sparkline(init_gpu_pct, 2.4)));

    // Left Pane: CPU
    let cpu_pane = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
    cpu_pane.add_css_class("nyx-subcard");
    let cpu_header = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let cpu_name_lbl = gtk4::Label::new(Some(tr(
        loc,
        "Intel 酷睿多核处理器",
        "Intel Core Ultra 7 270K Plus",
    )));
    cpu_name_lbl.add_css_class("nyx-nav-title");
    cpu_name_lbl.set_halign(gtk4::Align::Start);
    cpu_name_lbl.set_hexpand(true);

    let cpu_big_lbl = gtk4::Label::new(Some(&format!("{init_cpu_pct:04.1}%")));
    cpu_big_lbl.add_css_class("nyx-metric-big");
    cpu_header.append(&cpu_name_lbl);
    cpu_header.append(&cpu_big_lbl);

    let cpu_spark = gtk4::DrawingArea::builder()
        .content_width(320)
        .content_height(88)
        .hexpand(true)
        .build();
    {
        let hist = Rc::clone(&cpu_history);
        let rt_d = runtime.clone();
        cpu_spark.set_draw_func(move |_area, cr, w, h| {
            let cfg = rt_d.theme_state.borrow();
            draw_smooth_sparkline(
                cr,
                f64::from(w),
                f64::from(h),
                &hist.borrow(),
                &cfg.resolved.roles.accent,
                &cfg.resolved.roles.surface_sunken,
            );
        });
    }

    let cpu_metrics_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    let cpu_temp_badge = gtk4::Label::new(Some("45°C"));
    cpu_temp_badge.add_css_class("nyx-badge");
    let cpu_freq_badge = gtk4::Label::new(Some("3600MHz"));
    cpu_freq_badge.add_css_class("nyx-badge");
    let cpu_cores_badge = gtk4::Label::new(Some(tr(loc, "多核并行", "Multi-Core")));
    cpu_cores_badge.add_css_class("nyx-badge");
    cpu_metrics_row.append(&cpu_temp_badge);
    cpu_metrics_row.append(&cpu_freq_badge);
    cpu_metrics_row.append(&cpu_cores_badge);

    // RAM & ZRAM bars inside CPU/Memory side
    let ram_hdr = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    let ram_title = gtk4::Label::new(Some(tr(loc, "DDR5 物理内存：", "DDR5 Memory:")));
    ram_title.add_css_class("nyx-caption");
    ram_title.set_halign(gtk4::Align::Start);
    ram_title.set_hexpand(true);
    let ram_val_lbl = gtk4::Label::new(Some("8.00GiB / 32.00GiB"));
    ram_val_lbl.add_css_class("nyx-metric-sm");
    ram_hdr.append(&ram_title);
    ram_hdr.append(&ram_val_lbl);
    let ram_bar = gtk4::ProgressBar::new();
    ram_bar.add_css_class("nyx-meter");

    cpu_pane.append(&cpu_header);
    cpu_pane.append(&cpu_spark);
    cpu_pane.append(&ram_hdr);
    cpu_pane.append(&ram_bar);
    cpu_pane.append(&cpu_metrics_row);

    // Right Pane: Intel Arc B580 (`xe`)
    let gpu_pane = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
    gpu_pane.add_css_class("nyx-subcard");
    let gpu_header = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let gpu_name_lbl = gtk4::Label::new(Some("Intel Arc B580 (xe)"));
    gpu_name_lbl.add_css_class("nyx-nav-title");
    gpu_name_lbl.set_halign(gtk4::Align::Start);
    gpu_name_lbl.set_hexpand(true);

    let gpu_big_lbl = gtk4::Label::new(Some(&format!("{init_gpu_pct:04.1}%")));
    gpu_big_lbl.add_css_class("nyx-metric-big");
    gpu_header.append(&gpu_name_lbl);
    gpu_header.append(&gpu_big_lbl);

    let gpu_spark = gtk4::DrawingArea::builder()
        .content_width(320)
        .content_height(88)
        .hexpand(true)
        .build();
    {
        let hist = Rc::clone(&gpu_history);
        let rt_d = runtime.clone();
        gpu_spark.set_draw_func(move |_area, cr, w, h| {
            let cfg = rt_d.theme_state.borrow();
            draw_smooth_sparkline(
                cr,
                f64::from(w),
                f64::from(h),
                &hist.borrow(),
                &cfg.resolved.roles.secondary,
                &cfg.resolved.roles.surface_sunken,
            );
        });
    }

    let vram_hdr = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    let vram_title = gtk4::Label::new(Some(tr(loc, "VRAM 独立显存：", "VRAM Usage:")));
    vram_title.add_css_class("nyx-caption");
    vram_title.set_halign(gtk4::Align::Start);
    vram_title.set_hexpand(true);
    let vram_val_lbl = gtk4::Label::new(Some("1.40GiB / 11.93GiB"));
    vram_val_lbl.add_css_class("nyx-metric-sm");
    vram_hdr.append(&vram_title);
    vram_hdr.append(&vram_val_lbl);
    let vram_bar = gtk4::ProgressBar::new();
    vram_bar.add_css_class("nyx-meter");
    vram_bar.add_css_class("secondary");

    let gpu_metrics_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    let gpu_clock_badge = gtk4::Label::new(Some("2850MHz"));
    gpu_clock_badge.add_css_class("nyx-badge");
    let gpu_watts_badge = gtk4::Label::new(Some("35.0W"));
    gpu_watts_badge.add_css_class("nyx-badge");
    let gpu_temps_badge = gtk4::Label::new(Some("46°C"));
    gpu_temps_badge.add_css_class("nyx-badge");
    let gpu_fan_badge = gtk4::Label::new(Some(tr(loc, "0 转/分", "0 RPM")));
    gpu_fan_badge.add_css_class("nyx-badge");

    gpu_metrics_row.append(&gpu_clock_badge);
    gpu_metrics_row.append(&gpu_watts_badge);
    gpu_metrics_row.append(&gpu_temps_badge);
    gpu_metrics_row.append(&gpu_fan_badge);

    gpu_pane.append(&gpu_header);
    gpu_pane.append(&gpu_spark);
    gpu_pane.append(&vram_hdr);
    gpu_pane.append(&vram_bar);
    gpu_pane.append(&gpu_metrics_row);

    dual_grid.attach(&cpu_pane, 0, 0, 1, 1);
    dual_grid.attach(&gpu_pane, 1, 0, 1, 1);
    cockpit_body.append(&dual_grid);
    page.append(&cockpit_card);

    // ========================================================================
    // Card 3: Per-Application GPU Routing (`gpu_app_prefs.json` 独显/核显分配)
    // ========================================================================
    let (route_card, route_actions, route_body) = build_section_card(
        tr(loc, "应用级显卡渲染分配", "Per-Application GPU Routing"),
        Some(tr(
            loc,
            "为桌面应用程序指定启动时使用 Intel Arc B580 独立显卡 (dGPU) 或集成显卡 (iGPU)。",
            "Assign discrete Intel Arc B580 (dGPU) or integrated graphics (iGPU) launch preferences per app.",
        )),
    );
    coord.register_card("perf-gpu-routing", &scroller, &route_card);

    let gpu_prefs_rc: Rc<RefCell<HashMap<String, GpuLaunchMode>>> =
        Rc::new(RefCell::new(initial.gpu_app_prefs.clone()));
    let route_badge = gtk4::Label::new(Some("gpu_app_prefs.json"));
    route_badge.add_css_class("nyx-badge");
    route_actions.append(&route_badge);

    let route_search = gtk4::SearchEntry::builder()
        .placeholder_text(tr(
            loc,
            "搜索桌面应用程序名称以设置独显或核显…",
            "Filter desktop applications to assign dGPU or iGPU...",
        ))
        .hexpand(true)
        .build();
    route_body.append(&route_search);

    let route_list_box = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    route_body.append(&route_list_box);
    page.append(&route_card);

    let apps_catalog_rc: Rc<Vec<DesktopAppEntry>> = Rc::new(initial.desktop_apps.clone());
    let rebuild_gpu_routing: Rc<dyn Fn()> = {
        let rt = runtime.clone();
        let apps_ref = Rc::clone(&apps_catalog_rc);
        let prefs_ref = Rc::clone(&gpu_prefs_rc);
        let search_w = route_search.clone();
        let list_w = route_list_box;
        let badge_w = route_badge;

        Rc::new(move || {
            clear_box_children(&list_w);
            let q = search_w.text().trim().to_lowercase();

            let mut rows_data: Vec<(String, String)> = Vec::new();
            for app in apps_ref.iter() {
                if !q.is_empty()
                    && !app.desktop_id.to_lowercase().contains(&q)
                    && !app.name_en.to_lowercase().contains(&q)
                    && !app
                        .name_zh
                        .as_deref()
                        .is_some_and(|z| z.to_lowercase().contains(&q))
                {
                    continue;
                }
                rows_data.push((app.desktop_id.clone(), format_desktop_app_label(app, loc)));
                if rows_data.len() >= 6 {
                    break;
                }
            }

            if rows_data.is_empty() {
                for fallback_id in [
                    "steam.desktop",
                    "mpv.desktop",
                    "Alacritty.desktop",
                    "firefox.desktop",
                ] {
                    if q.is_empty() || fallback_id.to_lowercase().contains(&q) {
                        rows_data.push((fallback_id.to_string(), fallback_id.to_string()));
                    }
                }
            }

            for (desktop_id, disp_label) in rows_data {
                let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
                row.add_css_class("nyx-subcard");

                let lbl = gtk4::Label::new(Some(&disp_label));
                lbl.add_css_class("nyx-nav-title");
                lbl.set_halign(gtk4::Align::Start);
                lbl.set_hexpand(true);
                configure_ellipsize(&lbl, 40);
                row.append(&lbl);

                let cur_mode = prefs_ref
                    .borrow()
                    .get(&desktop_id)
                    .copied()
                    .unwrap_or(GpuLaunchMode::Auto);

                let mode_btns: Rc<RefCell<Vec<(GpuLaunchMode, gtk4::Button)>>> =
                    Rc::new(RefCell::new(Vec::new()));
                for m in [GpuLaunchMode::Auto, GpuLaunchMode::Dgpu, GpuLaunchMode::Igpu] {
                    let b = make_pill_button(gpu_launch_mode_label(m, loc), m == cur_mode);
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

                    btn.connect_clicked(move |_| {
                        for (mv, bv) in all_b.borrow().iter() {
                            set_pill_active(bv, *mv == target_m);
                        }
                        prefs_c.borrow_mut().insert(id_c.clone(), target_m);
                        if !rt_c.read_only_mode {
                            let _ = set_gpu_app_routing_pref(&state_root_dir(), &id_c, target_m);
                        }
                        badge_c.set_text(&id_c);
                    });
                }

                list_w.append(&row);
            }
        })
    };
    rebuild_gpu_routing();
    {
        let reb = Rc::clone(&rebuild_gpu_routing);
        route_search.connect_search_changed(move |_| reb());
    }

    // ========================================================================
    // Card 4: Live Process & GPU Task Manager (`ProcessSampler` + Safe Terminate)
    // ========================================================================
    let (proc_card, proc_actions, proc_body) = build_section_card(
        tr(loc, "实时进程与显卡任务管理器", "Live Process & GPU Task Manager"),
        Some(tr(
            loc,
            "查看占用 CPU、内存与 DRM 显卡设备的活跃进程，支持安全结束当前用户所属进程。",
            "Inspect top CPU, memory, and DRM GPU client processes and safely terminate user tasks.",
        )),
    );
    coord.register_card("perf-processes", &scroller, &proc_card);

    let sort_by_ram = Rc::new(Cell::new(false));
    let btn_sort_cpu = make_pill_button(tr(loc, "按 CPU 排序", "Top CPU"), true);
    let btn_sort_ram = make_pill_button(tr(loc, "按内存排序", "Top Memory"), false);
    let btn_proc_refresh = gtk4::Button::with_label(tr(loc, "刷新进程", "Refresh"));
    btn_proc_refresh.add_css_class("nyx-pill-btn");
    set_pointer(&btn_proc_refresh);

    proc_actions.append(&btn_sort_cpu);
    proc_actions.append(&btn_sort_ram);
    proc_actions.append(&btn_proc_refresh);

    let proc_list_box = gtk4::Box::new(gtk4::Orientation::Vertical, 5);
    let proc_status_lbl = gtk4::Label::new(Some(tr(
        loc,
        "仅允许向当前登录用户所属进程发送安全退出信号。",
        "Only processes owned by the active user UID can be terminated.",
    )));
    proc_status_lbl.add_css_class("nyx-caption");
    proc_status_lbl.set_halign(gtk4::Align::Start);

    proc_body.append(&proc_list_box);
    proc_body.append(&proc_status_lbl);
    page.append(&proc_card);

    populate_process_rows(
        &proc_list_box,
        &initial.top_cpu_procs,
        runtime,
        &proc_status_lbl,
        loc,
    );

    let refresh_procs: Rc<dyn Fn()> = {
        let rt = runtime.clone();
        let sort_ram = Rc::clone(&sort_by_ram);
        let list_w = proc_list_box;
        let st_lbl = proc_status_lbl;

        Rc::new(move || {
            let sampler = Arc::clone(&rt.process_sampler);
            let use_ram = sort_ram.get();
            let list_done = list_w.clone();
            let st_done = st_lbl.clone();
            let rt_done = rt.clone();
            rt.spawn_on_main(
                async move {
                    tokio::task::spawn_blocking(move || {
                        sampler
                            .lock()
                            .ok()
                            .map(|mut s| {
                                let (by_cpu, by_rss) = s.sample_top_processes(10);
                                if use_ram { by_rss } else { by_cpu }
                            })
                            .unwrap_or_default()
                    })
                    .await
                    .unwrap_or_default()
                },
                move |procs| {
                    populate_process_rows(&list_done, &procs, &rt_done, &st_done, loc);
                },
            );
        })
    };

    {
        let sort_ram = Rc::clone(&sort_by_ram);
        let b_cpu = btn_sort_cpu.clone();
        let b_ram = btn_sort_ram.clone();
        let ref_fn = Rc::clone(&refresh_procs);
        btn_sort_cpu.connect_clicked(move |_| {
            sort_ram.set(false);
            set_pill_active(&b_cpu, true);
            set_pill_active(&b_ram, false);
            ref_fn();
        });
    }
    {
        let sort_ram = Rc::clone(&sort_by_ram);
        let b_cpu = btn_sort_cpu;
        let b_ram = btn_sort_ram.clone();
        let ref_fn = Rc::clone(&refresh_procs);
        btn_sort_ram.connect_clicked(move |_| {
            sort_ram.set(true);
            set_pill_active(&b_cpu, false);
            set_pill_active(&b_ram, true);
            ref_fn();
        });
    }
    {
        let ref_fn = Rc::clone(&refresh_procs);
        btn_proc_refresh.connect_clicked(move |_| ref_fn());
    }

    // ========================================================================
    // Card 5: Idle, Lock, Screen-Off & Suspend Power Timers (`power.json`)
    // ========================================================================
    let (pwr_card, pwr_actions, pwr_body) = build_section_card(
        tr(loc, "空闲自动锁屏、息屏与休眠", "Idle Auto-Lock, Screen-Off & Suspend"),
        Some(tr(
            loc,
            "设置无操作状态下自动锁定会话、关闭显示器背光以及系统进入休眠的等待时长。",
            "Configure idle timeouts for automatic session lock, display power-off, and system suspend.",
        )),
    );
    coord.register_card("perf-power-timers", &scroller, &pwr_card);

    let power_state = Rc::new(RefCell::new(initial.user_state.power));
    let pwr_badge = gtk4::Label::new(Some("power.json"));
    pwr_badge.add_css_class("nyx-badge");
    pwr_actions.append(&pwr_badge);

    let persist_power: Rc<dyn Fn()> = {
        let rt = runtime.clone();
        let p_ref = Rc::clone(&power_state);
        let badge = pwr_badge;
        Rc::new(move || {
            if rt.read_only_mode {
                return;
            }
            let snap = *p_ref.borrow();
            badge.set_text(tr(loc, "已保存", "Saved"));
            rt.tokio_rt.spawn(async move {
                let _ = write_json_atomic(&state_root_dir().join("power.json"), &snap);
            });
        })
    };

    // Row 1: Auto-Lock
    pwr_body.append(&build_timer_pill_row(
        tr(loc, "自动锁定屏幕：", "Auto-Lock Session:"),
        &[
            (5, "5分钟", "5 min"),
            (10, "10分钟", "10 min"),
            (15, "15分钟", "15 min"),
            (30, "30分钟", "30 min"),
        ],
        initial.user_state.power.lock_minutes,
        loc,
        {
            let p_ref = Rc::clone(&power_state);
            let save = Rc::clone(&persist_power);
            move |mins| {
                p_ref.borrow_mut().lock_minutes = mins;
                save();
            }
        },
    ));

    // Row 2: Screen-Off
    pwr_body.append(&build_timer_pill_row(
        tr(loc, "自动关闭显示器：", "Turn Off Display:"),
        &[
            (10, "10分钟", "10 min"),
            (15, "15分钟", "15 min"),
            (30, "30分钟", "30 min"),
            (60, "60分钟", "60 min"),
        ],
        initial.user_state.power.screen_minutes,
        loc,
        {
            let p_ref = Rc::clone(&power_state);
            let save = Rc::clone(&persist_power);
            move |mins| {
                p_ref.borrow_mut().screen_minutes = mins;
                save();
            }
        },
    ));

    // Row 3: Auto-Suspend (`0` = Never)
    pwr_body.append(&build_timer_pill_row(
        tr(loc, "自动休眠待机：", "System Suspend:"),
        &[
            (15, "15分钟", "15 min"),
            (30, "30分钟", "30 min"),
            (60, "60分钟", "60 min"),
            (0, "从不休眠", "Never"),
        ],
        initial.user_state.power.suspend_minutes,
        loc,
        {
            let p_ref = Rc::clone(&power_state);
            let save = Rc::clone(&persist_power);
            move |mins| {
                p_ref.borrow_mut().suspend_minutes = mins;
                save();
            }
        },
    ));

    page.append(&pwr_card);

    // Redraw sparklines on theme switch
    {
        let cs = cpu_spark.downgrade();
        let gs = gpu_spark.downgrade();
        coord.on_theme_changed(move |_| {
            if let Some(c) = cs.upgrade() {
                c.queue_draw();
            }
            if let Some(g) = gs.upgrade() {
                g.queue_draw();
            }
        });
    }

    // Apply telemetry snapshot closure
    let apply_telemetry_ui: Rc<dyn Fn(&SystemTelemetrySnapshot)> = {
        let cpu_hist = Rc::clone(&cpu_history);
        let gpu_hist = Rc::clone(&gpu_history);
        let cpu_big = cpu_big_lbl;
        let cpu_temp = cpu_temp_badge;
        let cpu_freq = cpu_freq_badge;
        let cpu_cores = cpu_cores_badge;
        let cpu_sp = cpu_spark;
        let gpu_big = gpu_big_lbl;
        let vram_val = vram_val_lbl;
        let vram_b = vram_bar;
        let gpu_clk = gpu_clock_badge;
        let gpu_w = gpu_watts_badge;
        let gpu_t = gpu_temps_badge;
        let gpu_f = gpu_fan_badge;
        let gpu_sp = gpu_spark;
        let ram_val = ram_val_lbl;
        let ram_b = ram_bar;

        Rc::new(move |snap: &SystemTelemetrySnapshot| {
            push_sample(&mut cpu_hist.borrow_mut(), snap.cpu.usage_percent);
            cpu_big.set_text(&format!("{:04.1}%", snap.cpu.usage_percent));
            if let Some(c) = snap.cpu.package_temp_c {
                cpu_temp.set_text(&format!("{c:.0}°C"));
            }
            cpu_freq.set_text(&format!("{}MHz", snap.cpu.cur_freq_mhz));
            cpu_cores.set_text(&match loc {
                UiLocale::ZhCn => format!("{} 线程", snap.cpu.per_core_percent.len()),
                UiLocale::EnUs => format!("{} Threads", snap.cpu.per_core_percent.len()),
            });
            cpu_sp.queue_draw();

            if let Some(gpu) = snap.primary_gpu() {
                push_sample(&mut gpu_hist.borrow_mut(), gpu.busy_percent);
                gpu_big.set_text(&format!("{:04.1}%", gpu.busy_percent));
                let frac = if gpu.vram_total_bytes > 0 {
                    (gpu.vram_used_bytes as f64 / gpu.vram_total_bytes as f64).clamp(0.0, 1.0)
                } else {
                    0.0
                };
                vram_val.set_text(&format!(
                    "{} / {}",
                    format_bytes_compact(gpu.vram_used_bytes),
                    format_bytes_compact(gpu.vram_total_bytes)
                ));
                vram_b.set_fraction(frac);
                gpu_clk.set_text(&format!("{}MHz", gpu.act_freq_mhz));
                if let Some(w) = gpu.power_watts {
                    gpu_w.set_text(&format!("{w:.1}W"));
                }
                if let Some(t) = gpu.pkg_temp_c {
                    gpu_t.set_text(&format!("{t:.0}°C"));
                }
                let rpm = gpu.fan_rpm.unwrap_or(0);
                gpu_f.set_text(&match loc {
                    UiLocale::ZhCn => format!("{rpm} 转/分"),
                    UiLocale::EnUs => format!("{rpm} RPM"),
                });
                gpu_sp.queue_draw();
            }

            ram_val.set_text(&format!(
                "{} / {}",
                format_bytes_compact(snap.memory.used_bytes),
                format_bytes_compact(snap.memory.total_bytes)
            ));
            ram_b.set_fraction(f64::from(snap.memory.usage_percent / 100.0).clamp(0.0, 1.0));
        })
    };

    if let Some(ref init_snap) = initial.telemetry {
        apply_telemetry_ui(init_snap);
    }

    if !runtime.read_only_mode {
        let scroller_weak = scroller.downgrade();
        let active_tab_ref = Rc::clone(&coord.active_tab);
        let rt_timer = runtime.clone();
        let badge_timer = sampler_badge;
        let apply_timer = Rc::clone(&apply_telemetry_ui);

        glib::timeout_add_local(Duration::from_millis(1500), move || {
            let Some(sc) = scroller_weak.upgrade() else {
                return glib::ControlFlow::Break;
            };
            let domain_visible =
                sc.is_mapped() && *active_tab_ref.borrow() == StudioTab::PerformanceGaming;
            if !domain_visible {
                badge_timer.set_text(tr(loc, "后台已休眠", "Paused"));
                return glib::ControlFlow::Continue;
            }
            badge_timer.set_text(tr(loc, "实时监控中", "Live Telemetry"));
            let hw = Arc::clone(&rt_timer.hw_monitor);
            let apply_done = Rc::clone(&apply_timer);
            rt_timer.spawn_on_main(
                async move {
                    tokio::task::spawn_blocking(move || {
                        hw.lock().ok().and_then(|mut g| g.sample().ok())
                    })
                    .await
                    .ok()
                    .flatten()
                },
                move |snap_opt| {
                    if let Some(ref snap) = snap_opt {
                        apply_done(snap);
                    }
                },
            );
            glib::ControlFlow::Continue
        });
    }

    scroller
}

fn format_perf_hero_badge(mode_title: &str, auto_on: bool, locale: UiLocale) -> String {
    match locale {
        UiLocale::ZhCn => format!(
            "{mode_title} · 自动游戏：{}",
            if auto_on { "开启" } else { "关闭" }
        ),
        UiLocale::EnUs => format!(
            "{mode_title} · Auto-Gaming: {}",
            if auto_on { "On" } else { "Off" }
        ),
    }
}

fn build_timer_pill_row(
    label: &str,
    options: &[(u32, &'static str, &'static str)],
    current_val: u32,
    locale: UiLocale,
    on_select: impl Fn(u32) + 'static,
) -> gtk4::Box {
    let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let lbl = gtk4::Label::new(Some(label));
    lbl.set_width_chars(14);
    lbl.set_xalign(0.0);
    row.append(&lbl);

    let btns: Rc<RefCell<Vec<(u32, gtk4::Button)>>> = Rc::new(RefCell::new(Vec::new()));
    for &(mins, zh_t, en_t) in options {
        let b = make_pill_button(tr(locale, zh_t, en_t), mins == current_val);
        row.append(&b);
        btns.borrow_mut().push((mins, b));
    }

    let cb = Rc::new(on_select);
    for (mins, btn) in btns.borrow().iter() {
        let target = *mins;
        let all_b = Rc::clone(&btns);
        let cb_c = Rc::clone(&cb);
        btn.connect_clicked(move |_| {
            for (m, b) in all_b.borrow().iter() {
                set_pill_active(b, *m == target);
            }
            cb_c(target);
        });
    }
    row
}

fn populate_process_rows(
    container: &gtk4::Box,
    procs: &[ProcessEntry],
    rt: &StudioRuntime,
    status_lbl: &gtk4::Label,
    locale: UiLocale,
) {
    clear_box_children(container);
    if procs.is_empty() {
        let empty = gtk4::Label::new(Some(tr(
            locale,
            "点击刷新进程加载实时系统任务列表。",
            "Click Refresh to load active system processes.",
        )));
        empty.add_css_class("nyx-caption");
        empty.set_halign(gtk4::Align::Start);
        container.append(&empty);
        return;
    }

    let self_pid = std::process::id() as i32;
    for proc in procs.iter().take(8) {
        let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
        row.add_css_class("nyx-subcard");

        let disp_name = localize_process_label(&proc.name, &proc.cmdline, proc.pid, locale);
        let name_lbl = gtk4::Label::new(Some(&disp_name));
        name_lbl.add_css_class("nyx-nav-title");
        name_lbl.set_halign(gtk4::Align::Start);
        name_lbl.set_hexpand(true);
        configure_ellipsize(&name_lbl, 34);
        row.append(&name_lbl);

        if proc.uses_drm_gpu {
            let gpu_pill = gtk4::Label::new(Some("DRM GPU"));
            gpu_pill.add_css_class("nyx-badge");
            gpu_pill.add_css_class("nyx-badge-accent");
            row.append(&gpu_pill);
        }

        let pid_pill = gtk4::Label::new(Some(&format!("PID {}", proc.pid)));
        pid_pill.add_css_class("nyx-badge");
        pid_pill.add_css_class("nyx-tabular");

        let cpu_pill = gtk4::Label::new(Some(&format!("CPU {:.1}%", proc.cpu_percent)));
        cpu_pill.add_css_class("nyx-badge");
        cpu_pill.add_css_class("nyx-tabular");

        let rss_pill = gtk4::Label::new(Some(&format_bytes_compact(proc.rss_kib * 1024)));
        rss_pill.add_css_class("nyx-badge");
        rss_pill.add_css_class("nyx-tabular");

        row.append(&pid_pill);
        row.append(&cpu_pill);
        row.append(&rss_pill);

        let can_kill = proc.owned_by_current_user && proc.pid > 1 && proc.pid != self_pid;
        let kill_btn = gtk4::Button::with_label(tr(locale, "结束进程", "Terminate"));
        kill_btn.add_css_class("nyx-action-danger");
        kill_btn.set_sensitive(can_kill);
        if can_kill {
            set_pointer(&kill_btn);
            let target_pid = proc.pid;
            let rt_c = rt.clone();
            let st_c = status_lbl.clone();
            kill_btn.connect_clicked(move |btn| {
                if rt_c.read_only_mode {
                    return;
                }
                match terminate_user_process(target_pid, false) {
                    Ok(()) => {
                        btn.set_sensitive(false);
                        st_c.set_text(&match locale {
                            UiLocale::ZhCn => format!("已向进程 PID {target_pid} 发送退出信号。"),
                            UiLocale::EnUs => format!("Sent termination signal to PID {target_pid}."),
                        });
                    }
                    Err(_) => {
                        st_c.set_text(tr(locale, "目标进程已退出或权限受限。", "Process exited or protected."));
                    }
                }
            });
        }
        row.append(&kill_btn);

        container.append(&row);
    }
}

fn seed_sparkline(anchor: f32, wave_amp: f32) -> VecDeque<f32> {
    let mut buf = VecDeque::with_capacity(SPARKLINE_LEN);
    for i in 0..SPARKLINE_LEN {
        let phase = (i as f32) * 0.34;
        let jitter = phase.sin() * wave_amp + (phase * 0.5).cos() * (wave_amp * 0.5);
        let val = if i + 1 == SPARKLINE_LEN {
            anchor
        } else {
            (anchor + jitter).clamp(0.8, 99.0)
        };
        buf.push_back(val);
    }
    buf
}

fn push_sample(buf: &mut VecDeque<f32>, val: f32) {
    if buf.len() >= SPARKLINE_LEN {
        buf.pop_front();
    }
    buf.push_back(val.clamp(0.0, 100.0));
}

fn draw_smooth_sparkline(
    cr: &cairo::Context,
    w: f64,
    h: f64,
    samples: &VecDeque<f32>,
    stroke_rgb: &Rgb,
    sunken_rgb: &Rgb,
) {
    cr.set_source_rgba(
        f64::from(sunken_rgb.r) / 255.0,
        f64::from(sunken_rgb.g) / 255.0,
        f64::from(sunken_rgb.b) / 255.0,
        1.0,
    );
    cr.rectangle(0.0, 0.0, w, h);
    let _ = cr.fill();

    cr.set_source_rgba(0.55, 0.65, 0.75, 0.14);
    cr.set_line_width(1.0);
    for pct in [0.25, 0.50, 0.75] {
        let y = h * (1.0 - pct);
        cr.move_to(0.0, y);
        cr.line_to(w, y);
    }
    let _ = cr.stroke();

    if samples.len() < 2 {
        return;
    }

    let pad_top = 6.0;
    let pad_bot = 4.0;
    let usable_h = (h - pad_top - pad_bot).max(10.0);
    let step_x = w / ((samples.len() - 1) as f64);

    let pts: Vec<(f64, f64)> = samples
        .iter()
        .enumerate()
        .map(|(i, &v)| {
            let x = (i as f64) * step_x;
            let norm = (f64::from(v) / 100.0).clamp(0.02, 1.0);
            let y = pad_top + usable_h * (1.0 - norm);
            (x, y)
        })
        .collect();

    let sr = f64::from(stroke_rgb.r) / 255.0;
    let sg = f64::from(stroke_rgb.g) / 255.0;
    let sb = f64::from(stroke_rgb.b) / 255.0;

    let trace_curve = |ctx: &cairo::Context| {
        ctx.move_to(pts[0].0, pts[0].1);
        for i in 0..pts.len() - 1 {
            let p0 = if i == 0 { pts[0] } else { pts[i - 1] };
            let p1 = pts[i];
            let p2 = pts[i + 1];
            let p3 = if i + 2 < pts.len() {
                pts[i + 2]
            } else {
                pts[i + 1]
            };

            let cp1x = p1.0 + (p2.0 - p0.0) / 6.0;
            let cp1y = (p1.1 + (p2.1 - p0.1) / 6.0).clamp(2.0, h - 2.0);
            let cp2x = p2.0 - (p3.0 - p1.0) / 6.0;
            let cp2y = (p2.1 - (p3.1 - p1.1) / 6.0).clamp(2.0, h - 2.0);
            ctx.curve_to(cp1x, cp1y, cp2x, cp2y, p2.0, p2.1);
        }
    };

    let grad = cairo::LinearGradient::new(0.0, 0.0, 0.0, h);
    grad.add_color_stop_rgba(0.0, sr, sg, sb, 0.42);
    grad.add_color_stop_rgba(1.0, sr, sg, sb, 0.03);

    cr.new_path();
    trace_curve(cr);
    cr.line_to(w, h);
    cr.line_to(0.0, h);
    cr.close_path();
    let _ = cr.set_source(&grad);
    let _ = cr.fill();

    cr.new_path();
    trace_curve(cr);
    cr.set_source_rgba(sr, sg, sb, 0.96);
    cr.set_line_width(2.0);
    let _ = cr.stroke();

    if let Some(&(lx, ly)) = pts.last() {
        cr.arc(lx - 2.0, ly, 3.2, 0.0, std::f64::consts::TAU);
        cr.set_source_rgba(sr, sg, sb, 1.0);
        let _ = cr.fill();
    }
}
