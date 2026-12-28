//! Project the actual output bounds into the canvas. All input coordinates
//! are logical pixels. Freeze the pointer scale at drag start and use a
//! bounded snap distance so resizing the preview cannot accelerate a drag.

use super::model::EditableMonitor;

pub(super) fn projection(monitors: &[EditableMonitor], w: f64, h: f64) -> (f64, f64, f64) {
    if monitors.is_empty() || !w.is_finite() || !h.is_finite() || w <= 0.0 || h <= 0.0 {
        return (0.0, 0.0, 0.0);
    }
    // Add in f64, never saturate to i32. A far negative origin plus a
    // positive right edge can span more than i32::MAX even on valid input.
    let mut left = f64::INFINITY;
    let mut top = f64::INFINITY;
    let mut right = f64::NEG_INFINITY;
    let mut bottom = f64::NEG_INFINITY;
    for mon in monitors {
        let (lw, lh) = mon.logical_size();
        let (x, y) = (f64::from(mon.pos_x), f64::from(mon.pos_y));
        left = left.min(x);
        top = top.min(y);
        right = right.max(x + f64::from(lw));
        bottom = bottom.max(y + f64::from(lh));
    }
    let width = (right - left).max(1.0);
    let height = (bottom - top).max(1.0);
    let scale = ((w - 80.0).max(w * 0.5) / width)
        .min((h - 30.0).max(h * 0.5) / height)
        .min(0.16);
    (
        scale,
        (w - width * scale) * 0.5 - left * scale,
        (h - height * scale) * 0.5 - top * scale,
    )
}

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

/// A neighbouring panel can end at a non-grid position after fractional
/// scaling. Prefer exact edges to a 1–3 px overlap. At extreme zoom levels,
/// restrict attraction to at most 48 logical pixels.
pub(super) fn snap_edges(
    monitors: &[EditableMonitor],
    selected: usize,
    draft: (i32, i32),
    scale: f64,
) -> (i32, i32) {
    let Some(mon) = monitors.get(selected) else {
        return draft;
    };
    if !scale.is_finite() || scale <= 0.0 {
        return draft;
    }
    let tolerance = (4.0 / scale).clamp(1.0, 48.0).round() as i64;
    let (width, height) = mon.logical_size();
    let extents = [i64::from(width), i64::from(height)];
    let origin = [i64::from(draft.0), i64::from(draft.1)];
    let mut best = origin;
    let mut distance = [tolerance + 1; 2];
    for (i, peer) in monitors.iter().enumerate() {
        if i == selected {
            continue;
        }
        let (w, h) = peer.logical_size();
        let start = [i64::from(peer.pos_x), i64::from(peer.pos_y)];
        let end = [start[0] + i64::from(w), start[1] + i64::from(h)];
        for axis in 0..2 {
            let across = 1 - axis;
            if origin[across] > end[across] + tolerance
                || origin[across] + extents[across] < start[across] - tolerance
            {
                continue;
            }
            for edge in [start[axis], end[axis]] {
                for candidate in [edge, edge - extents[axis]] {
                    let d = (candidate - origin[axis]).abs();
                    if d < distance[axis] && i32::try_from(candidate).is_ok() {
                        best[axis] = candidate;
                        distance[axis] = d;
                    }
                }
            }
        }
    }
    (best[0] as i32, best[1] as i32)
}
