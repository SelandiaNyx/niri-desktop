//! Live CPU/GPU telemetry cockpit with dual Cairo sparklines and RAM/VRAM meters for Domain 6.
//!
//! - **What this file owns**:
//!   Builds the `"perf-cockpit"` card inside the `"sensors"` sub-tab, including smooth Catmull-Rom
//!   sparkline panes for CPU and primary GPU utilization, memory/VRAM progress bars, theme-reactive
//!   redraw hooks, the embedded `silicon_scx::build_gpu_depth_strip`, and delegation across
//!   `format`, `sparkline`, `telemetry_apply`, and `timer`.
//! - **Explicitly does NOT touch**: Does not probe hardware on the GTK main thread, does not manage
//!   process lists (`task_manager`), or network/disk waveforms (`io_monitor`).
//! - **Fault-isolation & safety boundaries**: Never fabricates `0 RPM` on fanless/iGPU hardware;
//!   sanitizes dynamic GPU names against Bidi/control characters; clamps non-finite telemetry and
//!   sparkline bounds; stores `glib::WeakRef` handles inside telemetry/theme closures and removes
//!   its `glib::SourceId` on `unmap`/`destroy`; disables timers in `read_only_mode`.

mod format;
mod sparkline;
mod telemetry_apply;
mod timer;

#[cfg(test)]
mod tests;

use std::cell::RefCell;
use std::collections::VecDeque;
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;

use crate::domains::{
    BadgeKind, DomainCoordinator, build_section_card, configure_ellipsize, set_badge_state,
};
use crate::runtime::{StudioInitialData, StudioRuntime};

use super::silicon_scx;
use self::format::{GPU_NAME_MAX_CHARS, sanitize_gpu_model_name};
use self::sparkline::draw_smooth_sparkline;
use self::telemetry_apply::{
    CockpitWidgetRefs, apply_telemetry_snapshot, make_telemetry_applier,
};
use self::timer::attach_telemetry_timer;

pub(in crate::domains::performance_gaming) fn build_cockpit_card(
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
    let init_gpu_name = initial
        .telemetry
        .as_ref()
        .and_then(|t| t.primary_gpu())
        .map(|g| sanitize_gpu_model_name(&g.info.model_name, GPU_NAME_MAX_CHARS))
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| tr(loc, "显卡设备", "Graphics Processor").to_string());
    let gpu_name_lbl = gtk4::Label::new(Some(&init_gpu_name));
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

    let widgets = CockpitWidgetRefs {
        sampler_badge: sampler_badge.clone(),
        cpu_big_lbl,
        cpu_temp_badge,
        cpu_freq_badge,
        cpu_cores_badge,
        cpu_spark,
        gpu_name_lbl,
        gpu_big_lbl,
        vram_title,
        vram_val_lbl,
        vram_bar,
        gpu_clock_badge,
        gpu_watts_badge,
        gpu_temps_badge,
        gpu_fan_badge,
        gpu_spark,
        ram_val_lbl,
        ram_bar,
    };

    if let Some(ref init_snap) = initial.telemetry {
        apply_telemetry_snapshot(&widgets, &cpu_history, &gpu_history, init_snap, loc);
    }

    if !runtime.read_only_mode {
        let apply_telemetry_ui =
            make_telemetry_applier(&widgets, cpu_history, gpu_history, loc);
        attach_telemetry_timer(
            &cockpit_card,
            sensors_scroller,
            &sampler_badge,
            runtime,
            coord,
            apply_telemetry_ui,
            loc,
        );
    }

    cockpit_card
}
