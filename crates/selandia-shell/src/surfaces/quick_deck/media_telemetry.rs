//! MPRIS Media Controls & On-Demand CPU/GPU Cairo Waveforms Section for `Quick Control Deck`.
//!
//! ## What This Module Owns
//! - Active MPRIS player card (`mpris_card`) with track title/artist and Previous / PlayPause /
//!   Next controls.
//! - Live Hardware Telemetry footer card (`tele_card`) featuring real detected CPU/GPU/RAM metrics,
//!   bounded `VecDeque<f32>` history ring buffers, smooth theme-synced Cairo CPU/GPU sparkline
//!   waveforms (`gtk4::DrawingArea`), and a 1-click Studio jump button (`tele_studio_btn` ->
//!   `StudioTab::PerformanceGaming` / `"perf-cockpit"`).
//! - Graceful degradation when no GPU is detected (`gpu_wave` hidden, GPU label shows `--`).
//!
//! ## What This Module Does NOT Own
//! - Hardware telemetry polling (`daemon/surfaces_lifecycle.rs` + `backend/`) or MPRIS D-Bus
//!   method calls (`selandia-sys`).

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::rc::Rc;

use gtk4::prelude::*;
use selandia_design::{Rgb, tr};
use selandia_ipc::{MediaCommand, StudioTab, UiLocale};
use selandia_sys::{MprisPlaybackStatus, SystemTelemetrySnapshot};
use tokio::sync::mpsc::UnboundedSender;

use super::{build_studio_jump_button, set_accessible_tooltip};
use crate::state::{ShellModel, UiEvent};

pub(super) const MAX_WAVEFORM_SAMPLES: usize = 28;

#[derive(Clone, Copy)]
pub(super) struct WaveformPalette {
    pub cpu_stroke: Rgb,
    pub gpu_stroke: Rgb,
    pub sunken: Rgb,
    pub grid: Rgb,
}

impl WaveformPalette {
    fn from_model(model: &ShellModel) -> Self {
        Self {
            cpu_stroke: model.theme.roles.accent,
            gpu_stroke: model.theme.roles.secondary,
            sunken: model.theme.roles.surface_sunken,
            grid: model.theme.roles.hairline,
        }
    }
}

/// MPRIS media controls + live hardware telemetry with on-demand CPU & GPU Cairo waveforms.
pub(super) struct MediaTelemetrySection {
    pub mpris_card: gtk4::Box,
    mpris_title: gtk4::Label,
    mpris_artist: gtk4::Label,
    pub mpris_prev_btn: gtk4::Button,
    pub mpris_play_btn: gtk4::Button,
    pub mpris_next_btn: gtk4::Button,
    pub tele_card: gtk4::Box,
    tele_hdr: gtk4::Label,
    pub tele_studio_btn: gtk4::Button,
    tele_cpu_key: gtk4::Label,
    tele_cpu_val: gtk4::Label,
    pub cpu_wave: gtk4::DrawingArea,
    tele_gpu_key: gtk4::Label,
    tele_gpu_val: gtk4::Label,
    pub gpu_wave: gtk4::DrawingArea,
    tele_mem_key: gtk4::Label,
    tele_mem_val: gtk4::Label,
    pub cpu_history: Rc<RefCell<VecDeque<f32>>>,
    pub gpu_history: Rc<RefCell<VecDeque<f32>>>,
    palette: Rc<Cell<WaveformPalette>>,
    last_tele_sig: Cell<Option<u64>>,
}

impl MediaTelemetrySection {
    pub(super) fn build(
        model: &ShellModel,
        gap: i32,
        jump_icon: &str,
        ui_tx: &UnboundedSender<UiEvent>,
    ) -> Self {
        let loc = model.locale();

        // 1. MPRIS Media Player Card
        let mpris_card = gtk4::Box::new(gtk4::Orientation::Horizontal, gap.min(10));
        mpris_card.add_css_class("nyx-bento-card");
        let mpris_icon = gtk4::Image::from_icon_name("audio-x-generic-symbolic");
        mpris_icon.set_pixel_size(24);
        let mpris_meta_col = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
        mpris_meta_col.set_hexpand(true);
        let mpris_title = gtk4::Label::new(None);
        mpris_title.set_halign(gtk4::Align::Start);
        mpris_title.set_ellipsize(pango::EllipsizeMode::End);
        let mpris_artist = gtk4::Label::new(None);
        mpris_artist.add_css_class("nyx-caption");
        mpris_artist.set_halign(gtk4::Align::Start);
        mpris_artist.set_ellipsize(pango::EllipsizeMode::End);
        mpris_meta_col.append(&mpris_title);
        mpris_meta_col.append(&mpris_artist);

        let mpris_prev_btn = gtk4::Button::from_icon_name("media-skip-backward-symbolic");
        mpris_prev_btn.add_css_class("nyx-icon-btn");
        mpris_prev_btn.set_cursor_from_name(Some("pointer"));
        {
            let tx = ui_tx.clone();
            mpris_prev_btn.connect_clicked(move |_| {
                let _ = tx.send(UiEvent::MediaControl(MediaCommand::Previous));
            });
        }
        let mpris_play_btn = gtk4::Button::from_icon_name("media-playback-start-symbolic");
        mpris_play_btn.add_css_class("nyx-action-btn");
        mpris_play_btn.set_cursor_from_name(Some("pointer"));
        {
            let tx = ui_tx.clone();
            mpris_play_btn.connect_clicked(move |_| {
                let _ = tx.send(UiEvent::MediaControl(MediaCommand::PlayPause));
            });
        }
        let mpris_next_btn = gtk4::Button::from_icon_name("media-skip-forward-symbolic");
        mpris_next_btn.add_css_class("nyx-icon-btn");
        mpris_next_btn.set_cursor_from_name(Some("pointer"));
        {
            let tx = ui_tx.clone();
            mpris_next_btn.connect_clicked(move |_| {
                let _ = tx.send(UiEvent::MediaControl(MediaCommand::Next));
            });
        }

        mpris_card.append(&mpris_icon);
        mpris_card.append(&mpris_meta_col);
        mpris_card.append(&mpris_prev_btn);
        mpris_card.append(&mpris_play_btn);
        mpris_card.append(&mpris_next_btn);

        // 2. Live Hardware Telemetry Card + On-Demand CPU/GPU Cairo Waveforms
        let tele_card = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
        tele_card.add_css_class("nyx-preview-pane");

        let tele_hdr_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        let tele_hdr = gtk4::Label::new(Some(tr(loc, "硬件实时遥测", "Hardware Telemetry")));
        tele_hdr.add_css_class("nyx-overline");
        tele_hdr.set_halign(gtk4::Align::Start);
        tele_hdr.set_hexpand(true);

        let tele_studio_btn = build_studio_jump_button(
            jump_icon,
            StudioTab::PerformanceGaming,
            "perf-cockpit",
            ui_tx,
        );
        tele_hdr_row.append(&tele_hdr);
        tele_hdr_row.append(&tele_studio_btn);
        tele_card.append(&tele_hdr_row);

        let cpu_history = Rc::new(RefCell::new(VecDeque::with_capacity(MAX_WAVEFORM_SAMPLES)));
        let gpu_history = Rc::new(RefCell::new(VecDeque::with_capacity(MAX_WAVEFORM_SAMPLES)));
        let palette = Rc::new(Cell::new(WaveformPalette::from_model(model)));

        let cpu_wave = gtk4::DrawingArea::builder()
            .content_height(28)
            .hexpand(true)
            .build();
        {
            let hist = Rc::clone(&cpu_history);
            let pal = Rc::clone(&palette);
            cpu_wave.set_draw_func(move |_, cr, w, h| {
                let p = pal.get();
                draw_compact_waveform(
                    cr,
                    f64::from(w),
                    f64::from(h),
                    &hist.borrow(),
                    p.cpu_stroke,
                    p.sunken,
                    p.grid,
                );
            });
        }

        let gpu_wave = gtk4::DrawingArea::builder()
            .content_height(28)
            .hexpand(true)
            .build();
        {
            let hist = Rc::clone(&gpu_history);
            let pal = Rc::clone(&palette);
            gpu_wave.set_draw_func(move |_, cr, w, h| {
                let p = pal.get();
                draw_compact_waveform(
                    cr,
                    f64::from(w),
                    f64::from(h),
                    &hist.borrow(),
                    p.gpu_stroke,
                    p.sunken,
                    p.grid,
                );
            });
        }

        let tele_grid = gtk4::Grid::new();
        tele_grid.set_column_spacing(8);
        tele_grid.set_row_spacing(3);

        let (tele_cpu_key, tele_cpu_val) = build_telemetry_row("CPU");
        let (tele_gpu_key, tele_gpu_val) = build_telemetry_row("GPU");
        let (tele_mem_key, tele_mem_val) = build_telemetry_row(tr(loc, "内存", "RAM"));

        tele_grid.attach(&tele_cpu_key, 0, 0, 1, 1);
        tele_grid.attach(&tele_cpu_val, 1, 0, 1, 1);
        tele_grid.attach(&cpu_wave, 0, 1, 2, 1);
        tele_grid.attach(&tele_gpu_key, 0, 2, 1, 1);
        tele_grid.attach(&tele_gpu_val, 1, 2, 1, 1);
        tele_grid.attach(&gpu_wave, 0, 3, 2, 1);
        tele_grid.attach(&tele_mem_key, 0, 4, 1, 1);
        tele_grid.attach(&tele_mem_val, 1, 4, 1, 1);

        tele_card.append(&tele_grid);

        Self {
            mpris_card,
            mpris_title,
            mpris_artist,
            mpris_prev_btn,
            mpris_play_btn,
            mpris_next_btn,
            tele_card,
            tele_hdr,
            tele_studio_btn,
            tele_cpu_key,
            tele_cpu_val,
            cpu_wave,
            tele_gpu_key,
            tele_gpu_val,
            gpu_wave,
            tele_mem_key,
            tele_mem_val,
            cpu_history,
            gpu_history,
            palette,
            last_tele_sig: Cell::new(None),
        }
    }

    pub(super) fn sync_theme_only(&self, model: &ShellModel) {
        self.palette.set(WaveformPalette::from_model(model));
        if self.cpu_wave.is_visible() {
            self.cpu_wave.queue_draw();
        }
        if self.gpu_wave.is_visible() {
            self.gpu_wave.queue_draw();
        }
    }

    pub(super) fn sync_from_model(&self, model: &ShellModel) {
        let loc = model.locale();
        self.palette.set(WaveformPalette::from_model(model));

        set_accessible_tooltip(&self.mpris_prev_btn, tr(loc, "上一曲", "Previous Track"));
        set_accessible_tooltip(&self.mpris_play_btn, tr(loc, "播放或暂停", "Play / Pause"));
        set_accessible_tooltip(&self.mpris_next_btn, tr(loc, "下一曲", "Next Track"));

        self.tele_hdr
            .set_text(tr(loc, "硬件实时遥测", "Hardware Telemetry"));
        set_accessible_tooltip(
            &self.tele_studio_btn,
            tr(
                loc,
                "前往 Studio 处理器与显卡监控",
                "Open Studio CPU & GPU Telemetry",
            ),
        );
        self.cpu_wave.set_tooltip_text(Some(tr(
            loc,
            "CPU 实时负载波形",
            "Live CPU Utilization Waveform",
        )));
        self.gpu_wave.set_tooltip_text(Some(tr(
            loc,
            "GPU 实时负载波形",
            "Live GPU Utilization Waveform",
        )));

        // MPRIS card
        let has_track = model.mpris.is_some();
        self.mpris_prev_btn.set_sensitive(has_track);
        self.mpris_play_btn.set_sensitive(has_track);
        self.mpris_next_btn.set_sensitive(has_track);
        if let Some(ref track) = model.mpris {
            self.mpris_title.set_text(if track.title.is_empty() {
                &track.player_identity
            } else {
                &track.title
            });
            self.mpris_artist.set_text(if track.artist.is_empty() {
                &track.player_identity
            } else {
                &track.artist
            });
            self.mpris_play_btn
                .set_icon_name(if track.status == MprisPlaybackStatus::Playing {
                    "media-playback-pause-symbolic"
                } else {
                    "media-playback-start-symbolic"
                });
        } else {
            self.mpris_title
                .set_text(tr(loc, "暂无活跃媒体播放", "No Active Media"));
            self.mpris_artist
                .set_text(tr(loc, "启动播放器以控制媒体", "Start a player to control media"));
            self.mpris_play_btn
                .set_icon_name("media-playback-start-symbolic");
        }

        // Hardware Telemetry 2-column grid + on-demand Cairo waveform append
        self.tele_cpu_key.set_text("CPU");
        self.tele_mem_key.set_text(tr(loc, "内存", "RAM"));
        if let Some(ref tele) = model.telemetry {
            let cpu_temp = tele
                .cpu
                .package_temp_c
                .map(|t| format!("{t:.0}°C"))
                .unwrap_or_else(|| "--°C".into());
            let cpu_val = format!(
                "{:>3.0}% · {} · {}MHz",
                tele.cpu.usage_percent, cpu_temp, tele.cpu.cur_freq_mhz
            );
            self.tele_cpu_val.set_text(&cpu_val);
            self.tele_cpu_val.set_tooltip_text(Some(&cpu_val));

            let has_gpu = if let Some(gpu) = tele.primary_gpu() {
                let model_clean = gpu.info.model_name.trim();
                let gpu_key = if model_clean.is_empty() {
                    "GPU".to_string()
                } else {
                    format!("GPU {model_clean}")
                };
                self.tele_gpu_key.set_text(&gpu_key);
                self.tele_gpu_key.set_tooltip_text(Some(&gpu_key));

                let vram_used_gib = (gpu.vram_used_bytes as f64) / (1024.0 * 1024.0 * 1024.0);
                let vram_tot_gib = (gpu.vram_total_bytes as f64) / (1024.0 * 1024.0 * 1024.0);
                let watts = gpu
                    .power_watts
                    .map(|w| format!("{w:.0}W"))
                    .unwrap_or_else(|| "--W".into());
                let gtemp = gpu
                    .pkg_temp_c
                    .map(|t| format!("{t:.0}°C"))
                    .unwrap_or_else(|| "--°C".into());
                let gpu_val = match loc {
                    UiLocale::ZhCn => format!(
                        "{:>3.0}% · 显存 {:.1}GiB / {:.1}GiB · {} · {}",
                        gpu.busy_percent, vram_used_gib, vram_tot_gib, watts, gtemp
                    ),
                    UiLocale::EnUs => format!(
                        "{:>3.0}% · VRAM {:.1}GiB / {:.1}GiB · {} · {}",
                        gpu.busy_percent, vram_used_gib, vram_tot_gib, watts, gtemp
                    ),
                };
                let gpu_full = format!("{gpu_key}: {gpu_val}");
                self.tele_gpu_val.set_text(&gpu_val);
                self.tele_gpu_val.set_tooltip_text(Some(&gpu_full));
                true
            } else {
                self.tele_gpu_key.set_text("GPU");
                self.tele_gpu_val.set_text("--");
                let tip = tr(loc, "未检测到显卡设备", "No GPU detected");
                self.tele_gpu_key.set_tooltip_text(Some(tip));
                self.tele_gpu_val.set_tooltip_text(Some(tip));
                false
            };
            self.gpu_wave.set_visible(has_gpu);

            let ram_used_gib = (tele.memory.used_bytes as f64) / (1024.0 * 1024.0 * 1024.0);
            let ram_tot_gib = (tele.memory.total_bytes as f64) / (1024.0 * 1024.0 * 1024.0);
            let mem_val = format!(
                "{:>3.0}% · {:.1}GiB / {:.1}GiB",
                tele.memory.usage_percent, ram_used_gib, ram_tot_gib
            );
            self.tele_mem_val.set_text(&mem_val);
            self.tele_mem_val.set_tooltip_text(Some(&mem_val));

            let sig = compute_telemetry_sample_signature(tele);
            if self.last_tele_sig.get() != Some(sig) {
                self.last_tele_sig.set(Some(sig));
                push_waveform_sample(&mut self.cpu_history.borrow_mut(), tele.cpu.usage_percent);
                if let Some(gpu) = tele.primary_gpu() {
                    push_waveform_sample(&mut self.gpu_history.borrow_mut(), gpu.busy_percent);
                }
            }
            if self.cpu_wave.is_mapped() {
                self.cpu_wave.queue_draw();
            }
            if self.gpu_wave.is_mapped() {
                self.gpu_wave.queue_draw();
            }
        } else {
            self.tele_cpu_val.set_text("--");
            self.tele_cpu_val.set_tooltip_text(None);
            self.tele_gpu_key.set_text("GPU");
            self.tele_gpu_key.set_tooltip_text(None);
            self.tele_gpu_val.set_text("--");
            self.tele_gpu_val.set_tooltip_text(None);
            self.tele_mem_val.set_text("--");
            self.tele_mem_val.set_tooltip_text(None);
            self.gpu_wave.set_visible(false);
        }
    }
}

pub(super) fn push_waveform_sample(buf: &mut VecDeque<f32>, val: f32) {
    if buf.len() >= MAX_WAVEFORM_SAMPLES {
        buf.pop_front();
    }
    let clean = if val.is_finite() {
        val.clamp(0.0, 100.0)
    } else {
        0.0
    };
    buf.push_back(clean);
}

pub(super) fn compute_telemetry_sample_signature(tele: &SystemTelemetrySnapshot) -> u64 {
    // Quantize floating-point metrics to 0.1% / 0.1°C / 0.1W so sub-pixel sensor jitter does not
    // force spurious waveform pushes every 1.5s.
    let q10 = |v: f32| -> i32 {
        if v.is_finite() {
            (v * 10.0).round() as i32
        } else {
            i32::MIN
        }
    };
    let mut h = DefaultHasher::new();
    q10(tele.cpu.usage_percent).hash(&mut h);
    tele.cpu.cur_freq_mhz.hash(&mut h);
    tele.cpu.package_temp_c.map(q10).hash(&mut h);
    tele.memory.used_bytes.hash(&mut h);
    if let Some(gpu) = tele.primary_gpu() {
        q10(gpu.busy_percent).hash(&mut h);
        gpu.vram_used_bytes.hash(&mut h);
        gpu.cur_freq_mhz.hash(&mut h);
        gpu.power_watts.map(q10).hash(&mut h);
    }
    h.finish()
}

pub(super) fn draw_compact_waveform(
    cr: &cairo::Context,
    w: f64,
    h: f64,
    samples: &VecDeque<f32>,
    stroke_rgb: Rgb,
    sunken_rgb: Rgb,
    grid_rgb: Rgb,
) {
    if w <= 1.0 || h <= 1.0 {
        return;
    }

    // Sunken rounded pill backdrop
    let rad = 6.0_f64.min(w * 0.5).min(h * 0.5);
    cr.new_sub_path();
    cr.arc(w - rad, rad, rad, -std::f64::consts::FRAC_PI_2, 0.0);
    cr.arc(w - rad, h - rad, rad, 0.0, std::f64::consts::FRAC_PI_2);
    cr.arc(rad, h - rad, rad, std::f64::consts::FRAC_PI_2, std::f64::consts::PI);
    cr.arc(rad, rad, rad, std::f64::consts::PI, 1.5 * std::f64::consts::PI);
    cr.close_path();
    let _ = cr.save();
    cr.clip_preserve();
    // Adaptive translucent well matching light/dark glass aesthetics instead of heavy fixed 0.88 slab.
    let well_alpha = if sunken_rgb.relative_luminance() > 0.4 {
        0.62
    } else {
        0.74
    };
    cr.set_source_rgba(
        f64::from(sunken_rgb.r) / 255.0,
        f64::from(sunken_rgb.g) / 255.0,
        f64::from(sunken_rgb.b) / 255.0,
        well_alpha,
    );
    let _ = cr.fill();

    // Subtle 25% / 50% / 75% oscilloscope reference guides
    cr.set_source_rgba(
        f64::from(grid_rgb.r) / 255.0,
        f64::from(grid_rgb.g) / 255.0,
        f64::from(grid_rgb.b) / 255.0,
        0.22,
    );
    cr.set_line_width(0.8);
    cr.set_dash(&[2.5, 3.5], 0.0);
    for frac in [0.25, 0.5, 0.75] {
        let gy = (h * frac).round() + 0.5;
        cr.move_to(0.0, gy);
        cr.line_to(w, gy);
        let _ = cr.stroke();
    }
    cr.set_dash(&[], 0.0);

    if samples.is_empty() {
        let _ = cr.restore();
        return;
    }

    let sr = f64::from(stroke_rgb.r) / 255.0;
    let sg = f64::from(stroke_rgb.g) / 255.0;
    let sb = f64::from(stroke_rgb.b) / 255.0;
    let pad_top = 3.0;
    let pad_bot = 3.0;
    let usable_h = (h - pad_top - pad_bot).max(4.0);

    if samples.len() == 1 {
        let norm = (f64::from(samples[0]) / 100.0).clamp(0.04, 1.0);
        let y = pad_top + usable_h * (1.0 - norm);
        cr.set_source_rgba(sr, sg, sb, 0.24);
        cr.rectangle(0.0, y, w, h - y);
        let _ = cr.fill();

        cr.set_source_rgba(sr, sg, sb, 0.92);
        cr.set_line_width(1.6);
        cr.move_to(0.0, y);
        cr.line_to(w, y);
        let _ = cr.stroke();
        let _ = cr.restore();
        return;
    }

    let step_x = w / ((samples.len() - 1) as f64);
    let pts: Vec<(f64, f64)> = samples
        .iter()
        .enumerate()
        .map(|(i, &v)| {
            let x = (i as f64) * step_x;
            let norm = (f64::from(v) / 100.0).clamp(0.03, 1.0);
            let y = pad_top + usable_h * (1.0 - norm);
            (x, y)
        })
        .collect();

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
            let cp1y = (p1.1 + (p2.1 - p0.1) / 6.0).clamp(1.5, h - 1.5);
            let cp2x = p2.0 - (p3.0 - p1.0) / 6.0;
            let cp2y = (p2.1 - (p3.1 - p1.1) / 6.0).clamp(1.5, h - 1.5);
            ctx.curve_to(cp1x, cp1y, cp2x, cp2y, p2.0, p2.1);
        }
    };

    let grad = cairo::LinearGradient::new(0.0, 0.0, 0.0, h);
    grad.add_color_stop_rgba(0.0, sr, sg, sb, 0.38);
    grad.add_color_stop_rgba(0.75, sr, sg, sb, 0.10);
    grad.add_color_stop_rgba(1.0, sr, sg, sb, 0.02);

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
    cr.set_line_width(1.75);
    cr.set_line_cap(cairo::LineCap::Round);
    cr.set_line_join(cairo::LineJoin::Round);
    let _ = cr.stroke();

    if let Some(&(lx, ly)) = pts.last() {
        let dot_x = (lx - 2.5).max(2.5);
        // Translucent luminous halo behind live sample dot
        cr.set_source_rgba(sr, sg, sb, 0.28);
        cr.arc(dot_x, ly, 4.4, 0.0, std::f64::consts::TAU);
        let _ = cr.fill();
        cr.set_source_rgba(sr, sg, sb, 1.0);
        cr.arc(dot_x, ly, 2.1, 0.0, std::f64::consts::TAU);
        let _ = cr.fill();
    }

    // Subtle inset specular rim around the oscilloscope well
    cr.new_sub_path();
    cr.arc(w - rad, rad, (rad - 0.5).max(0.5), -std::f64::consts::FRAC_PI_2, 0.0);
    cr.arc(w - rad, h - rad, (rad - 0.5).max(0.5), 0.0, std::f64::consts::FRAC_PI_2);
    cr.arc(rad, h - rad, (rad - 0.5).max(0.5), std::f64::consts::FRAC_PI_2, std::f64::consts::PI);
    cr.arc(rad, rad, (rad - 0.5).max(0.5), std::f64::consts::PI, 1.5 * std::f64::consts::PI);
    cr.close_path();
    cr.set_source_rgba(
        f64::from(grid_rgb.r) / 255.0,
        f64::from(grid_rgb.g) / 255.0,
        f64::from(grid_rgb.b) / 255.0,
        0.24,
    );
    cr.set_line_width(1.0);
    let _ = cr.stroke();

    let _ = cr.restore();
}

fn build_telemetry_row(key: &str) -> (gtk4::Label, gtk4::Label) {
    let k = gtk4::Label::new(Some(key));
    k.add_css_class("nyx-telemetry-value");
    k.add_css_class("nyx-caption");
    k.set_halign(gtk4::Align::Start);
    k.set_xalign(0.0);
    k.set_ellipsize(pango::EllipsizeMode::End);
    k.set_max_width_chars(18);

    let v = gtk4::Label::new(Some("--"));
    v.add_css_class("nyx-telemetry-value");
    v.add_css_class("nyx-caption");
    v.set_halign(gtk4::Align::Start);
    v.set_xalign(0.0);
    v.set_hexpand(true);
    v.set_ellipsize(pango::EllipsizeMode::End);
    (k, v)
}
