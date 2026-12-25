//! Catmull-Rom smooth sparkline ring-buffer and Cairo renderer for `"perf-cockpit"`.
//!
//! - **What this file owns**:
//!   Fixed-length ring-buffer updates ([`push_sample`]) and smooth Catmull-Rom spline rendering with
//!   gradient fill, gridlines, and trailing sample dot ([`draw_smooth_sparkline`]).
//! - **Explicitly does NOT touch**: GTK widgets, timers, theme state locking, or hardware probes.
//! - **Fault-isolation & safety boundaries**: Guards against non-finite samples, degenerate canvas
//!   sizes (`<= 0` or `h < 4.0` where naive `clamp(2.0, h - 2.0)` would panic), and zero `unsafe`.

use std::collections::VecDeque;

use niridesk_design::Rgb;

use super::format::clamp_percent_f32;

/// Number of telemetry points retained per sparkline history buffer.
pub(super) const SPARKLINE_LEN: usize = 48;

/// Append one clamped utilization sample (`[0.0, 100.0]`, non-finite mapped to `0.0`).
pub(super) fn push_sample(buf: &mut VecDeque<f32>, val: f32) {
    if buf.len() >= SPARKLINE_LEN {
        buf.pop_front();
    }
    buf.push_back(clamp_percent_f32(val));
}

/// Draw a smooth Catmull-Rom telemetry sparkline onto a Cairo context.
///
/// Early-returns on non-finite or non-positive canvas dimensions so transient GTK layout passes
/// never issue invalid Cairo transforms or panic on inverted `clamp` bounds.
pub(super) fn draw_smooth_sparkline(
    cr: &cairo::Context,
    w: f64,
    h: f64,
    samples: &VecDeque<f32>,
    stroke_rgb: &Rgb,
    sunken_rgb: &Rgb,
) {
    if !w.is_finite() || !h.is_finite() || w <= 0.0 || h <= 0.0 {
        return;
    }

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
            let safe_v = f64::from(clamp_percent_f32(v));
            let norm = (safe_v / 100.0).clamp(0.02, 1.0);
            let y = pad_top + usable_h * (1.0 - norm);
            (x, y)
        })
        .collect();

    let sr = f64::from(stroke_rgb.r) / 255.0;
    let sg = f64::from(stroke_rgb.g) / 255.0;
    let sb = f64::from(stroke_rgb.b) / 255.0;
    // Keep min <= max even during tiny allocation passes (h < 4.0) to avoid clamp panic.
    let cp_min_y = 2.0_f64.min(h * 0.5);
    let cp_max_y = (h - 2.0).max(cp_min_y);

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
            let cp1y = (p1.1 + (p2.1 - p0.1) / 6.0).clamp(cp_min_y, cp_max_y);
            let cp2x = p2.0 - (p3.0 - p1.0) / 6.0;
            let cp2y = (p2.1 - (p3.1 - p1.1) / 6.0).clamp(cp_min_y, cp_max_y);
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
