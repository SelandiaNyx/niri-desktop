//! Smart Magnetic Window-Edge Snapping backed by `niri msg -j windows`, `niri msg -j outputs`,
//! and `niri msg -j workspaces` with graceful fallback to Wayland output bounds when Niri is
//! unavailable.

use std::collections::{BTreeMap, HashMap};
use std::process::{Command, Stdio};

use niridesk_wayland::{CaptureRegion, OutputInfo};
use serde::{Deserialize, Serialize};

/// Default magnetic edge snapping radius in logical pixels.
pub const DEFAULT_SNAP_THRESHOLD_PX: f64 = 12.0;

/// Default horizontal/vertical tile spacing used when Niri omits `tile_pos_in_workspace_view`.
const FALLBACK_TILE_GAP_PX: f64 = 12.0;

/// Floating-point logical rectangle in global compositor space.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct RectF {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

impl RectF {
    pub const fn new(x: f64, y: f64, width: f64, height: f64) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }

    pub fn from_points(x0: f64, y0: f64, x1: f64, y1: f64) -> Self {
        let min_x = x0.min(x1);
        let min_y = y0.min(y1);
        let max_x = x0.max(x1);
        let max_y = y0.max(y1);
        Self {
            x: min_x,
            y: min_y,
            width: (max_x - min_x).max(0.0),
            height: (max_y - min_y).max(0.0),
        }
    }

    pub fn right(self) -> f64 {
        self.x + self.width
    }

    pub fn bottom(self) -> f64 {
        self.y + self.height
    }

    pub fn area(self) -> f64 {
        self.width.max(0.0) * self.height.max(0.0)
    }

    pub fn contains_point(self, px: f64, py: f64) -> bool {
        px >= self.x && px <= self.right() && py >= self.y && py <= self.bottom()
    }

    pub fn intersect(self, other: Self) -> Option<Self> {
        let x0 = self.x.max(other.x);
        let y0 = self.y.max(other.y);
        let x1 = self.right().min(other.right());
        let y1 = self.bottom().min(other.bottom());
        if x1 <= x0 || y1 <= y0 {
            return None;
        }
        Some(Self {
            x: x0,
            y: y0,
            width: x1 - x0,
            height: y1 - y0,
        })
    }

    pub fn to_capture_region(self) -> CaptureRegion {
        CaptureRegion::new(
            self.x.round() as i32,
            self.y.round() as i32,
            self.width.round().max(1.0) as u32,
            self.height.round().max(1.0) as u32,
        )
    }
}

/// Classification of a magnetic snap target.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SnapTargetKind {
    FloatingWindow,
    TiledWindow,
    Output,
}

impl SnapTargetKind {
    const fn priority(self) -> u8 {
        match self {
            Self::FloatingWindow => 3,
            Self::TiledWindow => 2,
            Self::Output => 1,
        }
    }
}

/// Concrete window or monitor rectangle available for hover snapping and edge magnetism.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SnapTarget {
    pub id: String,
    pub kind: SnapTargetKind,
    pub label: String,
    pub app_id: Option<String>,
    pub output_name: Option<String>,
    pub rect: RectF,
    pub is_focused: bool,
}

/// Active magnetic alignment guide lines emitted while dragging or hovering.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SnapGuides {
    pub vertical_x: Vec<f64>,
    pub horizontal_y: Vec<f64>,
}

/// Result of magnetically snapping a freeform drag rectangle.
#[derive(Debug, Clone, PartialEq)]
pub struct DragSnapResult {
    pub rect: RectF,
    pub guides: SnapGuides,
    pub matched_target_id: Option<String>,
}

// ============================================================================
// Niri 26.04 JSON Deserialization Schemas
// ============================================================================

#[derive(Debug, Clone, Deserialize)]
struct NiriLogicalOutputRaw {
    x: i32,
    y: i32,
    width: u32,
    height: u32,
    #[serde(default = "default_scale")]
    scale: f64,
}

fn default_scale() -> f64 {
    1.0
}

#[derive(Debug, Clone, Deserialize)]
struct NiriOutputRaw {
    name: String,
    #[serde(default)]
    logical: Option<NiriLogicalOutputRaw>,
}

#[derive(Debug, Clone, Deserialize)]
struct NiriWorkspaceRaw {
    id: u64,
    #[serde(default)]
    output: Option<String>,
    #[serde(default)]
    is_active: bool,
    #[serde(default)]
    is_focused: bool,
}

#[derive(Debug, Clone, Default, Deserialize)]
struct NiriWindowLayoutRaw {
    #[serde(default)]
    pos_in_scrolling_layout: Option<[usize; 2]>,
    #[serde(default)]
    tile_size: [f64; 2],
    #[serde(default)]
    window_size: [i32; 2],
    #[serde(default)]
    tile_pos_in_workspace_view: Option<[f64; 2]>,
    #[serde(default)]
    window_offset_in_tile: [f64; 2],
}

#[derive(Debug, Clone, Deserialize)]
struct NiriWindowRaw {
    id: u64,
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    app_id: Option<String>,
    #[serde(default)]
    workspace_id: Option<u64>,
    #[serde(default)]
    is_focused: bool,
    #[serde(default)]
    is_floating: bool,
    #[serde(default)]
    layout: NiriWindowLayoutRaw,
}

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

    /// Query live `niri msg -j` outputs/workspaces/windows with graceful fallback to `fallback_outputs`.
    pub fn snapshot_live(fallback_outputs: &[OutputInfo]) -> Self {
        let outputs_json = run_niri_msg_json(&["msg", "-j", "outputs"]);
        let workspaces_json = run_niri_msg_json(&["msg", "-j", "workspaces"]);
        let windows_json = run_niri_msg_json(&["msg", "-j", "windows"]);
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

fn run_niri_msg_json(args: &[&str]) -> Option<String> {
    use std::io::Read;
    use std::thread;
    use std::time::{Duration, Instant};

    let mut child = Command::new("niri")
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let stdout = child.stdout.take()?;
    let reader = thread::Builder::new()
        .name("niridesk-capture-niri".to_string())
        .spawn(move || -> std::io::Result<Vec<u8>> {
            let mut buf = Vec::new();
            stdout.take(4 * 1024 * 1024).read_to_end(&mut buf)?;
            Ok(buf)
        })
        .ok()?;

    let deadline = Instant::now() + Duration::from_secs(3);
    let status = loop {
        match child.try_wait() {
            Ok(Some(st)) => break st,
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    let _ = reader.join();
                    return None;
                }
                thread::sleep(Duration::from_millis(15));
            }
            Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                let _ = reader.join();
                return None;
            }
        }
    };
    if !status.success() {
        return None;
    }
    let bytes = reader.join().ok()?.ok()?;
    String::from_utf8(bytes).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE_OUTPUTS_JSON: &str = r#"{
        "HDMI-A-1": {
            "name": "HDMI-A-1",
            "logical": { "x": 0, "y": 0, "width": 3072, "height": 1728, "scale": 1.25, "transform": "Normal" }
        }
    }"#;

    const SAMPLE_WORKSPACES_JSON: &str = r#"[
        { "id": 1, "idx": 1, "output": "HDMI-A-1", "is_active": true, "is_focused": true },
        { "id": 2, "idx": 2, "output": "HDMI-A-1", "is_active": false, "is_focused": false }
    ]"#;

    const SAMPLE_WINDOWS_JSON: &str = r#"[
        {
            "id": 19,
            "title": "NiriDesk Editor",
            "app_id": "antigravity",
            "workspace_id": 1,
            "is_focused": true,
            "is_floating": false,
            "layout": {
                "pos_in_scrolling_layout": [1, 1],
                "tile_size": [1512.0, 1640.0],
                "window_size": [1512, 1640],
                "tile_pos_in_workspace_view": [16.0, 44.0],
                "window_offset_in_tile": [0.0, 0.0]
            }
        },
        {
            "id": 65,
            "title": "Browser",
            "app_id": "google-chrome",
            "workspace_id": 1,
            "is_focused": false,
            "is_floating": false,
            "layout": {
                "pos_in_scrolling_layout": [2, 1],
                "tile_size": [1512.0, 1640.0],
                "window_size": [1512, 1640],
                "tile_pos_in_workspace_view": [1544.0, 44.0],
                "window_offset_in_tile": [0.0, 0.0]
            }
        },
        {
            "id": 99,
            "title": "Floating PIP",
            "app_id": "mpv",
            "workspace_id": 1,
            "is_focused": false,
            "is_floating": true,
            "layout": {
                "pos_in_scrolling_layout": null,
                "tile_size": [400.0, 225.0],
                "window_size": [400, 225],
                "tile_pos_in_workspace_view": [200.0, 200.0],
                "window_offset_in_tile": [0.0, 0.0]
            }
        },
        {
            "id": 77,
            "title": "Hidden Workspace Window",
            "app_id": "alacritty",
            "workspace_id": 2,
            "is_focused": false,
            "is_floating": false,
            "layout": {
                "pos_in_scrolling_layout": [1, 1],
                "tile_size": [1200.0, 900.0],
                "window_size": [1200, 900],
                "tile_pos_in_workspace_view": [50.0, 50.0],
                "window_offset_in_tile": [0.0, 0.0]
            }
        }
    ]"#;

    #[test]
    fn hover_prioritizes_floating_over_tiled_over_output_and_ignores_inactive_workspaces() {
        let solver = SnapSolver::from_niri_json(
            Some(SAMPLE_OUTPUTS_JSON),
            Some(SAMPLE_WORKSPACES_JSON),
            Some(SAMPLE_WINDOWS_JSON),
            &[],
        );

        // Inactive workspace window #77 must not be included.
        assert!(!solver.targets.iter().any(|t| t.id == "window:77"));

        // Inside floating PIP overlapping tiled window #19 -> selects floating PIP.
        let hover_pip = solver.hover_target(250.0, 250.0).unwrap();
        assert_eq!(hover_pip.id, "window:99");
        assert_eq!(hover_pip.kind, SnapTargetKind::FloatingWindow);

        // Inside tiled window #19 outside PIP -> selects tiled #19.
        let hover_ed = solver.hover_target(800.0, 800.0).unwrap();
        assert_eq!(hover_ed.id, "window:19");
        assert_eq!(hover_ed.kind, SnapTargetKind::TiledWindow);

        // In output gap margin outside windows -> falls back to output HDMI-A-1.
        let hover_gap = solver.hover_target(4.0, 4.0).unwrap();
        assert_eq!(hover_gap.id, "output:HDMI-A-1");
        assert_eq!(hover_gap.kind, SnapTargetKind::Output);

        // Focused window resolves to #19.
        assert_eq!(solver.focused_window().unwrap().id, "window:19");
    }

    #[test]
    fn magnetic_drag_snaps_within_threshold_and_emits_alignment_guides() {
        let solver = SnapSolver::from_niri_json(
            Some(SAMPLE_OUTPUTS_JSON),
            Some(SAMPLE_WORKSPACES_JSON),
            Some(SAMPLE_WINDOWS_JSON),
            &[],
        );

        // Drag starting near (16, 44) and ending near (1528, 1684) snaps cleanly to window:19!
        let snapped = solver.snap_drag_rect(22.0, 49.0, 1522.0, 1679.0, 12.0, true);
        assert_eq!(snapped.rect, RectF::new(16.0, 44.0, 1512.0, 1640.0));
        assert_eq!(snapped.matched_target_id.as_deref(), Some("window:19"));
        assert!(!snapped.guides.vertical_x.is_empty());
        assert!(!snapped.guides.horizontal_y.is_empty());

        // Disabling snap (Alt held) returns exact raw drag rect with zero guides.
        let raw = solver.snap_drag_rect(22.0, 49.0, 1522.0, 1679.0, 12.0, false);
        assert_eq!(raw.rect, RectF::new(22.0, 49.0, 1500.0, 1630.0));
        assert!(raw.guides.vertical_x.is_empty());
        assert!(raw.matched_target_id.is_none());
    }

    #[test]
    fn reconstructs_scrolling_strip_when_tile_pos_in_workspace_view_is_null() {
        let null_pos_windows = r#"[
            {
                "id": 19,
                "title": "Left Tile",
                "app_id": "antigravity",
                "workspace_id": 1,
                "is_focused": true,
                "is_floating": false,
                "layout": {
                    "pos_in_scrolling_layout": [1, 1],
                    "tile_size": [1512.0, 1640.8],
                    "window_size": [1512, 1641],
                    "tile_pos_in_workspace_view": null,
                    "window_offset_in_tile": [0.0, 0.0]
                }
            },
            {
                "id": 65,
                "title": "Right Tile",
                "app_id": "google-chrome",
                "workspace_id": 1,
                "is_focused": false,
                "is_floating": false,
                "layout": {
                    "pos_in_scrolling_layout": [2, 1],
                    "tile_size": [1512.0, 1640.8],
                    "window_size": [1512, 1641],
                    "tile_pos_in_workspace_view": null,
                    "window_offset_in_tile": [0.0, 0.0]
                }
            }
        ]"#;
        let solver = SnapSolver::from_niri_json(
            Some(SAMPLE_OUTPUTS_JSON),
            Some(SAMPLE_WORKSPACES_JSON),
            Some(null_pos_windows),
            &[],
        );
        let w19 = solver.targets.iter().find(|t| t.id == "window:19").unwrap();
        let w65 = solver.targets.iter().find(|t| t.id == "window:65").unwrap();
        assert!(w19.rect.x < w65.rect.x);
        assert!((w19.rect.width - 1512.0).abs() < 1.0);
        assert!((w65.rect.width - 1512.0).abs() < 1.0);

        // Fullscreen / full-width focused column (3072x1728) aligns cleanly to exact (0, 0, 3072, 1728).
        let fullscreen_focused = r#"[
            {"id":19,"title":"Left","app_id":"a","workspace_id":1,"is_focused":false,"is_floating":false,
             "layout":{"pos_in_scrolling_layout":[1,1],"tile_size":[1512.0,1640.8],"window_size":[1512,1641],"tile_pos_in_workspace_view":null,"window_offset_in_tile":[0.0,0.0]}},
            {"id":65,"title":"Fullscreen","app_id":"b","workspace_id":1,"is_focused":true,"is_floating":false,
             "layout":{"pos_in_scrolling_layout":[2,1],"tile_size":[3072.0,1728.0],"window_size":[3072,1728],"tile_pos_in_workspace_view":null,"window_offset_in_tile":[0.0,0.0]}}
        ]"#;
        let fs_solver = SnapSolver::from_niri_json(
            Some(SAMPLE_OUTPUTS_JSON),
            Some(SAMPLE_WORKSPACES_JSON),
            Some(fullscreen_focused),
            &[],
        );
        let focused = fs_solver.focused_window().unwrap();
        assert_eq!(focused.id, "window:65");
        assert_eq!(focused.rect, RectF::new(0.0, 0.0, 3072.0, 1728.0));
    }
}
