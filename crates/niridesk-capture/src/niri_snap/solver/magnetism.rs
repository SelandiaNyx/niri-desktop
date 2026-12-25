//! Magnetic edge collection, point snapping, and drag-rectangle alignment guide emission.
//!
//! ## What This Module Owns
//! - Extracting vertical and horizontal snap edges from active [`SnapTarget`] rectangles.
//! - Snapping single cursor points and freeform drag rectangles within a logical-pixel threshold.
//! - Deduplicating emitted alignment guide coordinates (`< 0.5px`) and matching snapped rectangles
//!   back to existing target IDs (`<= 1.5px` per edge tolerance).
//!
//! ## Safety & Degradation Boundaries
//! - Disabled snapping or non-positive thresholds return raw coordinates with empty guides.

use super::super::types::{DragSnapResult, RectF, SnapGuides, SnapTarget};

/// Deduplication tolerance for emitted alignment guide coordinates in logical pixels.
const GUIDE_DEDUP_EPS_PX: f64 = 0.5;

/// Per-edge tolerance for reporting a drag rectangle as matching an existing target.
const TARGET_MATCH_TOLERANCE_PX: f64 = 1.5;

/// Snap a single cursor point `(x, y)` to the nearest window or monitor edge within `threshold`.
pub(super) fn snap_point(
    targets: &[SnapTarget],
    x: f64,
    y: f64,
    threshold: f64,
) -> (f64, f64, SnapGuides) {
    let mut guides = SnapGuides::default();
    if threshold <= 0.0 || targets.is_empty() {
        return (x, y, guides);
    }
    let (xs, ys) = collect_edges(targets);
    let snapped_x = find_nearest_edge(x, &xs, threshold);
    let snapped_y = find_nearest_edge(y, &ys, threshold);

    let out_x = if let Some(sx) = snapped_x {
        guides.vertical_x.push(sx);
        sx
    } else {
        x
    };
    let out_y = if let Some(sy) = snapped_y {
        guides.horizontal_y.push(sy);
        sy
    } else {
        y
    };
    (out_x, out_y, guides)
}

/// Magnetically snap a freeform drag rectangle from `(anchor_x, anchor_y)` to `(curr_x, curr_y)`.
/// When `enabled == false` (e.g., user holding `Alt`), returns the unsnapped raw drag rectangle.
pub(super) fn snap_drag_rect(
    targets: &[SnapTarget],
    anchor_x: f64,
    anchor_y: f64,
    curr_x: f64,
    curr_y: f64,
    threshold: f64,
    enabled: bool,
) -> DragSnapResult {
    if !enabled || threshold <= 0.0 || targets.is_empty() {
        return DragSnapResult {
            rect: RectF::from_points(anchor_x, anchor_y, curr_x, curr_y),
            guides: SnapGuides::default(),
            matched_target_id: None,
        };
    }

    let (xs, ys) = collect_edges(targets);
    let mut guides = SnapGuides::default();

    let ax = match find_nearest_edge(anchor_x, &xs, threshold) {
        Some(v) => {
            push_unique_f64(&mut guides.vertical_x, v);
            v
        }
        None => anchor_x,
    };
    let ay = match find_nearest_edge(anchor_y, &ys, threshold) {
        Some(v) => {
            push_unique_f64(&mut guides.horizontal_y, v);
            v
        }
        None => anchor_y,
    };
    let cx = match find_nearest_edge(curr_x, &xs, threshold) {
        Some(v) => {
            push_unique_f64(&mut guides.vertical_x, v);
            v
        }
        None => curr_x,
    };
    let cy = match find_nearest_edge(curr_y, &ys, threshold) {
        Some(v) => {
            push_unique_f64(&mut guides.horizontal_y, v);
            v
        }
        None => curr_y,
    };

    let rect = RectF::from_points(ax, ay, cx, cy);
    let matched_target_id = targets
        .iter()
        .find(|t| {
            (t.rect.x - rect.x).abs() <= TARGET_MATCH_TOLERANCE_PX
                && (t.rect.y - rect.y).abs() <= TARGET_MATCH_TOLERANCE_PX
                && (t.rect.width - rect.width).abs() <= TARGET_MATCH_TOLERANCE_PX
                && (t.rect.height - rect.height).abs() <= TARGET_MATCH_TOLERANCE_PX
        })
        .map(|t| t.id.clone());

    DragSnapResult {
        rect,
        guides,
        matched_target_id,
    }
}

/// Return all vertical and horizontal snap edge coordinates across windows & outputs.
fn collect_edges(targets: &[SnapTarget]) -> (Vec<f64>, Vec<f64>) {
    let mut xs = Vec::with_capacity(targets.len() * 2);
    let mut ys = Vec::with_capacity(targets.len() * 2);
    for t in targets {
        xs.push(t.rect.x);
        xs.push(t.rect.right());
        ys.push(t.rect.y);
        ys.push(t.rect.bottom());
    }
    (xs, ys)
}

fn find_nearest_edge(val: f64, candidates: &[f64], threshold: f64) -> Option<f64> {
    let mut best: Option<(f64, f64)> = None;
    for &c in candidates {
        let dist = (val - c).abs();
        if dist <= threshold && best.is_none_or(|(_, best_d)| dist < best_d) {
            best = Some((c, dist));
        }
    }
    best.map(|(edge, _)| edge)
}

fn push_unique_f64(vec: &mut Vec<f64>, val: f64) {
    if !vec
        .iter()
        .any(|&existing| (existing - val).abs() < GUIDE_DEDUP_EPS_PX)
    {
        vec.push(val);
    }
}
