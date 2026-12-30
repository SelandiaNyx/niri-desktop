//! Weak-ref-safe telemetry snapshot applier for `"perf-cockpit"`.
//!
//! - **What this file owns**:
//!   [`CockpitWidgetRefs`], [`WeakCockpitWidgets`], and [`make_telemetry_applier`] to project each
//!   [`SystemTelemetrySnapshot`] onto the CPU/GPU sparklines, badges, and RAM/VRAM progress bars.
//! - **Explicitly does NOT touch**: Widget construction, background timers, or hardware probing.
//! - **Fault-isolation & safety boundaries**: Captures only `glib::WeakRef` handles inside the
//!   returned closure so `map` handlers and in-flight async completions never form strong GTK
//!   reference cycles or keep destroyed widgets alive. Routes all untrusted names and numeric
//!   fields through `format` sanitizers and clamps.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::SystemTelemetrySnapshot;

use crate::domains::{BadgeKind, set_badge_state};

use super::format::{
    GPU_NAME_MAX_CHARS, format_fan_badge, format_percent_label, format_power_badge,
    format_ram_ratio, format_temp_badge, format_threads_badge, format_vram_ratio,
    sanitize_gpu_model_name,
};
use super::sparkline::push_sample;

/// Strong widget handles passed at card construction time before downgrading to weak refs.
pub(super) struct CockpitWidgetRefs {
    pub sampler_badge: gtk4::Label,
    pub cpu_big_lbl: gtk4::Label,
    pub cpu_temp_badge: gtk4::Label,
    pub cpu_freq_badge: gtk4::Label,
    pub cpu_cores_badge: gtk4::Label,
    pub cpu_spark: gtk4::DrawingArea,
    pub gpu_name_lbl: gtk4::Label,
    pub gpu_big_lbl: gtk4::Label,
    pub vram_title: gtk4::Label,
    pub vram_val_lbl: gtk4::Label,
    pub vram_bar: gtk4::ProgressBar,
    pub gpu_clock_badge: gtk4::Label,
    pub gpu_watts_badge: gtk4::Label,
    pub gpu_temps_badge: gtk4::Label,
    pub gpu_fan_badge: gtk4::Label,
    pub gpu_spark: gtk4::DrawingArea,
    pub ram_val_lbl: gtk4::Label,
    pub ram_bar: gtk4::ProgressBar,
}

/// Weak widget handles retained by the telemetry applier closure to prevent GTK retention cycles.
struct WeakCockpitWidgets {
    sampler_badge: glib::WeakRef<gtk4::Label>,
    cpu_big_lbl: glib::WeakRef<gtk4::Label>,
    cpu_temp_badge: glib::WeakRef<gtk4::Label>,
    cpu_freq_badge: glib::WeakRef<gtk4::Label>,
    cpu_cores_badge: glib::WeakRef<gtk4::Label>,
    cpu_spark: glib::WeakRef<gtk4::DrawingArea>,
    gpu_name_lbl: glib::WeakRef<gtk4::Label>,
    gpu_big_lbl: glib::WeakRef<gtk4::Label>,
    vram_title: glib::WeakRef<gtk4::Label>,
    vram_val_lbl: glib::WeakRef<gtk4::Label>,
    vram_bar: glib::WeakRef<gtk4::ProgressBar>,
    gpu_clock_badge: glib::WeakRef<gtk4::Label>,
    gpu_watts_badge: glib::WeakRef<gtk4::Label>,
    gpu_temps_badge: glib::WeakRef<gtk4::Label>,
    gpu_fan_badge: glib::WeakRef<gtk4::Label>,
    gpu_spark: glib::WeakRef<gtk4::DrawingArea>,
    ram_val_lbl: glib::WeakRef<gtk4::Label>,
    ram_bar: glib::WeakRef<gtk4::ProgressBar>,
}

impl WeakCockpitWidgets {
    fn downgrade(w: &CockpitWidgetRefs) -> Self {
        Self {
            sampler_badge: w.sampler_badge.downgrade(),
            cpu_big_lbl: w.cpu_big_lbl.downgrade(),
            cpu_temp_badge: w.cpu_temp_badge.downgrade(),
            cpu_freq_badge: w.cpu_freq_badge.downgrade(),
            cpu_cores_badge: w.cpu_cores_badge.downgrade(),
            cpu_spark: w.cpu_spark.downgrade(),
            gpu_name_lbl: w.gpu_name_lbl.downgrade(),
            gpu_big_lbl: w.gpu_big_lbl.downgrade(),
            vram_title: w.vram_title.downgrade(),
            vram_val_lbl: w.vram_val_lbl.downgrade(),
            vram_bar: w.vram_bar.downgrade(),
            gpu_clock_badge: w.gpu_clock_badge.downgrade(),
            gpu_watts_badge: w.gpu_watts_badge.downgrade(),
            gpu_temps_badge: w.gpu_temps_badge.downgrade(),
            gpu_fan_badge: w.gpu_fan_badge.downgrade(),
            gpu_spark: w.gpu_spark.downgrade(),
            ram_val_lbl: w.ram_val_lbl.downgrade(),
            ram_bar: w.ram_bar.downgrade(),
        }
    }

    fn upgrade(&self) -> Option<CockpitWidgetRefs> {
        Some(CockpitWidgetRefs {
            sampler_badge: self.sampler_badge.upgrade()?,
            cpu_big_lbl: self.cpu_big_lbl.upgrade()?,
            cpu_temp_badge: self.cpu_temp_badge.upgrade()?,
            cpu_freq_badge: self.cpu_freq_badge.upgrade()?,
            cpu_cores_badge: self.cpu_cores_badge.upgrade()?,
            cpu_spark: self.cpu_spark.upgrade()?,
            gpu_name_lbl: self.gpu_name_lbl.upgrade()?,
            gpu_big_lbl: self.gpu_big_lbl.upgrade()?,
            vram_title: self.vram_title.upgrade()?,
            vram_val_lbl: self.vram_val_lbl.upgrade()?,
            vram_bar: self.vram_bar.upgrade()?,
            gpu_clock_badge: self.gpu_clock_badge.upgrade()?,
            gpu_watts_badge: self.gpu_watts_badge.upgrade()?,
            gpu_temps_badge: self.gpu_temps_badge.upgrade()?,
            gpu_fan_badge: self.gpu_fan_badge.upgrade()?,
            gpu_spark: self.gpu_spark.upgrade()?,
            ram_val_lbl: self.ram_val_lbl.upgrade()?,
            ram_bar: self.ram_bar.upgrade()?,
        })
    }
}

/// Apply one telemetry snapshot onto live cockpit widgets, clearing stale sensor readouts when
/// optional fields become absent or non-finite.
pub(super) fn apply_telemetry_snapshot(
    w: &CockpitWidgetRefs,
    cpu_hist: &RefCell<VecDeque<f32>>,
    gpu_hist: &RefCell<VecDeque<f32>>,
    snap: &SystemTelemetrySnapshot,
    loc: UiLocale,
) {
    set_badge_state(
        &w.sampler_badge,
        BadgeKind::Ok,
        tr(loc, "实时监控中", "Live Telemetry"),
    );
    push_sample(&mut cpu_hist.borrow_mut(), snap.cpu.usage_percent);
    w.cpu_big_lbl
        .set_text(&format_percent_label(snap.cpu.usage_percent));
    w.cpu_temp_badge
        .set_text(&format_temp_badge(snap.cpu.package_temp_c));
    w.cpu_freq_badge
        .set_text(&format!("{}MHz", snap.cpu.cur_freq_mhz));
    w.cpu_cores_badge
        .set_text(&format_threads_badge(snap.cpu.per_core_percent.len(), loc));
    w.cpu_spark.queue_draw();

    if let Some(gpu) = snap.primary_gpu() {
        let safe_gpu_name = sanitize_gpu_model_name(&gpu.info.model_name, GPU_NAME_MAX_CHARS);
        if !safe_gpu_name.is_empty() {
            w.gpu_name_lbl.set_text(&safe_gpu_name);
        }
        if let Some(percent) = gpu.usage_percent() {
            push_sample(&mut gpu_hist.borrow_mut(), percent);
            w.gpu_big_lbl.set_text(&format_percent_label(percent));
        } else {
            // Keep independent clock, memory and temperature sensors visible.
            gpu_hist.borrow_mut().clear();
            w.gpu_big_lbl.set_text("—");
        }
        if gpu.vram_total_bytes > 0 {
            w.vram_title
                .set_text(tr(loc, "独立显存占用：", "VRAM Usage:"));
            let (frac, text) = format_vram_ratio(gpu.vram_used_bytes, gpu.vram_total_bytes);
            w.vram_val_lbl.set_text(&text);
            w.vram_bar.set_fraction(frac);
        } else {
            w.vram_title
                .set_text(tr(loc, "显存 / 共享内存：", "Shared GPU Memory:"));
            w.vram_val_lbl.set_text("—");
            w.vram_bar.set_fraction(0.0);
        }
        w.gpu_clock_badge
            .set_text(&format!("{}MHz", gpu.act_freq_mhz));
        w.gpu_watts_badge
            .set_text(&format_power_badge(gpu.power_watts));
        w.gpu_temps_badge
            .set_text(&format_temp_badge(gpu.pkg_temp_c));
        if let Some(rpm) = gpu.fan_rpm {
            set_badge_state(
                &w.gpu_fan_badge,
                BadgeKind::Neutral,
                &format_fan_badge(rpm, loc),
            );
        } else {
            set_badge_state(&w.gpu_fan_badge, BadgeKind::Neutral, "—");
        }
        w.gpu_spark.queue_draw();
    } else {
        // Reset every GPU readout and clear history so a disappeared/unplugged GPU never leaves
        // stale metrics or an old sparkline behind. Matches `mod.rs` initial no-GPU defaults.
        let name = snap
            .gpus
            .first()
            .map(|gpu| sanitize_gpu_model_name(&gpu.info.model_name, GPU_NAME_MAX_CHARS))
            .filter(|s| !s.is_empty());
        w.gpu_name_lbl.set_text(
            name.as_deref()
                .unwrap_or_else(|| tr(loc, "显卡设备", "Graphics Processor")),
        );
        gpu_hist.borrow_mut().clear();
        w.gpu_big_lbl.set_text("—");
        w.vram_title
            .set_text(tr(loc, "显存 / 共享内存：", "GPU Memory:"));
        w.vram_val_lbl.set_text("—");
        w.vram_bar.set_fraction(0.0);
        w.gpu_clock_badge.set_text("—");
        w.gpu_watts_badge.set_text("—");
        w.gpu_temps_badge.set_text("—");
        set_badge_state(
            &w.gpu_fan_badge,
            BadgeKind::Warn,
            if snap.gpus.is_empty() {
                tr(loc, "未检测到显卡", "No GPU")
            } else if snap
                .gpus
                .iter()
                .all(|gpu| gpu.runtime_suspended == Some(true))
            {
                tr(loc, "显卡休眠中", "GPU asleep")
            } else {
                tr(loc, "暂停采样", "Sampling paused")
            },
        );
        w.gpu_spark.queue_draw();
    }

    let (ram_frac, ram_text) = format_ram_ratio(
        snap.memory.used_bytes,
        snap.memory.total_bytes,
        snap.memory.usage_percent,
    );
    w.ram_val_lbl.set_text(&ram_text);
    w.ram_bar.set_fraction(ram_frac);
}

/// Build a weak-ref-backed closure that applies incoming telemetry snapshots while widgets live.
pub(super) fn make_telemetry_applier(
    widgets: &CockpitWidgetRefs,
    cpu_hist: Rc<RefCell<VecDeque<f32>>>,
    gpu_hist: Rc<RefCell<VecDeque<f32>>>,
    loc: UiLocale,
) -> Rc<dyn Fn(&SystemTelemetrySnapshot)> {
    let weak_widgets = WeakCockpitWidgets::downgrade(widgets);
    Rc::new(move |snap: &SystemTelemetrySnapshot| {
        if let Some(w) = weak_widgets.upgrade() {
            apply_telemetry_snapshot(&w, &cpu_hist, &gpu_hist, snap, loc);
        }
    })
}
