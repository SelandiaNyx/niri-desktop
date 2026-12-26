//! Cairo multi-monitor topology renderer and 4px integer-grid drag snapping helper.
//!
//! - **Owns**: `snap_drag_coordinate` and `draw_monitors_canvas`.
//! - **Does NOT own**: Widget lifecycle (`card_ui.rs`), signal wiring (`card_wire.rs`), or IPC.

use super::model::EditableMonitor;

pub(super) fn snap_drag_coordinate(start: i32, delta_px: f64, scale_f: f64) -> i32 {
    if !delta_px.is_finite() || !scale_f.is_finite() || scale_f <= 0.0001 {
        return start;
    }
    let q = (f64::from(start) + delta_px / scale_f) / 4.0;
    let clamped = q
        .round()
        .clamp(f64::from(i32::MIN / 4), f64::from(i32::MAX / 4)) as i32;
    clamped.saturating_mul(4)
}

pub(super) fn draw_monitors_canvas(
    cr: &cairo::Context,
    w: f64,
    h: f64,
    monitors: &[EditableMonitor],
    selected_idx: usize,
    theme: &niridesk_design::ResolvedTheme,
) -> (f64, f64, f64) {
    if !w.is_finite() || !h.is_finite() || w <= 0.0 || h <= 0.0 {
        return (0.05, 40.0, 20.0);
    }
    let r = &theme.roles;
    let dark = theme.mode.is_dark();

    cr.set_source_rgba(
        f64::from(r.surface_sunken.r) / 255.0,
        f64::from(r.surface_sunken.g) / 255.0,
        f64::from(r.surface_sunken.b) / 255.0,
        1.0,
    );
    cr.rectangle(0.0, 0.0, w, h);
    let _ = cr.fill();

    cr.set_source_rgba(0.45, 0.58, 0.68, if dark { 0.11 } else { 0.14 });
    cr.set_line_width(1.0);
    let mut gx = 24.0;
    while gx < w {
        cr.move_to(gx, 0.0);
        cr.line_to(gx, h);
        gx += 24.0;
    }
    let mut gy = 24.0;
    while gy < h {
        cr.move_to(0.0, gy);
        cr.line_to(w, gy);
        gy += 24.0;
    }
    let _ = cr.stroke();

    if monitors.is_empty() {
        return (0.05, 40.0, 20.0);
    }

    let mut min_x = i32::MAX;
    let mut min_y = i32::MAX;
    let mut max_x = i32::MIN;
    let mut max_y = i32::MIN;

    for m in monitors {
        let (lw, lh) = m.logical_size();
        min_x = min_x.min(m.pos_x);
        min_y = min_y.min(m.pos_y);
        max_x = max_x.max(m.pos_x.saturating_add(i32::try_from(lw).unwrap_or(i32::MAX)));
        max_y = max_y.max(m.pos_y.saturating_add(i32::try_from(lh).unwrap_or(i32::MAX)));
    }

    let span_w = f64::from(max_x.saturating_sub(min_x).max(1280));
    let span_h = f64::from(max_y.saturating_sub(min_y).max(720));
    let scale_f = ((w - 80.0) / span_w)
        .min((h - 30.0) / span_h)
        .clamp(0.02, 0.16);
    let origin_x = (w - span_w * scale_f) * 0.5 - f64::from(min_x) * scale_f;
    let origin_y = (h - span_h * scale_f) * 0.5 - f64::from(min_y) * scale_f;

    let bezel_r = f64::from(theme.geometry.card_radius_px.max(6));
    let rounded_monitor_path = |cr: &cairo::Context, x: f64, y: f64, width: f64, height: f64, rad: f64| {
        let rr = rad.min(width * 0.25).min(height * 0.25).max(2.0);
        cr.new_sub_path();
        cr.arc(x + width - rr, y + rr, rr, -std::f64::consts::FRAC_PI_2, 0.0);
        cr.arc(x + width - rr, y + height - rr, rr, 0.0, std::f64::consts::FRAC_PI_2);
        cr.arc(x + rr, y + height - rr, rr, std::f64::consts::FRAC_PI_2, std::f64::consts::PI);
        cr.arc(x + rr, y + rr, rr, std::f64::consts::PI, 3.0 * std::f64::consts::FRAC_PI_2);
        cr.close_path();
    };

    if let Some(sel_m) = monitors.get(selected_idx) {
        let (slw, slh) = sel_m.logical_size();
        let sx = origin_x + f64::from(sel_m.pos_x) * scale_f;
        let sy = origin_y + f64::from(sel_m.pos_y) * scale_f;
        let sw = f64::from(slw) * scale_f;
        let sh = f64::from(slh) * scale_f;

        let _ = cr.save();
        cr.set_source_rgba(
            f64::from(r.accent.r) / 255.0,
            f64::from(r.accent.g) / 255.0,
            f64::from(r.accent.b) / 255.0,
            if dark { 0.22 } else { 0.26 },
        );
        cr.set_line_width(1.0);
        cr.set_dash(&[4.0, 4.0], 0.0);
        for gx_snap in [sx, sx + sw] {
            cr.move_to(gx_snap, 0.0);
            cr.line_to(gx_snap, h);
        }
        for gy_snap in [sy, sy + sh] {
            cr.move_to(0.0, gy_snap);
            cr.line_to(w, gy_snap);
        }
        let _ = cr.stroke();
        let _ = cr.restore();
    }

    for (idx, m) in monitors.iter().enumerate() {
        let (lw, lh) = m.logical_size();
        let rx = origin_x + f64::from(m.pos_x) * scale_f;
        let ry = origin_y + f64::from(m.pos_y) * scale_f;
        let rw = f64::from(lw) * scale_f;
        let rh = f64::from(lh) * scale_f;

        let _ = cr.save();
        rounded_monitor_path(cr, rx, ry, rw, rh, bezel_r);
        cr.clip();

        cr.set_source_rgba(
            f64::from(r.surface_card.r) / 255.0,
            f64::from(r.surface_card.g) / 255.0,
            f64::from(r.surface_card.b) / 255.0,
            0.97,
        );
        cr.rectangle(rx, ry, rw, rh);
        let _ = cr.fill();

        let rail_px = (f64::from(theme.geometry.rail_width_px) * scale_f).max(6.0);
        cr.set_source_rgba(
            f64::from(r.accent.r) / 255.0,
            f64::from(r.accent.g) / 255.0,
            f64::from(r.accent.b) / 255.0,
            0.26,
        );
        cr.rectangle(rx, ry, rail_px, rh);
        let _ = cr.fill();

        let inner_x = rx + rail_px + 5.0;
        let inner_w = (rw - rail_px - 10.0).max(20.0);
        let col_w = (inner_w - 4.0) * 0.5;
        cr.set_source_rgba(
            f64::from(r.surface_high.r) / 255.0,
            f64::from(r.surface_high.g) / 255.0,
            f64::from(r.surface_high.b) / 255.0,
            0.85,
        );
        rounded_monitor_path(
            cr,
            inner_x,
            ry + 5.0,
            col_w,
            (rh - 10.0).max(12.0),
            (bezel_r - 2.0).max(2.0),
        );
        let _ = cr.fill();
        rounded_monitor_path(
            cr,
            inner_x + col_w + 4.0,
            ry + 5.0,
            col_w,
            (rh - 10.0).max(12.0),
            (bezel_r - 2.0).max(2.0),
        );
        let _ = cr.fill();
        let _ = cr.restore();

        if idx == selected_idx {
            cr.set_source_rgba(
                f64::from(r.accent.r) / 255.0,
                f64::from(r.accent.g) / 255.0,
                f64::from(r.accent.b) / 255.0,
                0.28,
            );
            cr.set_line_width(5.0);
            rounded_monitor_path(cr, rx, ry, rw, rh, bezel_r);
            let _ = cr.stroke();

            cr.set_source_rgba(
                f64::from(r.accent.r) / 255.0,
                f64::from(r.accent.g) / 255.0,
                f64::from(r.accent.b) / 255.0,
                1.0,
            );
            cr.set_line_width(2.2);
        } else {
            cr.set_source_rgba(
                f64::from(r.hairline_strong.r) / 255.0,
                f64::from(r.hairline_strong.g) / 255.0,
                f64::from(r.hairline_strong.b) / 255.0,
                0.85,
            );
            cr.set_line_width(1.2);
        }
        rounded_monitor_path(cr, rx, ry, rw, rh, bezel_r);
        let _ = cr.stroke();

        let _ = cr.save();
        let inset = 4.0;
        let clip_w = (rw - inset * 2.0).max(8.0);
        let clip_h = (rh - inset * 2.0).max(8.0);
        rounded_monitor_path(
            cr,
            rx + inset,
            ry + inset,
            clip_w,
            clip_h,
            (bezel_r - 2.0).max(2.0),
        );
        cr.clip();

        cr.select_font_face(
            &theme.mono_family,
            cairo::FontSlant::Normal,
            cairo::FontWeight::Bold,
        );
        cr.set_font_size(12.0);
        cr.set_source_rgba(
            f64::from(r.ink.r) / 255.0,
            f64::from(r.ink.g) / 255.0,
            f64::from(r.ink.b) / 255.0,
            1.0,
        );
        cr.move_to(inner_x + 8.0, ry + 24.0);
        let _ = cr.show_text(&m.raw.name);

        if let Some(mode) = m.active_mode() {
            cr.select_font_face(
                &theme.mono_family,
                cairo::FontSlant::Normal,
                cairo::FontWeight::Normal,
            );
            cr.set_font_size(10.5);
            cr.set_source_rgba(
                f64::from(r.ink_secondary.r) / 255.0,
                f64::from(r.ink_secondary.g) / 255.0,
                f64::from(r.ink_secondary.b) / 255.0,
                1.0,
            );
            let line2 = format!("{}x{} @ {:.0}Hz", mode.width, mode.height, mode.refresh_hz());
            cr.move_to(inner_x + 8.0, ry + 41.0);
            let _ = cr.show_text(&line2);

            let rot_tag = match m.transform.as_str() {
                "normal" => "0°",
                "90" => "90°",
                "180" => "180°",
                "270" => "270°",
                other => other,
            };
            let badge_txt = format!("{:.2}x · {} · {lw}x{lh}", m.scale, rot_tag);
            if let Ok(ext) = cr.text_extents(&badge_txt) {
                let bw = (ext.width() + 14.0).min((inner_w - 12.0).max(40.0));
                let bh = 18.0;
                let bx = inner_x + 8.0;
                let by = (ry + rh - bh - 7.0).max(ry + 48.0);
                if by + bh <= ry + rh - 2.0 {
                    cr.set_source_rgba(
                        f64::from(r.accent_container.r) / 255.0,
                        f64::from(r.accent_container.g) / 255.0,
                        f64::from(r.accent_container.b) / 255.0,
                        0.95,
                    );
                    rounded_monitor_path(cr, bx, by, bw, bh, 4.0);
                    let _ = cr.fill();

                    cr.set_source_rgba(
                        f64::from(r.on_accent_container.r) / 255.0,
                        f64::from(r.on_accent_container.g) / 255.0,
                        f64::from(r.on_accent_container.b) / 255.0,
                        1.0,
                    );
                    cr.set_font_size(9.5);
                    cr.move_to(bx + 7.0, by + 12.5);
                    let _ = cr.show_text(&badge_txt);
                }
            }
        }
        let _ = cr.restore();
    }

    (scale_f, origin_x, origin_y)
}
