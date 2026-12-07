//! Domain 5 — 性能与锐炫硬件舱 (`PerformanceHardware`):
//! - 4-Stage `PerfMode` (`Eco / Balanced / Performance / Gaming`) & `Auto-Gaming` toggle
//! - Live `HardwareMonitor` cockpit (`1.5s` timer automatically paused when domain/window is hidden!)
//! - Custom Cairo smooth area sparklines for **Intel Core Ultra 7 270K Plus** and **Intel Arc B580 (`xe`)**
//!   (exact `11.93 GiB` VRAM bar via `DRM_IOCTL_XE_DEVICE_QUERY`, true `fdinfo` engine % busy,
//!   `act_freq / 2850 MHz`, real-time board Watts, pkg & VRAM °C, fan RPM)
//! - DDR5 RAM/Swap & NVMe storage/thermal bars

use std::cell::RefCell;
use std::collections::VecDeque;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use gtk4::prelude::*;
use selandia_design::Rgb;
use selandia_ipc::{DaemonRequest, PerfMode, StudioTab};
use selandia_sys::{SystemTelemetrySnapshot, state_root_dir};

use crate::domains::{
    DomainCoordinator, build_domain_hero, build_section_card, configure_ellipsize,
    create_domain_scroller, set_pointer,
};
use crate::runtime::{StudioInitialData, StudioRuntime, perf_mode_labels, write_json_atomic};

const SPARKLINE_LEN: usize = 48;

pub fn build_performance_hardware_domain(
    runtime: &StudioRuntime,
    initial: &StudioInitialData,
    coord: &DomainCoordinator,
) -> gtk4::ScrolledWindow {
    let (scroller, page) = create_domain_scroller();

    let init_mode = initial.shell_snapshot.perf_mode;
    let (mode_zh, _, _) = perf_mode_labels(init_mode);

    let (hero, hero_badge) = build_domain_hero(
        "DOMAIN 05",
        "性能与锐炫硬件舱",
        "4-STAGE PERF ENGINE · CORE ULTRA 7 · INTEL ARC B580 (XE)",
        "零子进程 /proc + sysfs + DRM_IOCTL_XE_DEVICE_QUERY 显存直读 · 窗口隐藏时自动零开销挂起采样器",
        &format!("{mode_zh} · AUTO: {}", if initial.shell_snapshot.perf_auto { "ON" } else { "OFF" }),
    );
    page.append(&hero);

    // ========================================================================
    // Card 1: 4-Stage PerfMode (`Eco / Balanced / Performance / Gaming`) & Auto-Gaming
    // ========================================================================
    let (perf_card, perf_actions, perf_body) = build_section_card(
        "四档硬件性能调度与游戏自动感知",
        "4-STAGE PERFORMANCE & AUTO-GAMING ORCHESTRATOR",
        Some("协同调度 power-profiles-daemon、Intel EPP 能效偏好、PipeWire 采样帧与 Niri VRR 可变刷新率"),
    );
    coord.register_card("perf-modes", &scroller, &perf_card);

    let ppd_txt = initial
        .ppd_profile
        .as_deref()
        .map(|p| format!("PPD: {p}"))
        .unwrap_or_else(|| format!("PPD: {}", init_mode.ppd_profile()));
    let ppd_badge = gtk4::Label::new(Some(&ppd_txt));
    ppd_badge.add_css_class("nyx-badge");

    let auto_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    let auto_lbl = gtk4::Label::new(Some("Auto-Gaming 自动识别游戏提频"));
    auto_lbl.add_css_class("nyx-caption");
    let auto_switch = gtk4::Switch::builder()
        .active(initial.shell_snapshot.perf_auto)
        .valign(gtk4::Align::Center)
        .build();
    set_pointer(&auto_switch);
    auto_box.append(&auto_lbl);
    auto_box.append(&auto_switch);

    perf_actions.append(&ppd_badge);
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
        let (title, desc, css_slug) = perf_mode_labels(mode);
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

        let q_tag = gtk4::Label::new(Some(&format!("{}q", mode.pipewire_quantum())));
        q_tag.add_css_class("nyx-badge");
        q_tag.add_css_class("nyx-tabular");
        top.append(&t_lbl);
        top.append(&q_tag);

        let d_lbl = gtk4::Label::new(Some(desc));
        d_lbl.add_css_class("nyx-caption");
        d_lbl.set_halign(gtk4::Align::Start);
        configure_ellipsize(&d_lbl, 28);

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
        let p_badge = ppd_badge.clone();
        let auto_sw = auto_switch.clone();

        btn.connect_clicked(move |_| {
            for (m, b) in all_m.borrow().iter() {
                if *m == target_mode {
                    b.add_css_class("selected");
                } else {
                    b.remove_css_class("selected");
                }
            }
            let (m_zh, _, _) = perf_mode_labels(target_mode);
            h_badge.set_text(&format!(
                "{m_zh} · AUTO: {}",
                if auto_sw.is_active() { "ON" } else { "OFF" }
            ));
            p_badge.set_text(&format!("PPD: {}", target_mode.ppd_profile()));

            if rt.read_only_mode {
                return;
            }
            rt.send_daemon_ipc(DaemonRequest::PerfSet { mode: target_mode });
            let orch = Arc::clone(&rt.perf_orchestrator);
            let mut perf_json = rt
                .tokio_rt
                .block_on(async { selandia_sys::load_user_desktop_state().performance });
            perf_json.mode = target_mode.as_slug().to_string();
            if target_mode != PerfMode::Gaming {
                perf_json.work_mode = target_mode.as_slug().to_string();
            }
            rt.tokio_rt.spawn(async move {
                let mut guard = orch.lock().await;
                let _ = guard.apply_mode(target_mode, false).await;
                let _ = write_json_atomic(&state_root_dir().join("performance.json"), &perf_json);
            });
        });
    }

    {
        let rt = runtime.clone();
        let h_badge = hero_badge.clone();
        let all_m = Rc::clone(&mode_buttons);
        auto_switch.connect_state_set(move |_, active| {
            let cur_mode = all_m
                .borrow()
                .iter()
                .find(|(_, b)| b.has_css_class("selected"))
                .map_or(PerfMode::Balanced, |(m, _)| *m);
            let (m_zh, _, _) = perf_mode_labels(cur_mode);
            h_badge.set_text(&format!(
                "{m_zh} · AUTO: {}",
                if active { "ON" } else { "OFF" }
            ));

            if !rt.read_only_mode {
                rt.send_daemon_ipc(DaemonRequest::PerfToggleAuto);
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
    // Card 2: Dual Cairo Smooth Sparkline Cockpit (Core Ultra 7 + Intel Arc B580 `xe`)
    // ========================================================================
    let (cockpit_card, cockpit_actions, cockpit_body) = build_section_card(
        "实时芯片遥测座舱",
        "CORE ULTRA 7 270K PLUS  ×  INTEL ARC B580 (XE DRM)",
        Some("1.5 秒自适应节拍器（切换标签页或最小化窗口时自动休眠 0% 开销）· 平滑三次样条面积曲线"),
    );
    coord.register_card("perf-cockpit", &scroller, &cockpit_card);

    let sampler_badge = gtk4::Label::new(Some("SAMPLER: 1.5s LIVE (AUTO-PAUSE READY)"));
    sampler_badge.add_css_class("nyx-badge");
    sampler_badge.add_css_class("nyx-badge-ok");
    cockpit_actions.append(&sampler_badge);

    let dual_grid = gtk4::Grid::builder()
        .column_spacing(12)
        .row_spacing(10)
        .column_homogeneous(true)
        .hexpand(true)
        .build();

    // Seed smooth initial sparkline buffers ending at real initial telemetry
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

    // --- Left Cockpit: Intel Core Ultra 7 270K Plus ---
    let cpu_pane = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
    cpu_pane.add_css_class("nyx-subcard");

    let cpu_header = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let cpu_title_col = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
    cpu_title_col.set_hexpand(true);
    let cpu_name_lbl = gtk4::Label::new(Some("Intel Core Ultra 7 270K Plus"));
    cpu_name_lbl.add_css_class("nyx-nav-title");
    cpu_name_lbl.set_halign(gtk4::Align::Start);
    let cpu_gov_lbl = gtk4::Label::new(Some("intel_pstate · EPP: balance_performance"));
    cpu_gov_lbl.add_css_class("nyx-caption");
    cpu_gov_lbl.add_css_class("nyx-tabular");
    cpu_gov_lbl.set_halign(gtk4::Align::Start);
    cpu_title_col.append(&cpu_name_lbl);
    cpu_title_col.append(&cpu_gov_lbl);

    let cpu_big_lbl = gtk4::Label::new(Some(&format!("{init_cpu_pct:04.1}%")));
    cpu_big_lbl.add_css_class("nyx-metric-big");
    cpu_header.append(&cpu_title_col);
    cpu_header.append(&cpu_big_lbl);

    let cpu_spark = gtk4::DrawingArea::builder()
        .content_width(340)
        .content_height(96)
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

    let cpu_metrics_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let cpu_temp_badge = gtk4::Label::new(Some("Pkg: -- °C"));
    cpu_temp_badge.add_css_class("nyx-badge");
    let cpu_freq_badge = gtk4::Label::new(Some("Freq: -- / -- MHz"));
    cpu_freq_badge.add_css_class("nyx-badge");
    let cpu_cores_badge = gtk4::Label::new(Some("Threads: --"));
    cpu_cores_badge.add_css_class("nyx-badge");
    cpu_metrics_row.append(&cpu_temp_badge);
    cpu_metrics_row.append(&cpu_freq_badge);
    cpu_metrics_row.append(&cpu_cores_badge);

    cpu_pane.append(&cpu_header);
    cpu_pane.append(&cpu_spark);
    cpu_pane.append(&cpu_metrics_row);

    // --- Right Cockpit: Intel Arc B580 (`xe` DRM + VRAM ioctl + fdinfo) ---
    let gpu_pane = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
    gpu_pane.add_css_class("nyx-subcard");

    let gpu_header = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let gpu_title_col = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
    gpu_title_col.set_hexpand(true);
    let gpu_name_lbl = gtk4::Label::new(Some("Intel Arc B580 · xe DRM"));
    gpu_name_lbl.add_css_class("nyx-nav-title");
    gpu_name_lbl.set_halign(gtk4::Align::Start);
    let gpu_drv_lbl = gtk4::Label::new(Some("fdinfo Engine Cycles · renderD129 ioctl"));
    gpu_drv_lbl.add_css_class("nyx-caption");
    gpu_drv_lbl.add_css_class("nyx-tabular");
    gpu_drv_lbl.set_halign(gtk4::Align::Start);
    gpu_title_col.append(&gpu_name_lbl);
    gpu_title_col.append(&gpu_drv_lbl);

    let gpu_big_lbl = gtk4::Label::new(Some(&format!("{init_gpu_pct:04.1}%")));
    gpu_big_lbl.add_css_class("nyx-metric-big");
    gpu_header.append(&gpu_title_col);
    gpu_header.append(&gpu_big_lbl);

    let gpu_spark = gtk4::DrawingArea::builder()
        .content_width(340)
        .content_height(96)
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

    // Exact `11.93 GiB` VRAM Bar (`DRM_IOCTL_XE_DEVICE_QUERY`)
    let vram_box = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
    let vram_lbl_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    let vram_title = gtk4::Label::new(Some("显存占用 VRAM (DRM_IOCTL_XE_DEVICE_QUERY):"));
    vram_title.add_css_class("nyx-caption");
    vram_title.set_halign(gtk4::Align::Start);
    vram_title.set_hexpand(true);
    let vram_val_lbl = gtk4::Label::new(Some("-- / 11.93 GiB"));
    vram_val_lbl.add_css_class("nyx-metric-sm");
    vram_lbl_row.append(&vram_title);
    vram_lbl_row.append(&vram_val_lbl);

    let vram_bar = gtk4::ProgressBar::new();
    vram_bar.add_css_class("nyx-meter");
    vram_bar.add_css_class("secondary");
    vram_box.append(&vram_lbl_row);
    vram_box.append(&vram_bar);

    let gpu_metrics_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    let gpu_clock_badge = gtk4::Label::new(Some("Clk: -- / 2850 MHz"));
    gpu_clock_badge.add_css_class("nyx-badge");
    let gpu_watts_badge = gtk4::Label::new(Some("Board: -- W"));
    gpu_watts_badge.add_css_class("nyx-badge");
    let gpu_temps_badge = gtk4::Label::new(Some("Pkg/VRAM: -- / -- °C"));
    gpu_temps_badge.add_css_class("nyx-badge");
    let gpu_fan_badge = gtk4::Label::new(Some("Fan: -- RPM"));
    gpu_fan_badge.add_css_class("nyx-badge");

    gpu_metrics_row.append(&gpu_clock_badge);
    gpu_metrics_row.append(&gpu_watts_badge);
    gpu_metrics_row.append(&gpu_temps_badge);
    gpu_metrics_row.append(&gpu_fan_badge);

    gpu_pane.append(&gpu_header);
    gpu_pane.append(&gpu_spark);
    gpu_pane.append(&vram_box);
    gpu_pane.append(&gpu_metrics_row);

    dual_grid.attach(&cpu_pane, 0, 0, 1, 1);
    dual_grid.attach(&gpu_pane, 1, 0, 1, 1);
    cockpit_body.append(&dual_grid);
    page.append(&cockpit_card);

    // ========================================================================
    // Card 3: DDR5 RAM / Swap & NVMe Storage + Thermal Bars
    // ========================================================================
    let (mem_card, mem_actions, mem_body) = build_section_card(
        "内存、交换空间与 NVMe 固态热力图",
        "DDR5 MEMORY · SWAP · NVME STORAGE & THERMALS",
        Some("基于 /proc/meminfo、libc::statvfs 与 hwmon (nvme / spd5118) 零阻塞采样"),
    );
    coord.register_card("perf-storage", &scroller, &mem_card);

    let thermals_strip = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    mem_actions.append(&thermals_strip);

    let ram_row = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
    let ram_hdr = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let ram_title = gtk4::Label::new(Some("物理内存 DDR5 RAM:"));
    ram_title.add_css_class("nyx-caption");
    ram_title.set_halign(gtk4::Align::Start);
    ram_title.set_hexpand(true);
    let ram_val_lbl = gtk4::Label::new(Some("-- / -- GiB"));
    ram_val_lbl.add_css_class("nyx-metric-sm");
    ram_hdr.append(&ram_title);
    ram_hdr.append(&ram_val_lbl);
    let ram_bar = gtk4::ProgressBar::new();
    ram_bar.add_css_class("nyx-meter");
    ram_row.append(&ram_hdr);
    ram_row.append(&ram_bar);

    let swap_row = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
    let swap_hdr = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let swap_title = gtk4::Label::new(Some("交换分区 Swap / ZRAM:"));
    swap_title.add_css_class("nyx-caption");
    swap_title.set_halign(gtk4::Align::Start);
    swap_title.set_hexpand(true);
    let swap_val_lbl = gtk4::Label::new(Some("-- / -- GiB"));
    swap_val_lbl.add_css_class("nyx-metric-sm");
    swap_hdr.append(&swap_title);
    swap_hdr.append(&swap_val_lbl);
    let swap_bar = gtk4::ProgressBar::new();
    swap_bar.add_css_class("nyx-meter");
    swap_row.append(&swap_hdr);
    swap_row.append(&swap_bar);

    let disks_box = gtk4::Box::new(gtk4::Orientation::Vertical, 6);

    mem_body.append(&ram_row);
    mem_body.append(&swap_row);
    mem_body.append(&disks_box);
    page.append(&mem_card);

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

    // Updater closure applying a `SystemTelemetrySnapshot`
    let apply_telemetry_ui: Rc<dyn Fn(&SystemTelemetrySnapshot)> = {
        let cpu_hist = Rc::clone(&cpu_history);
        let gpu_hist = Rc::clone(&gpu_history);
        let cpu_big = cpu_big_lbl;
        let cpu_gov = cpu_gov_lbl;
        let cpu_temp = cpu_temp_badge;
        let cpu_freq = cpu_freq_badge;
        let cpu_cores = cpu_cores_badge;
        let cpu_sp = cpu_spark;
        let gpu_name = gpu_name_lbl;
        let gpu_drv = gpu_drv_lbl;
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
        let swap_val = swap_val_lbl;
        let swap_b = swap_bar;
        let disks_c = disks_box;
        let thermals_c = thermals_strip;

        Rc::new(move |snap: &SystemTelemetrySnapshot| {
            // 1. CPU
            push_sample(&mut cpu_hist.borrow_mut(), snap.cpu.usage_percent);
            cpu_big.set_text(&format!("{:04.1}%", snap.cpu.usage_percent));
            cpu_gov.set_text(&format!(
                "{} · Gov: {} · EPP: {}",
                if snap.cpu.scaling_driver.is_empty() {
                    "intel_pstate"
                } else {
                    &snap.cpu.scaling_driver
                },
                if snap.cpu.scaling_governor.is_empty() {
                    "powersave"
                } else {
                    &snap.cpu.scaling_governor
                },
                snap.cpu.epp.as_deref().unwrap_or("balance_performance")
            ));
            cpu_temp.set_text(&match snap.cpu.package_temp_c {
                Some(c) => format!("Pkg: {c:.0}°C"),
                None => "Pkg: --°C".into(),
            });
            cpu_freq.set_text(&format!(
                "Freq: {} / {} MHz",
                snap.cpu.cur_freq_mhz, snap.cpu.max_freq_mhz
            ));
            cpu_cores.set_text(&format!("Threads: {}", snap.cpu.per_core_percent.len()));
            cpu_sp.queue_draw();

            // 2. Primary GPU (`Intel Arc B580` `xe`)
            if let Some(gpu) = snap.primary_gpu() {
                push_sample(&mut gpu_hist.borrow_mut(), gpu.busy_percent);
                gpu_name.set_text(&format!("{} · {} ({})", gpu.info.model_name, gpu.info.driver, gpu.info.pci_bdf));
                gpu_drv.set_text(&format!(
                    "3D {:.0}% · Comp {:.0}% · Dec {:.0}% · Copy {:.0}%",
                    gpu.engines.render_3d_percent,
                    gpu.engines.compute_percent,
                    gpu.engines.video_decode_percent,
                    gpu.engines.copy_percent
                ));
                gpu_big.set_text(&format!("{:04.1}%", gpu.busy_percent));

                let gib = 1024.0 * 1024.0 * 1024.0;
                let used_gib = (gpu.vram_used_bytes as f64) / gib;
                let tot_gib = (gpu.vram_total_bytes as f64) / gib;
                let frac = if gpu.vram_total_bytes > 0 {
                    (gpu.vram_used_bytes as f64 / gpu.vram_total_bytes as f64).clamp(0.0, 1.0)
                } else {
                    0.0
                };
                vram_val.set_text(&format!(
                    "{used_gib:.2} / {tot_gib:.2} GiB ({:.1}%)",
                    frac * 100.0
                ));
                vram_b.set_fraction(frac);

                let max_mhz = if gpu.max_freq_mhz > 0 {
                    gpu.max_freq_mhz
                } else {
                    2850
                };
                gpu_clk.set_text(&format!("Clk: {} / {} MHz", gpu.act_freq_mhz, max_mhz));
                gpu_w.set_text(&match (gpu.power_watts, gpu.power_cap_watts) {
                    (Some(w), Some(cap)) => format!("Board: {w:.1} / {cap:.0}W"),
                    (Some(w), None) => format!("Board: {w:.1}W"),
                    _ => "Board: -- W".into(),
                });
                gpu_t.set_text(&format!(
                    "Pkg/VRAM: {} / {}°C",
                    gpu.pkg_temp_c
                        .map_or_else(|| "--".into(), |t| format!("{t:.0}")),
                    gpu.vram_temp_c
                        .map_or_else(|| "--".into(), |t| format!("{t:.0}")),
                ));
                gpu_f.set_text(&format!(
                    "Fan: {} RPM",
                    gpu.fan_rpm.unwrap_or(0)
                ));
                gpu_sp.queue_draw();
            }

            // 3. Memory & Swap
            let gib = 1024.0 * 1024.0 * 1024.0;
            let r_used = (snap.memory.used_bytes as f64) / gib;
            let r_tot = (snap.memory.total_bytes as f64) / gib;
            ram_val.set_text(&format!(
                "{r_used:.2} / {r_tot:.2} GiB ({:.1}%)",
                snap.memory.usage_percent
            ));
            ram_b.set_fraction(f64::from(snap.memory.usage_percent / 100.0).clamp(0.0, 1.0));

            let s_used = (snap.memory.swap_used_bytes as f64) / gib;
            let s_tot = (snap.memory.swap_total_bytes as f64) / gib;
            swap_val.set_text(&format!(
                "{s_used:.2} / {s_tot:.2} GiB ({:.1}%)",
                snap.memory.swap_usage_percent
            ));
            swap_b.set_fraction(f64::from(snap.memory.swap_usage_percent / 100.0).clamp(0.0, 1.0));

            // 4. Disks & NVMe Thermals
            while let Some(c) = disks_c.first_child() {
                disks_c.remove(&c);
            }
            for d in &snap.disks {
                let d_row = gtk4::Box::new(gtk4::Orientation::Vertical, 3);
                let d_hdr = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
                let m_lbl = gtk4::Label::new(Some(&format!("挂载点 {}", d.mount_point.display())));
                m_lbl.add_css_class("nyx-caption");
                m_lbl.set_halign(gtk4::Align::Start);
                m_lbl.set_hexpand(true);
                let v_lbl = gtk4::Label::new(Some(&format!(
                    "{:.1} / {:.1} GiB ({:.0}%)",
                    (d.used_bytes as f64) / gib,
                    (d.total_bytes as f64) / gib,
                    d.usage_percent
                )));
                v_lbl.add_css_class("nyx-metric-sm");
                d_hdr.append(&m_lbl);
                d_hdr.append(&v_lbl);
                let pb = gtk4::ProgressBar::new();
                pb.add_css_class("nyx-meter");
                pb.set_fraction(f64::from(d.usage_percent / 100.0).clamp(0.0, 1.0));
                d_row.append(&d_hdr);
                d_row.append(&pb);
                disks_c.append(&d_row);
            }

            while let Some(c) = thermals_c.first_child() {
                thermals_c.remove(&c);
            }
            for sensor in snap.nvme_temps.iter().take(4) {
                let pill = gtk4::Label::new(Some(&format!(
                    "{}: {:.0}°C",
                    sensor.subsystem.to_uppercase(),
                    sensor.temp_c
                )));
                pill.add_css_class("nyx-badge");
                pill.add_css_class("nyx-tabular");
                thermals_c.append(&pill);
            }
        })
    };

    if let Some(ref init_snap) = initial.telemetry {
        apply_telemetry_ui(init_snap);
    }

    // Smart 1.5s Telemetry Timer — automatically pauses when window/domain is hidden!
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
                sc.is_mapped() && *active_tab_ref.borrow() == StudioTab::PerformanceHardware;
            if !domain_visible {
                badge_timer.set_text("SAMPLER: PAUSED (0% IDLE)");
                return glib::ControlFlow::Continue;
            }

            badge_timer.set_text("SAMPLER: 1.5s LIVE");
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

/// Draw a smooth Catmull-Rom -> Cubic Bezier area sparkline with subtle 25/50/75% reference hairlines.
fn draw_smooth_sparkline(
    cr: &cairo::Context,
    w: f64,
    h: f64,
    samples: &VecDeque<f32>,
    stroke_rgb: &Rgb,
    sunken_rgb: &Rgb,
) {
    // Sunken background
    cr.set_source_rgba(
        f64::from(sunken_rgb.r) / 255.0,
        f64::from(sunken_rgb.g) / 255.0,
        f64::from(sunken_rgb.b) / 255.0,
        1.0,
    );
    cr.rectangle(0.0, 0.0, w, h);
    let _ = cr.fill();

    // Reference 25% / 50% / 75% gridlines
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
            // Gentle visual floor so idle 2–6% curves remain clearly legible on 4K displays
            let norm = (f64::from(v) / 100.0).clamp(0.02, 1.0);
            let y = pad_top + usable_h * (1.0 - norm);
            (x, y)
        })
        .collect();

    let sr = f64::from(stroke_rgb.r) / 255.0;
    let sg = f64::from(stroke_rgb.g) / 255.0;
    let sb = f64::from(stroke_rgb.b) / 255.0;

    // Build smooth Catmull-Rom spline path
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

    // Area gradient fill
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

    // Crisp 2px top curve stroke
    cr.new_path();
    trace_curve(cr);
    cr.set_source_rgba(sr, sg, sb, 0.96);
    cr.set_line_width(2.0);
    let _ = cr.stroke();

    // Live endpoint dot
    if let Some(&(lx, ly)) = pts.last() {
        cr.arc(lx - 2.0, ly, 3.2, 0.0, std::f64::consts::TAU);
        cr.set_source_rgba(sr, sg, sb, 1.0);
        let _ = cr.fill();
    }
}
