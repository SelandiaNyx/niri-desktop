//! Compact theme-synced Cairo oscilloscope waveform renderer and jitter-quantized telemetry
//! history helpers for `Quick Control Deck`.
//!
//! ## What This Module Owns
//! - `MAX_WAVEFORM_SAMPLES` bounded ring buffer cap.
//! - `WaveformPalette` extracted from `ShellModel.theme.roles`.
//! - `push_waveform_sample`: finite-checked clamping into `[0.0, 100.0]`.
//! - `compute_telemetry_sample_signature`: 0.1-unit quantization so sub-pixel sensor jitter does
//!   not trigger spurious redraws every telemetry tick.
//! - `draw_compact_waveform`: smooth Catmull-Rom-style Cairo curve with translucent gradient fill,
//!   reference grid lines, luminous live dot, and specular rim.

use std::collections::VecDeque;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};

use niridesk_design::Rgb;
use niridesk_sys::SystemTelemetrySnapshot;

use crate::state::ShellModel;

pub(in crate::surfaces::quick_deck) const MAX_WAVEFORM_SAMPLES: usize = 28;

#[derive(Clone, Copy)]
pub(in crate::surfaces::quick_deck) struct WaveformPalette {
    pub cpu_stroke: Rgb,
    pub gpu_stroke: Rgb,
    pub sunken: Rgb,
    pub grid: Rgb,
}

impl WaveformPalette {
    pub(super) fn from_model(model: &ShellModel) -> Self {
        Self {
            cpu_stroke: model.theme.roles.accent,
            gpu_stroke: model.theme.roles.secondary,
            sunken: model.theme.roles.surface_sunken,
            grid: model.theme.roles.hairline,
        }
    }
}

pub(in crate::surfaces::quick_deck) fn push_waveform_sample(buf: &mut VecDeque<f32>, val: f32) {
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

pub(in crate::surfaces::quick_deck) fn compute_telemetry_sample_signature(
    tele: &SystemTelemetrySnapshot,
) -> u64 {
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
        gpu.usage_percent().map(q10).hash(&mut h);
        gpu.vram_used_bytes.hash(&mut h);
        gpu.cur_freq_mhz.hash(&mut h);
        gpu.power_watts.map(q10).hash(&mut h);
    }
    h.finish()
}

/// Clamp a Cairo Bezier control-point Y coordinate inside `[1.5, h - 1.5]` when `h >= 3.0`,
/// collapsing safely to `h * 0.5` for thin heights (`0 < h < 3.0`) and `0.0` for non-positive
/// or non-finite inputs so `.clamp(min, max)` can never panic on `min > max` or `NaN`.
pub(in crate::surfaces::quick_deck) fn clamp_curve_control_y(raw_y: f64, h: f64) -> f64 {
    let y_min = if h.is_finite() && h > 0.0 {
        1.5_f64.min(h * 0.5)
    } else {
        0.0
    };
    let y_max = if h.is_finite() {
        (h - 1.5).max(y_min)
    } else {
        y_min
    };
    if raw_y.is_finite() {
        raw_y.clamp(y_min, y_max)
    } else {
        y_min
    }
}

pub(in crate::surfaces::quick_deck) fn draw_compact_waveform(
    cr: &cairo::Context,
    w: f64,
    h: f64,
    samples: &VecDeque<f32>,
    stroke_rgb: Rgb,
    sunken_rgb: Rgb,
    grid_rgb: Rgb,
) {
    if !w.is_finite() || !h.is_finite() || w <= 1.0 || h <= 1.0 {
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
        let s0 = if samples[0].is_finite() { samples[0] } else { 0.0 };
        let norm = (f64::from(s0) / 100.0).clamp(0.04, 1.0);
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
            let sv = if v.is_finite() { v } else { 0.0 };
            let norm = (f64::from(sv) / 100.0).clamp(0.03, 1.0);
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
            let cp1y = clamp_curve_control_y(p1.1 + (p2.1 - p0.1) / 6.0, h);
            let cp2x = p2.0 - (p3.0 - p1.0) / 6.0;
            let cp2y = clamp_curve_control_y(p2.1 - (p3.1 - p1.1) / 6.0, h);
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
