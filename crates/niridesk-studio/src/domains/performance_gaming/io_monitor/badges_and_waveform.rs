//! Series legends, per-interface / per-disk stat badges, and dual-series Cairo throughput
//! waveform rendering for `"perf-net-disk-io"`.
//!
//! ## What This Module Owns
//! - `build_dual_legend`, `make_legend_dot`, `pick_secondary_series_color`.
//! - `render_net_badges` and `render_disk_badges` (bounded to 6 visible rows, `.nd-user-content` on
//!   dynamic device/interface names).
//! - `push_pair_sample`, `nice_throughput_ceiling`, and `draw_dual_throughput_waveform`.

use std::collections::VecDeque;

use gtk4::prelude::*;
use niridesk_design::{Rgb, SemanticRoles, tr};
use niridesk_ipc::UiLocale;
use niridesk_sys::{DiskIoRate, NetInterfaceIoRate};

use super::formatters::{
    format_disk_metrics, format_nic_kind_label, format_nic_metrics, format_rate_compact,
};
use crate::domains::{DomainCoordinator, clear_box_children, configure_ellipsize};
use crate::i18n_helpers::format_bytes_compact;
use crate::runtime::StudioRuntime;

pub(super) const WAVEFORM_LEN: usize = 48;

pub(super) fn build_dual_legend(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    label_a: &str,
    label_b: &str,
) -> gtk4::Box {
    let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);

    let dot_a = make_legend_dot(runtime, coord, true);
    let lbl_a = gtk4::Label::new(Some(label_a));
    lbl_a.add_css_class("nd-caption");

    let dot_b = make_legend_dot(runtime, coord, false);
    let lbl_b = gtk4::Label::new(Some(label_b));
    lbl_b.add_css_class("nd-caption");

    row.append(&dot_a);
    row.append(&lbl_a);
    row.append(&dot_b);
    row.append(&lbl_b);
    row
}

fn make_legend_dot(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    is_primary: bool,
) -> gtk4::DrawingArea {
    let dot = gtk4::DrawingArea::builder()
        .content_width(10)
        .content_height(10)
        .valign(gtk4::Align::Center)
        .build();
    let rt_c = runtime.clone();
    dot.set_draw_func(move |_area, cr, w, h| {
        let cfg = rt_c.theme_state.borrow();
        let roles = &cfg.resolved.roles;
        let rgb = if is_primary {
            roles.accent
        } else {
            pick_secondary_series_color(roles)
        };
        cr.set_source_rgba(
            f64::from(rgb.r) / 255.0,
            f64::from(rgb.g) / 255.0,
            f64::from(rgb.b) / 255.0,
            1.0,
        );
        let r = (f64::from(w.min(h)) * 0.42).max(2.0);
        cr.arc(f64::from(w) / 2.0, f64::from(h) / 2.0, r, 0.0, std::f64::consts::TAU);
        let _ = cr.fill();
    });
    let dot_w = dot.downgrade();
    coord.on_theme_changed(move |_| {
        if let Some(d) = dot_w.upgrade() {
            d.queue_draw();
        }
    });
    dot
}

pub(super) fn pick_secondary_series_color(roles: &SemanticRoles) -> Rgb {
    let dr = (i32::from(roles.accent.r) - i32::from(roles.secondary.r)).abs();
    let dg = (i32::from(roles.accent.g) - i32::from(roles.secondary.g)).abs();
    let db = (i32::from(roles.accent.b) - i32::from(roles.secondary.b)).abs();
    if dr + dg + db < 65 {
        roles.warning
    } else {
        roles.secondary
    }
}

pub(super) fn render_net_badges(
    container: &gtk4::Box,
    interfaces: &[NetInterfaceIoRate],
    loc: UiLocale,
) {
    clear_box_children(container);
    if interfaces.is_empty() {
        let empty = gtk4::Label::new(Some(tr(
            loc,
            "未检测到活跃的物理、无线或 VPN 网络接口。",
            "No active Ethernet, Wi-Fi, or VPN interfaces detected.",
        )));
        empty.add_css_class("nd-caption");
        empty.set_halign(gtk4::Align::Start);
        container.append(&empty);
        return;
    }

    const MAX_NICS: usize = 6;
    for nic in interfaces.iter().take(MAX_NICS) {
        let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        let name_badge = gtk4::Label::new(Some(&nic.interface));
        name_badge.add_css_class("nd-badge");
        name_badge.add_css_class("nd-user-content");
        name_badge.add_css_class("nd-tabular");
        if nic.is_up {
            name_badge.add_css_class("nd-badge-accent");
        }

        let kind_badge = gtk4::Label::new(Some(format_nic_kind_label(nic.kind, loc)));
        kind_badge.add_css_class("nd-badge");

        let stat_lbl = gtk4::Label::new(Some(&format_nic_metrics(nic, loc)));
        stat_lbl.add_css_class("nd-caption");
        stat_lbl.add_css_class("nd-tabular");
        stat_lbl.set_halign(gtk4::Align::End);
        stat_lbl.set_hexpand(true);
        configure_ellipsize(&stat_lbl, 38);

        row.append(&name_badge);
        row.append(&kind_badge);
        row.append(&stat_lbl);
        container.append(&row);
    }
    if interfaces.len() > MAX_NICS {
        let extra = interfaces.len() - MAX_NICS;
        let more = gtk4::Label::new(Some(&match loc {
            UiLocale::ZhCn => format!("另有 {extra} 个网络接口未展开。"),
            UiLocale::EnUs => format!("+{extra} more interface(s) not shown."),
        }));
        more.add_css_class("nd-caption");
        more.set_halign(gtk4::Align::Start);
        container.append(&more);
    }
}

pub(super) fn render_disk_badges(container: &gtk4::Box, disks: &[DiskIoRate], loc: UiLocale) {
    clear_box_children(container);
    if disks.is_empty() {
        let empty = gtk4::Label::new(Some(tr(
            loc,
            "未从 /sys/block 探测到物理块设备。",
            "No physical block drives discovered under /sys/block.",
        )));
        empty.add_css_class("nd-caption");
        empty.set_halign(gtk4::Align::Start);
        container.append(&empty);
        return;
    }

    const MAX_DISKS: usize = 6;
    for disk in disks.iter().take(MAX_DISKS) {
        let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);

        let dev_badge = gtk4::Label::new(Some(&disk.device));
        dev_badge.add_css_class("nd-badge");
        dev_badge.add_css_class("nd-badge-ok");
        dev_badge.add_css_class("nd-user-content");
        dev_badge.add_css_class("nd-tabular");

        if let Some(ref model) = disk.model
            && !model.is_empty()
        {
            let m_lbl = gtk4::Label::new(Some(model));
            m_lbl.add_css_class("nd-caption");
            m_lbl.add_css_class("nd-user-content");
            configure_ellipsize(&m_lbl, 18);
            row.set_tooltip_text(Some(&format!(
                "{model} ({})",
                format_bytes_compact(disk.size_bytes)
            )));
            row.append(&dev_badge);
            row.append(&m_lbl);
        } else {
            row.append(&dev_badge);
        }

        let stat_lbl = gtk4::Label::new(Some(&format_disk_metrics(disk, loc)));
        stat_lbl.add_css_class("nd-caption");
        stat_lbl.add_css_class("nd-tabular");
        stat_lbl.set_halign(gtk4::Align::End);
        stat_lbl.set_hexpand(true);
        configure_ellipsize(&stat_lbl, 38);

        row.append(&stat_lbl);
        container.append(&row);
    }
    if disks.len() > MAX_DISKS {
        let extra = disks.len() - MAX_DISKS;
        let more = gtk4::Label::new(Some(&match loc {
            UiLocale::ZhCn => format!("另有 {extra} 块物理磁盘未展开。"),
            UiLocale::EnUs => format!("+{extra} more drive(s) not shown."),
        }));
        more.add_css_class("nd-caption");
        more.set_halign(gtk4::Align::Start);
        container.append(&more);
    }
}

pub(super) fn push_pair_sample(buf: &mut VecDeque<(f64, f64)>, a: f64, b: f64) {
    if buf.len() >= WAVEFORM_LEN {
        buf.pop_front();
    }
    let clean_a = if a.is_finite() && a > 0.0 { a } else { 0.0 };
    let clean_b = if b.is_finite() && b > 0.0 { b } else { 0.0 };
    buf.push_back((clean_a, clean_b));
}

fn nice_throughput_ceiling(samples: &VecDeque<(f64, f64)>, min_floor_bps: f64) -> f64 {
    let peak = samples
        .iter()
        .flat_map(|&(a, b)| [a, b])
        .fold(0.0_f64, f64::max);
    let target = (peak * 1.15).max(min_floor_bps);
    if !target.is_finite() {
        return if min_floor_bps.is_finite() {
            min_floor_bps.max(64_000.0)
        } else {
            64_000.0
        };
    }
    const STEPS: &[f64] = &[
        64_000.0,
        256_000.0,
        1_000_000.0,
        5_000_000.0,
        10_000_000.0,
        50_000_000.0,
        100_000_000.0,
        250_000_000.0,
        500_000_000.0,
        1_000_000_000.0,
        2_500_000_000.0,
        5_000_000_000.0,
        10_000_000_000.0,
    ];
    for &step in STEPS {
        if target <= step {
            return step;
        }
    }
    target.ceil()
}

pub(super) struct WaveformPalette<'a> {
    pub primary: &'a Rgb,
    pub secondary: &'a Rgb,
    pub sunken: &'a Rgb,
    pub ink_muted: &'a Rgb,
}

struct SeriesStyle<'a> {
    rgb: &'a Rgb,
    fill_top_alpha: f64,
    stroke_width: f64,
}

pub(super) fn draw_dual_throughput_waveform(
    cr: &cairo::Context,
    w: f64,
    h: f64,
    samples: &VecDeque<(f64, f64)>,
    min_floor_bps: f64,
    palette: &WaveformPalette<'_>,
) {
    if !w.is_finite() || !h.is_finite() || w <= 0.0 || h <= 0.0 {
        return;
    }
    cr.set_source_rgba(
        f64::from(palette.sunken.r) / 255.0,
        f64::from(palette.sunken.g) / 255.0,
        f64::from(palette.sunken.b) / 255.0,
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

    let max_bps = nice_throughput_ceiling(samples, min_floor_bps);

    // Draw dynamic scale peak label in top-right corner
    let peak_txt = format_rate_compact(max_bps);
    cr.select_font_face(
        "monospace",
        cairo::FontSlant::Normal,
        cairo::FontWeight::Bold,
    );
    cr.set_font_size(10.0);
    if let Ok(ext) = cr.text_extents(&peak_txt) {
        cr.set_source_rgba(
            f64::from(palette.ink_muted.r) / 255.0,
            f64::from(palette.ink_muted.g) / 255.0,
            f64::from(palette.ink_muted.b) / 255.0,
            0.80,
        );
        cr.move_to((w - ext.width() - 6.0).max(4.0), 13.0);
        let _ = cr.show_text(&peak_txt);
    }

    if samples.len() < 2 {
        return;
    }

    let series_b: Vec<f64> = samples.iter().map(|&(_, b)| b).collect();
    let series_a: Vec<f64> = samples.iter().map(|&(a, _)| a).collect();

    draw_single_series(
        cr,
        w,
        h,
        &series_b,
        max_bps,
        &SeriesStyle {
            rgb: palette.secondary,
            fill_top_alpha: 0.24,
            stroke_width: 1.7,
        },
    );
    draw_single_series(
        cr,
        w,
        h,
        &series_a,
        max_bps,
        &SeriesStyle {
            rgb: palette.primary,
            fill_top_alpha: 0.34,
            stroke_width: 2.0,
        },
    );
}

fn draw_single_series(
    cr: &cairo::Context,
    w: f64,
    h: f64,
    values: &[f64],
    max_bps: f64,
    style: &SeriesStyle<'_>,
) {
    if values.len() < 2 || !max_bps.is_finite() || max_bps <= 0.0 {
        return;
    }
    let pad_top = 8.0;
    let pad_bot = 4.0;
    let usable_h = (h - pad_top - pad_bot).max(10.0);
    let step_x = w / ((values.len() - 1) as f64);

    let pts: Vec<(f64, f64)> = values
        .iter()
        .enumerate()
        .map(|(i, &v)| {
            let x = (i as f64) * step_x;
            let norm = if v.is_finite() {
                (v / max_bps).clamp(0.015, 1.0)
            } else {
                0.015
            };
            let y = pad_top + usable_h * (1.0 - norm);
            (x, y)
        })
        .collect();

    let sr = f64::from(style.rgb.r) / 255.0;
    let sg = f64::from(style.rgb.g) / 255.0;
    let sb = f64::from(style.rgb.b) / 255.0;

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
    grad.add_color_stop_rgba(0.0, sr, sg, sb, style.fill_top_alpha);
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
    cr.set_source_rgba(sr, sg, sb, 0.95);
    cr.set_line_width(style.stroke_width);
    let _ = cr.stroke();

    if let Some(&(lx, ly)) = pts.last() {
        cr.arc((lx - 2.0).max(2.0), ly, 2.8, 0.0, std::f64::consts::TAU);
        cr.set_source_rgba(sr, sg, sb, 1.0);
        let _ = cr.fill();
    }
}
