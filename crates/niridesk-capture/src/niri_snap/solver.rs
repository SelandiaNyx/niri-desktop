//! Magnetic hover/drag snap solver and Niri scrolling-strip layout reconstruction.
//!
//! ## What This Module Owns
//! - [`SnapSolver`] construction from explicit targets, Wayland outputs, Niri JSON, or live IPC.
//! - Priority resolution (Floating > Tiled > Output), alignment guide emission, and fallback
//!   scrolling-column geometry when `tile_pos_in_workspace_view` is null.

use std::collections::{BTreeMap, HashMap};

use niridesk_wayland::OutputInfo;

use super::ipc_query::fetch_live_niri_jsons;
use super::types::{
    DragSnapResult, NiriOutputRaw, NiriWindowLayoutRaw, NiriWindowRaw, NiriWorkspaceRaw, RectF,
    SnapGuides, SnapTarget, SnapTargetKind,
};

/// Default horizontal/vertical tile spacing used when Niri omits `tile_pos_in_workspace_view`.
const FALLBACK_TILE_GAP_PX: f64 = 12.0;

/// Magnetic snap solver holding all active windows and monitor bounds.
#[derive(Debug, Clone, Default)]
pub struct SnapSolver {
    pub targets: Vec<SnapTarget>,
}

impl SnapSolver {
    /// Construct a solver directly from pre-built snap targets.
    pub fn from_targets(mut targets: Vec<SnapTarget>) -> Self {
        targets.sort_by(|a, b| {
            b.kind
                .priority()
                .cmp(&a.kind.priority())
                .then_with(|| b.is_focused.cmp(&a.is_focused))
                .then_with(|| {
                    a.rect
                        .area()
                        .partial_cmp(&b.rect.area())
                        .unwrap_or(std::cmp::Ordering::Equal)
                })
        });
        Self { targets }
    }

    /// Construct a fallback solver containing only Wayland monitor bounds.
    pub fn from_wayland_outputs(outputs: &[OutputInfo]) -> Self {
        let targets = outputs
            .iter()
            .enumerate()
            .map(|(idx, o)| SnapTarget {
                id: format!("output:{}", o.name),
                kind: SnapTargetKind::Output,
                label: o.name.clone(),
                app_id: None,
                output_name: Some(o.name.clone()),
                rect: RectF::new(
                    f64::from(o.logical_x),
                    f64::from(o.logical_y),
                    f64::from(o.logical_width),
                    f64::from(o.logical_height),
                ),
                is_focused: idx == 0,
            })
            .collect();
        Self::from_targets(targets)
    }

    /// Parse raw JSON strings returned by `niri msg -j outputs`, `niri msg -j workspaces`,
    /// and `niri msg -j windows`, merging with optional Wayland output fallbacks.
    pub fn from_niri_json(
        outputs_json: Option<&str>,
        workspaces_json: Option<&str>,
        windows_json: Option<&str>,
        fallback_outputs: &[OutputInfo],
    ) -> Self {
        let mut output_rects: BTreeMap<String, (RectF, f64)> = BTreeMap::new();

        if let Some(raw) = outputs_json {
            // Niri 26.04 emits an object map `{ "HDMI-A-1": { ... } }`; also tolerate an array `[ { ... } ]`.
            if let Ok(map) = serde_json::from_str::<BTreeMap<String, NiriOutputRaw>>(raw) {
                for (key, out) in map {
                    if let Some(log) = out.logical {
                        let name = if out.name.is_empty() { key } else { out.name };
                        output_rects.insert(
                            name,
                            (
                                RectF::new(
                                    f64::from(log.x),
                                    f64::from(log.y),
                                    f64::from(log.width),
                                    f64::from(log.height),
                                ),
                                log.scale.max(0.25),
                            ),
                        );
                    }
                }
            } else if let Ok(list) = serde_json::from_str::<Vec<NiriOutputRaw>>(raw) {
                for out in list {
                    if let Some(log) = out.logical {
                        output_rects.insert(
                            out.name,
                            (
                                RectF::new(
                                    f64::from(log.x),
                                    f64::from(log.y),
                                    f64::from(log.width),
                                    f64::from(log.height),
                                ),
                                log.scale.max(0.25),
                            ),
                        );
                    }
                }
            }
        }

        // Fill in any missing outputs from Wayland discovery.
        for o in fallback_outputs {
            output_rects.entry(o.name.clone()).or_insert_with(|| {
                (
                    RectF::new(
                        f64::from(o.logical_x),
                        f64::from(o.logical_y),
                        f64::from(o.logical_width),
                        f64::from(o.logical_height),
                    ),
                    o.scale.max(0.25),
                )
            });
        }

        let workspaces: Vec<NiriWorkspaceRaw> = workspaces_json
            .and_then(|raw| serde_json::from_str(raw).ok())
            .unwrap_or_default();

        let mut active_ws_output: HashMap<u64, String> = HashMap::new();
        let mut focused_output: Option<String> = None;
        for ws in &workspaces {
            if ws.is_active
                && let Some(ref out_name) = ws.output
            {
                active_ws_output.insert(ws.id, out_name.clone());
                if ws.is_focused {
                    focused_output = Some(out_name.clone());
                }
            }
        }

        let primary_output_name = focused_output
            .clone()
            .or_else(|| output_rects.keys().next().cloned());

        let mut targets: Vec<SnapTarget> = Vec::new();
        for (name, (rect, _)) in &output_rects {
            targets.push(SnapTarget {
                id: format!("output:{name}"),
                kind: SnapTargetKind::Output,
                label: name.clone(),
                app_id: None,
                output_name: Some(name.clone()),
                rect: *rect,
                is_focused: focused_output.as_deref() == Some(name.as_str()),
            });
        }

        let windows: Vec<NiriWindowRaw> = windows_json
            .and_then(|raw| serde_json::from_str(raw).ok())
            .unwrap_or_default();

        // Separate windows with explicit workspace-view positions from scrolling-strip tiled windows
        // whose `tile_pos_in_workspace_view` is null.
        let mut inferred_by_output: BTreeMap<String, Vec<&NiriWindowRaw>> = BTreeMap::new();

        for win in &windows {
            let output_name = if let Some(ws_id) = win.workspace_id {
                if !active_ws_output.is_empty() {
                    let Some(out) = active_ws_output.get(&ws_id) else {
                        continue; // Window is on a non-active workspace.
                    };
                    out.clone()
                } else {
                    match primary_output_name {
                        Some(ref p) => p.clone(),
                        None => continue,
                    }
                }
            } else {
                match primary_output_name {
                    Some(ref p) => p.clone(),
                    None => continue,
                }
            };

            let Some(&(out_rect, _)) = output_rects.get(&output_name) else {
                continue;
            };

            let (win_w, win_h) = resolve_window_size(&win.layout);
            if win_w < 8.0 || win_h < 8.0 {
                continue;
            }

            if let Some([tx, ty]) = win.layout.tile_pos_in_workspace_view {
                let raw_rect = RectF::new(
                    out_rect.x + tx + win.layout.window_offset_in_tile[0],
                    out_rect.y + ty + win.layout.window_offset_in_tile[1],
                    win_w,
                    win_h,
                );
                if let Some(clipped) = raw_rect.intersect(out_rect)
                    && clipped.width >= 8.0
                    && clipped.height >= 8.0
                {
                    targets.push(make_window_target(win, &output_name, clipped));
                }
            } else if !win.is_floating && win.layout.pos_in_scrolling_layout.is_some() {
                inferred_by_output.entry(output_name).or_default().push(win);
            } else if win.is_floating {
                // Centered fallback for a floating window missing explicit coordinates.
                let centered = RectF::new(
                    out_rect.x + ((out_rect.width - win_w) * 0.5).max(0.0),
                    out_rect.y + ((out_rect.height - win_h) * 0.5).max(0.0),
                    win_w.min(out_rect.width),
                    win_h.min(out_rect.height),
                );
                targets.push(make_window_target(win, &output_name, centered));
            }
        }

        // Reconstruct visible scrolling-strip column rects when Niri reports null tile_pos.
        for (output_name, wins) in inferred_by_output {
            if let Some(&(out_rect, _)) = output_rects.get(&output_name) {
                targets.extend(reconstruct_scrolling_strip_targets(
                    &output_name,
                    out_rect,
                    &wins,
                ));
            }
        }

        Self::from_targets(targets)
    }

    /// Query live Niri outputs/workspaces/windows via `$NIRI_SOCKET` fast-path with bounded
    /// `niri msg -j` fallback and graceful fallback to `fallback_outputs`.
    pub fn snapshot_live(fallback_outputs: &[OutputInfo]) -> Self {
        let (outputs_json, workspaces_json, windows_json) = fetch_live_niri_jsons();
        Self::from_niri_json(
            outputs_json.as_deref(),
            workspaces_json.as_deref(),
            windows_json.as_deref(),
            fallback_outputs,
        )
    }

    /// Resolve the best magnetic hover target under cursor `(x, y)` in global logical space.
    pub fn hover_target(&self, x: f64, y: f64) -> Option<&SnapTarget> {
        self.targets
            .iter()
            .find(|t| t.rect.contains_point(x, y))
    }

    /// Return the currently focused window target (used by `niridesk-capture window`).
    pub fn focused_window(&self) -> Option<&SnapTarget> {
        self.targets
            .iter()
            .find(|t| t.kind != SnapTargetKind::Output && t.is_focused)
            .or_else(|| {
                self.targets
                    .iter()
                    .find(|t| t.kind != SnapTargetKind::Output)
            })
    }

    /// Return all unique vertical and horizontal snap edge coordinates across windows & outputs.
    fn collect_edges(&self) -> (Vec<f64>, Vec<f64>) {
        let mut xs = Vec::with_capacity(self.targets.len() * 2);
        let mut ys = Vec::with_capacity(self.targets.len() * 2);
        for t in &self.targets {
            xs.push(t.rect.x);
            xs.push(t.rect.right());
            ys.push(t.rect.y);
            ys.push(t.rect.bottom());
        }
        (xs, ys)
    }

    /// Snap a single cursor point `(x, y)` to the nearest window or monitor edge within `threshold`.
    pub fn snap_point(&self, x: f64, y: f64, threshold: f64) -> (f64, f64, SnapGuides) {
        let mut guides = SnapGuides::default();
        if threshold <= 0.0 || self.targets.is_empty() {
            return (x, y, guides);
        }
        let (xs, ys) = self.collect_edges();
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
    pub fn snap_drag_rect(
        &self,
        anchor_x: f64,
        anchor_y: f64,
        curr_x: f64,
        curr_y: f64,
        threshold: f64,
        enabled: bool,
    ) -> DragSnapResult {
        if !enabled || threshold <= 0.0 || self.targets.is_empty() {
            return DragSnapResult {
                rect: RectF::from_points(anchor_x, anchor_y, curr_x, curr_y),
                guides: SnapGuides::default(),
                matched_target_id: None,
            };
        }

        let (xs, ys) = self.collect_edges();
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
        let matched_target_id = self
            .targets
            .iter()
            .find(|t| {
                (t.rect.x - rect.x).abs() <= 1.5
                    && (t.rect.y - rect.y).abs() <= 1.5
                    && (t.rect.width - rect.width).abs() <= 1.5
                    && (t.rect.height - rect.height).abs() <= 1.5
            })
            .map(|t| t.id.clone());

        DragSnapResult {
            rect,
            guides,
            matched_target_id,
        }
    }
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
    if !vec.iter().any(|&existing| (existing - val).abs() < 0.5) {
        vec.push(val);
    }
}

fn resolve_window_size(layout: &NiriWindowLayoutRaw) -> (f64, f64) {
    let w = if layout.window_size[0] > 0 {
        f64::from(layout.window_size[0])
    } else {
        layout.tile_size[0]
    };
    let h = if layout.window_size[1] > 0 {
        f64::from(layout.window_size[1])
    } else {
        layout.tile_size[1]
    };
    (w.max(0.0), h.max(0.0))
}

fn make_window_target(win: &NiriWindowRaw, output_name: &str, rect: RectF) -> SnapTarget {
    let label = win
        .title
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .or(win.app_id.as_deref())
        .unwrap_or("Window")
        .to_string();
    SnapTarget {
        id: format!("window:{}", win.id),
        kind: if win.is_floating {
            SnapTargetKind::FloatingWindow
        } else {
            SnapTargetKind::TiledWindow
        },
        label,
        app_id: win.app_id.clone(),
        output_name: Some(output_name.to_string()),
        rect,
        is_focused: win.is_focused,
    }
}

fn reconstruct_scrolling_strip_targets(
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
    if columns.is_empty() {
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
    let side_margin = ((out_rect.width
        - col_list.iter().take(2).map(|(_, _, w)| *w).sum::<f64>())
        / 3.0)
        .clamp(8.0, 24.0);
    let top_margin = ((out_rect.height - sample_col_h) * 0.5).clamp(8.0, 96.0);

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
            out_rect.y + ((out_rect.height - total_h) * 0.5).clamp(0.0, top_margin.max(96.0))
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
                && clipped.width >= 32.0
                && clipped.height >= 32.0
            {
                out.push(make_window_target(win, output_name, clipped));
            }
            tile_y += tile_h + FALLBACK_TILE_GAP_PX;
        }
    }
    out
}
