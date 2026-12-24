//! Live CPU/GPU telemetry cockpit with dual Cairo sparklines and RAM/VRAM meters for Domain 6.
//!
//! - **What this file owns**:
//!   Builds the `"perf-cockpit"` card inside the `"sensors"` sub-tab, including smooth Catmull-Rom
//!   sparkline rendering for CPU and primary GPU utilization, memory/VRAM progress bars, theme-reactive
//!   redraw hooks, the embedded `silicon_scx::build_gpu_depth_strip`, and a visibility-aware 1.5s
//!   background sampling timer.
//! - **Explicitly does NOT touch**: Does not probe hardware on the GTK main thread, does not manage
//!   process lists (`task_manager`), or network/disk waveforms (`io_monitor`).
//! - **Fault-isolation & safety boundaries**: Never fabricates `0 RPM` on fanless/iGPU hardware;
//!   explicitly stores and removes its `glib::SourceId` on `unmap` and `destroy`, guards callbacks
//!   with `WeakRef` + coordinator generation checks, and disables timers in `read_only_mode`.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use gtk4::prelude::*;
use niridesk_design::{Rgb, tr};
use niridesk_ipc::{StudioTab, UiLocale};
use niridesk_sys::SystemTelemetrySnapshot;

use crate::domains::{
    BadgeKind, DomainCoordinator, build_section_card, configure_ellipsize, set_badge_state,
};
use crate::i18n_helpers::format_bytes_compact;
use crate::runtime::{StudioInitialData, StudioRuntime};

use super::silicon_scx;

const SPARKLINE_LEN: usize = 48;

pub(super) fn build_cockpit_card(
    runtime: &StudioRuntime,
    initial: &StudioInitialData,
    coord: &DomainCoordinator,
    sensors_scroller: &gtk4::ScrolledWindow,
    loc: UiLocale,
) -> gtk4::Box {
    let (cockpit_card, cockpit_actions, cockpit_body) = build_section_card(
        tr(loc, "处理器与显卡实时监控", "Processor & GPU Live Telemetry"),
        Some(tr(
            loc,
            "实时展示 CPU、显卡以及系统内存与显存占用曲线，并探测 PCIe、ReBAR 与硬件加速支持深度。",
            "Real-time CPU, GPU, system memory, and VRAM telemetry alongside PCIe link, ReBAR, and acceleration capabilities.",
        )),
    );

    let has_init_telemetry = initial.telemetry.is_some();
    let has_init_gpu = initial
        .telemetry
        .as_ref()
        .and_then(|t| t.primary_gpu())
        .is_some();
    let sampler_badge = gtk4::Label::new(None);
    if has_init_telemetry {
        set_badge_state(
            &sampler_badge,
            BadgeKind::Ok,
            tr(loc, "实时监控中", "Live Telemetry"),
        );
    } else {
        set_badge_state(
            &sampler_badge,
            BadgeKind::Warn,
            tr(loc, "遥测不可用", "Telemetry Unavailable"),
        );
    }
    cockpit_actions.append(&sampler_badge);

    let dual_grid = gtk4::Grid::builder()
        .column_spacing(12)
        .row_spacing(10)
        .column_homogeneous(true)
        .hexpand(true)
        .build();

    let cpu_history: Rc<RefCell<VecDeque<f32>>> = Rc::new(RefCell::new(VecDeque::new()));
    let gpu_history: Rc<RefCell<VecDeque<f32>>> = Rc::new(RefCell::new(VecDeque::new()));

    // Left Pane: CPU
    let cpu_pane = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
    cpu_pane.add_css_class("nd-tile");
    let cpu_header = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let cpu_name_lbl = gtk4::Label::new(Some(tr(loc, "处理器", "Processor")));
    cpu_name_lbl.add_css_class("nd-row-title");
    cpu_name_lbl.set_halign(gtk4::Align::Start);
    cpu_name_lbl.set_hexpand(true);
    configure_ellipsize(&cpu_name_lbl, 34);

    let cpu_big_lbl = gtk4::Label::new(Some("—"));
    cpu_big_lbl.add_css_class("nd-metric-big");
    cpu_header.append(&cpu_name_lbl);
    cpu_header.append(&cpu_big_lbl);

    let cpu_spark = gtk4::DrawingArea::builder()
        .content_width(200)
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
    let cpu_temp_badge = gtk4::Label::new(Some("—"));
    cpu_temp_badge.add_css_class("nd-badge");
    let cpu_freq_badge = gtk4::Label::new(Some("—"));
    cpu_freq_badge.add_css_class("nd-badge");
    let cpu_cores_badge = gtk4::Label::new(Some("—"));
    cpu_cores_badge.add_css_class("nd-badge");
    cpu_metrics_row.append(&cpu_temp_badge);
    cpu_metrics_row.append(&cpu_freq_badge);
    cpu_metrics_row.append(&cpu_cores_badge);

    let ram_hdr = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    let ram_title = gtk4::Label::new(Some(tr(loc, "系统物理内存：", "System Memory:")));
    ram_title.add_css_class("nd-caption");
    ram_title.set_halign(gtk4::Align::Start);
    ram_title.set_hexpand(true);
    let ram_val_lbl = gtk4::Label::new(Some("—"));
    ram_val_lbl.add_css_class("nd-metric-sm");
    ram_hdr.append(&ram_title);
    ram_hdr.append(&ram_val_lbl);
    let ram_bar = gtk4::ProgressBar::new();
    ram_bar.add_css_class("nd-meter");
    ram_bar.update_property(&[gtk4::accessible::Property::Label(tr(
        loc,
        "系统物理内存占用",
        "System memory usage",
    ))]);

    cpu_pane.append(&cpu_header);
    cpu_pane.append(&cpu_spark);
    cpu_pane.append(&ram_hdr);
    cpu_pane.append(&ram_bar);
    cpu_pane.append(&cpu_metrics_row);

    // Right Pane: GPU
    let gpu_pane = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
    gpu_pane.add_css_class("nd-tile");
    let gpu_header = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let gpu_name_lbl = gtk4::Label::new(Some(
        initial
            .telemetry
            .as_ref()
            .and_then(|t| t.primary_gpu())
            .map(|g| g.info.model_name.trim())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| tr(loc, "显卡设备", "Graphics Processor")),
    ));
    gpu_name_lbl.add_css_class("nd-row-title");
    gpu_name_lbl.add_css_class("nd-user-content");
    gpu_name_lbl.set_halign(gtk4::Align::Start);
    gpu_name_lbl.set_hexpand(true);
    configure_ellipsize(&gpu_name_lbl, 34);

    let gpu_big_lbl = gtk4::Label::new(Some("—"));
    gpu_big_lbl.add_css_class("nd-metric-big");
    gpu_header.append(&gpu_name_lbl);
    gpu_header.append(&gpu_big_lbl);

    let gpu_spark = gtk4::DrawingArea::builder()
        .content_width(200)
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

    let init_has_dedicated_vram = initial
        .telemetry
        .as_ref()
        .and_then(|t| t.primary_gpu())
        .is_some_and(|g| g.vram_total_bytes > 0);
    let vram_hdr = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    let vram_title = gtk4::Label::new(Some(if init_has_dedicated_vram {
        tr(loc, "独立显存占用：", "VRAM Usage:")
    } else {
        tr(loc, "显存 / 共享内存：", "GPU Memory:")
    }));
    vram_title.add_css_class("nd-caption");
    vram_title.set_halign(gtk4::Align::Start);
    vram_title.set_hexpand(true);
    let vram_val_lbl = gtk4::Label::new(Some("—"));
    vram_val_lbl.add_css_class("nd-metric-sm");
    vram_hdr.append(&vram_title);
    vram_hdr.append(&vram_val_lbl);
    let vram_bar = gtk4::ProgressBar::new();
    vram_bar.add_css_class("nd-meter");
    vram_bar.add_css_class("secondary");
    vram_bar.update_property(&[gtk4::accessible::Property::Label(tr(
        loc,
        "显卡显存占用",
        "GPU memory usage",
    ))]);

    let gpu_metrics_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    let gpu_clock_badge = gtk4::Label::new(Some("—"));
    gpu_clock_badge.add_css_class("nd-badge");
    let gpu_watts_badge = gtk4::Label::new(Some("—"));
    gpu_watts_badge.add_css_class("nd-badge");
    let gpu_temps_badge = gtk4::Label::new(Some("—"));
    gpu_temps_badge.add_css_class("nd-badge");
    // Avoid faking `0 RPM` on iGPU / fanless hardware before first fan telemetry arrives.
    let gpu_fan_badge = gtk4::Label::new(Some(if has_init_gpu {
        "—"
    } else {
        tr(loc, "未检测到显卡", "No GPU")
    }));
    gpu_fan_badge.add_css_class("nd-badge");
    if !has_init_gpu {
        gpu_fan_badge.add_css_class("nd-badge-warn");
    }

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

    // Compact GPU Silicon, PCIe Link, ReBAR, VRAM, Vulkan & VA-API Acceleration Depth Strip
    let gpu_depth_strip = silicon_scx::build_gpu_depth_strip(runtime, coord, loc);
    cockpit_body.append(&gpu_depth_strip);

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

    let apply_telemetry_ui: Rc<dyn Fn(&SystemTelemetrySnapshot)> = {
        let cpu_hist = Rc::clone(&cpu_history);
        let gpu_hist = Rc::clone(&gpu_history);
        let s_badge = sampler_badge.clone();
        let cpu_big = cpu_big_lbl;
        let cpu_temp = cpu_temp_badge;
        let cpu_freq = cpu_freq_badge;
        let cpu_cores = cpu_cores_badge;
        let cpu_sp = cpu_spark;
        let gpu_name = gpu_name_lbl;
        let gpu_big = gpu_big_lbl;
        let vram_lbl = vram_title;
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
            set_badge_state(
                &s_badge,
                BadgeKind::Ok,
                tr(loc, "实时监控中", "Live Telemetry"),
            );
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
                if !gpu.info.model_name.trim().is_empty() {
                    gpu_name.set_text(gpu.info.model_name.trim());
                }
                push_sample(&mut gpu_hist.borrow_mut(), gpu.busy_percent);
                gpu_big.set_text(&format!("{:04.1}%", gpu.busy_percent));
                if gpu.vram_total_bytes > 0 {
                    vram_lbl.set_text(tr(loc, "独立显存占用：", "VRAM Usage:"));
                    let frac =
                        (gpu.vram_used_bytes as f64 / gpu.vram_total_bytes as f64).clamp(0.0, 1.0);
                    vram_val.set_text(&format!(
                        "{} / {}",
                        format_bytes_compact(gpu.vram_used_bytes),
                        format_bytes_compact(gpu.vram_total_bytes)
                    ));
                    vram_b.set_fraction(frac);
                } else {
                    vram_lbl.set_text(tr(loc, "显存 / 共享内存：", "Shared GPU Memory:"));
                    vram_val.set_text("—");
                    vram_b.set_fraction(0.0);
                }
                gpu_clk.set_text(&format!("{}MHz", gpu.act_freq_mhz));
                if let Some(w) = gpu.power_watts {
                    gpu_w.set_text(&format!("{w:.1}W"));
                }
                if let Some(t) = gpu.pkg_temp_c {
                    gpu_t.set_text(&format!("{t:.0}°C"));
                }
                if let Some(rpm) = gpu.fan_rpm {
                    set_badge_state(
                        &gpu_f,
                        BadgeKind::Neutral,
                        &match loc {
                            UiLocale::ZhCn => format!("{rpm} 转/分"),
                            UiLocale::EnUs => format!("{rpm} RPM"),
                        },
                    );
                } else {
                    set_badge_state(&gpu_f, BadgeKind::Neutral, "—");
                }
                gpu_sp.queue_draw();
            } else {
                set_badge_state(
                    &gpu_f,
                    BadgeKind::Warn,
                    tr(loc, "未检测到显卡", "No GPU"),
                );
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
        // Store and explicitly remove the 1.5s SourceId on unmap/destroy so hidden tabs never
        // leak timers or waste CPU wakeups, and update badge CSS via `set_badge_state`.
        let timer_id: Rc<RefCell<Option<glib::SourceId>>> = Rc::new(RefCell::new(None));
        let scroller_weak = sensors_scroller.downgrade();
        let active_tab_ref = Rc::clone(&coord.active_tab);
        let rt_timer = runtime.clone();
        let coord_timer = coord.clone();
        let expected_gen = coord.generation();
        let badge_timer = sampler_badge.downgrade();
        let apply_timer = Rc::clone(&apply_telemetry_ui);

        let start_timer = {
            let tid_slot = Rc::clone(&timer_id);
            let sc_w = scroller_weak.clone();
            let active_tab_ref = Rc::clone(&active_tab_ref);
            let rt_timer = rt_timer.clone();
            let coord_timer = coord_timer.clone();
            let badge_timer = badge_timer.clone();
            let apply_timer = Rc::clone(&apply_timer);
            move || {
                if tid_slot.borrow().is_some() {
                    return;
                }
                let tid_inner = Rc::clone(&tid_slot);
                let sc_w = sc_w.clone();
                let active_tab_ref = Rc::clone(&active_tab_ref);
                let rt_timer = rt_timer.clone();
                let coord_timer = coord_timer.clone();
                let badge_timer = badge_timer.clone();
                let apply_timer = Rc::clone(&apply_timer);
                let id = glib::timeout_add_local(Duration::from_millis(1500), move || {
                    let Some(sc) = sc_w.upgrade() else {
                        *tid_inner.borrow_mut() = None;
                        return glib::ControlFlow::Break;
                    };
                    if coord_timer.generation() != expected_gen {
                        *tid_inner.borrow_mut() = None;
                        return glib::ControlFlow::Break;
                    }
                    let domain_visible = sc.is_mapped()
                        && sc.is_visible()
                        && *active_tab_ref.borrow() == StudioTab::PerformanceGaming;
                    if !domain_visible {
                        if let Some(b) = badge_timer.upgrade() {
                            set_badge_state(
                                &b,
                                BadgeKind::Neutral,
                                tr(loc, "后台已休眠", "Paused"),
                            );
                        }
                        return glib::ControlFlow::Continue;
                    }
                    if let Some(b) = badge_timer.upgrade() {
                        set_badge_state(
                            &b,
                            BadgeKind::Ok,
                            tr(loc, "实时监控中", "Live Telemetry"),
                        );
                    }
                    let hw = Arc::clone(&rt_timer.hw_monitor);
                    let apply_done = Rc::clone(&apply_timer);
                    coord_timer.spawn_scoped(
                        &rt_timer,
                        async move {
                            tokio::task::spawn_blocking(move || {
                                hw.lock().ok().and_then(|mut g| {
                                    g.get_or_insert_with(niridesk_sys::HardwareMonitor::new)
                                        .sample()
                                        .ok()
                                })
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
                *tid_slot.borrow_mut() = Some(id);
            }
        };

        let start_on_map = start_timer.clone();
        cockpit_card.connect_map(move |_| start_on_map());
        let tid_unmap = Rc::clone(&timer_id);
        let badge_unmap = sampler_badge.downgrade();
        cockpit_card.connect_unmap(move |_| {
            if let Some(id) = tid_unmap.borrow_mut().take() {
                id.remove();
            }
            if let Some(b) = badge_unmap.upgrade() {
                set_badge_state(&b, BadgeKind::Neutral, tr(loc, "后台已休眠", "Paused"));
            }
        });
        let tid_destroy = Rc::clone(&timer_id);
        cockpit_card.connect_destroy(move |_| {
            if let Some(id) = tid_destroy.borrow_mut().take() {
                id.remove();
            }
        });
        if sensors_scroller.is_mapped() {
            start_timer();
        }
    }

    cockpit_card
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
