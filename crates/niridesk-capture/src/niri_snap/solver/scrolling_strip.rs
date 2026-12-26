//! Fallback Niri scrolling-strip layout reconstruction.
//!
//! ## What This Module Owns
//! - Reconstructing approximate logical column and row rectangles for tiled windows when Niri
//!   omits `tile_pos_in_workspace_view` (`null`), keeping the focused column scrolled into view.
//!
//! ## Safety & Degradation Boundaries
//! - Windows without `pos_in_scrolling_layout` are ignored.
//! - Reconstructed tiles clipped below `32x32` logical px against the output bounds are dropped.

use std::collections::BTreeMap;

use super::super::types::{NiriWindowRaw, RectF, SnapTarget};
use super::json_ingest::{make_window_target, resolve_window_size};

/// Default horizontal/vertical tile spacing used when Niri omits `tile_pos_in_workspace_view`.
const FALLBACK_TILE_GAP_PX: f64 = 12.0;

/// Minimum clipped width and height required to emit a reconstructed scrolling-strip tile.
const MIN_RECONSTRUCTED_TILE_DIM_PX: f64 = 32.0;

/// Reconstruct visible scrolling-strip column rects on `output_name` for tiled windows missing
/// explicit workspace-view coordinates.
pub(super) fn reconstruct_scrolling_strip_targets(
    output_name: &str,
    out_rect: RectF,
    windows: &[&NiriWindowRaw],
) -> Vec<SnapTarget> {
    let mut columns: BTreeMap<usize, Vec<(usize, &NiriWindowRaw)>> = BTreeMap::new();
    for &w in windows {
        if let Some([col, row]) = w.layout.pos_in_scrolling_layout {
            columns.entry(col).or_default().push((row, w));
        }
    }
    if columns.is_empty()
        || !out_rect.x.is_finite()
        || !out_rect.y.is_finite()
        || !out_rect.width.is_finite()
        || !out_rect.height.is_finite()
        || out_rect.width <= 0.0
        || out_rect.height <= 0.0
    {
        return Vec::new();
    }

    for rows in columns.values_mut() {
        rows.sort_by_key(|(row, _)| *row);
    }

    let col_list: Vec<(usize, Vec<&NiriWindowRaw>, f64)> = columns
        .into_iter()
        .map(|(col_idx, rows)| {
            let wins: Vec<&NiriWindowRaw> = rows.into_iter().map(|(_, w)| w).collect();
            let col_w = wins
                .iter()
                .map(|w| w.layout.tile_size[0].max(resolve_window_size(&w.layout).0))
                .fold(0.0_f64, f64::max);
            (col_idx, wins, col_w)
        })
        .collect();

    // Estimate outer margin from vertical tile height deficit (matches Niri gaps + struts cleanly).
    let sample_col_h: f64 = col_list
        .first()
        .map(|(_, wins, _)| {
            wins.iter()
                .map(|w| w.layout.tile_size[1].max(resolve_window_size(&w.layout).1))
                .sum::<f64>()
                + FALLBACK_TILE_GAP_PX * wins.len().saturating_sub(1) as f64
        })
        .unwrap_or(out_rect.height);
    let raw_side = (out_rect.width
        - col_list.iter().take(2).map(|(_, _, w)| *w).sum::<f64>())
        / 3.0;
    let side_margin = if raw_side.is_finite() {
        raw_side.clamp(8.0, 24.0)
    } else {
        8.0
    };
    let raw_top = (out_rect.height - sample_col_h) * 0.5;
    let top_margin = if raw_top.is_finite() {
        raw_top.clamp(8.0, 96.0)
    } else {
        8.0
    };

    // Compute raw horizontal offsets starting from column 0, then shift viewport so the focused column is visible.
    let mut col_x_offsets = Vec::with_capacity(col_list.len());
    let mut cursor_x = side_margin;
    let mut focused_pos: Option<(f64, f64)> = None;
    for (_, wins, col_w) in &col_list {
        col_x_offsets.push(cursor_x);
        if wins.iter().any(|w| w.is_focused) {
            focused_pos = Some((cursor_x, *col_w));
        }
        cursor_x += *col_w + side_margin;
    }

    let scroll_x = if let Some((fx, fw)) = focused_pos {
        if fw >= out_rect.width - 2.0 {
            // Fullscreen / full-width column occupies the entire output horizontally.
            fx
        } else if fx + fw + side_margin > out_rect.width {
            (fx + fw + side_margin - out_rect.width).max(0.0)
        } else {
            0.0
        }
    } else {
        0.0
    };

    let mut out = Vec::new();
    for ((_, wins, _), raw_x) in col_list.into_iter().zip(col_x_offsets) {
        let col_x = out_rect.x + raw_x - scroll_x;
        let total_h: f64 = wins
            .iter()
            .map(|w| w.layout.tile_size[1].max(resolve_window_size(&w.layout).1))
            .sum::<f64>()
            + FALLBACK_TILE_GAP_PX * wins.len().saturating_sub(1) as f64;
        let mut tile_y = if total_h >= out_rect.height - 2.0 {
            out_rect.y
        } else {
            let max_offset = if top_margin.is_finite() {
                top_margin.max(96.0)
            } else {
                96.0
            };
            let raw_offset = (out_rect.height - total_h) * 0.5;
            let offset = if raw_offset.is_finite() {
                raw_offset.clamp(0.0, max_offset)
            } else {
                0.0
            };
            out_rect.y + offset
        };

        for win in wins {
            let (win_w, win_h) = resolve_window_size(&win.layout);
            let tile_h = win.layout.tile_size[1].max(win_h);
            let rect = RectF::new(
                col_x + win.layout.window_offset_in_tile[0],
                tile_y + win.layout.window_offset_in_tile[1],
                win_w,
                win_h,
            );
            if let Some(clipped) = rect.intersect(out_rect)
                && clipped.width >= MIN_RECONSTRUCTED_TILE_DIM_PX
                && clipped.height >= MIN_RECONSTRUCTED_TILE_DIM_PX
            {
                out.push(make_window_target(win, output_name, clipped));
            }
            tile_y += tile_h + FALLBACK_TILE_GAP_PX;
        }
    }
    out
}
