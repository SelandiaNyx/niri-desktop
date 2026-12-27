//! Niri 26.04 JSON ingestion, active-workspace filtering, and window target construction.
//!
//! ## What This Module Owns
//! - Parsing `outputs`, `workspaces`, and `windows` JSON strings into [`SnapTarget`] entries.
//! - Merging missing monitors from Wayland output discovery without overriding Niri entries.
//! - Shared helpers [`resolve_window_size`] and [`make_window_target`] reused by `scrolling_strip`.
//!
//! ## Safety & Degradation Boundaries
//! - Invalid or missing JSON payloads silently yield empty collections so Wayland output
//!   fallbacks still succeed.
//! - Windows smaller than `8x8` logical px (or clipping below `8x8` against their output)
//!   are discarded; floating windows missing explicit coordinates receive a centered,
//!   output-clamped fallback rectangle.

use std::collections::{BTreeMap, HashMap};

use niridesk_wayland::OutputInfo;

use super::super::types::{
    NiriOutputRaw, NiriWindowLayoutRaw, NiriWindowRaw, NiriWorkspaceRaw, RectF, SnapTarget,
    SnapTargetKind,
};
use super::scrolling_strip::reconstruct_scrolling_strip_targets;

/// Minimum logical width and height required for explicit window targets.
const MIN_EXPLICIT_WINDOW_DIM_PX: f64 = 8.0;

/// Minimum logical output scale floor guarding against zero/negative metadata.
const MIN_OUTPUT_SCALE: f64 = 0.25;

/// Parse raw Niri JSON payloads and merge with Wayland output fallbacks into unsorted snap targets.
pub(super) fn parse_niri_targets(
    outputs_json: Option<&str>,
    workspaces_json: Option<&str>,
    windows_json: Option<&str>,
    fallback_outputs: &[OutputInfo],
) -> Vec<SnapTarget> {
    let output_rects = parse_output_rects(outputs_json, fallback_outputs);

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
        let Some(output_name) =
            resolve_window_output(win, &active_ws_output, primary_output_name.as_deref())
        else {
            continue;
        };

        let Some(&(out_rect, _)) = output_rects.get(&output_name) else {
            continue;
        };

        let (win_w, win_h) = resolve_window_size(&win.layout);
        if win_w < MIN_EXPLICIT_WINDOW_DIM_PX || win_h < MIN_EXPLICIT_WINDOW_DIM_PX {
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
                && clipped.width >= MIN_EXPLICIT_WINDOW_DIM_PX
                && clipped.height >= MIN_EXPLICIT_WINDOW_DIM_PX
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

    targets
}

/// Build the logical output rect table from Niri JSON (map or array form) plus Wayland fallbacks.
fn parse_output_rects(
    outputs_json: Option<&str>,
    fallback_outputs: &[OutputInfo],
) -> BTreeMap<String, (RectF, f64)> {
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
                            log.scale.max(MIN_OUTPUT_SCALE),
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
                            log.scale.max(MIN_OUTPUT_SCALE),
                        ),
                    );
                }
            }
        }
    }

    // Fill in any missing outputs from Wayland discovery without overriding Niri metadata.
    for o in fallback_outputs {
        output_rects.entry(o.name.clone()).or_insert_with(|| {
            (
                RectF::new(
                    f64::from(o.logical_x),
                    f64::from(o.logical_y),
                    f64::from(o.logical_width),
                    f64::from(o.logical_height),
                ),
                o.scale.max(MIN_OUTPUT_SCALE),
            )
        });
    }

    output_rects
}

/// Map a window to its owning active output, skipping windows on inactive workspaces.
fn resolve_window_output(
    win: &NiriWindowRaw,
    active_ws_output: &HashMap<u64, String>,
    primary_output_name: Option<&str>,
) -> Option<String> {
    if let Some(ws_id) = win.workspace_id {
        if !active_ws_output.is_empty() {
            // Window is on a non-active workspace when absent from `active_ws_output`.
            active_ws_output.get(&ws_id).cloned()
        } else {
            primary_output_name.map(str::to_string)
        }
    } else {
        primary_output_name.map(str::to_string)
    }
}

/// Resolve non-negative logical window dimensions, preferring `window_size` over `tile_size`.
pub(super) fn resolve_window_size(layout: &NiriWindowLayoutRaw) -> (f64, f64) {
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

/// Strip canonical Bidi/format and C0/DEL/C1 control characters from window metadata,
/// mapping whitespace (including whitespace controls like `\n`/`\t`/NEL) to `' '` first so
/// adjacent tokens never fuse, then trimming surrounding spaces.
fn sanitize_window_label(raw: &str) -> String {
    raw.chars()
        .filter_map(|ch| {
            if ch.is_whitespace() {
                Some(' ')
            } else if ch.is_control() || crate::sanitize::is_bidi_or_invisible_format(ch) {
                None
            } else {
                Some(ch)
            }
        })
        .collect::<String>()
        .trim()
        .to_string()
}

/// Build a [`SnapTarget`] for a Niri window with sanitized title -> app_id -> `"Window"` fallback.
pub(super) fn make_window_target(win: &NiriWindowRaw, output_name: &str, rect: RectF) -> SnapTarget {
    let app_id = win
        .app_id
        .as_deref()
        .map(sanitize_window_label)
        .filter(|s| !s.is_empty());
    let label = win
        .title
        .as_deref()
        .map(sanitize_window_label)
        .filter(|s| !s.is_empty())
        .or_else(|| app_id.clone())
        .unwrap_or_else(|| "Window".to_string());
    SnapTarget {
        id: format!("window:{}", win.id),
        kind: if win.is_floating {
            SnapTargetKind::FloatingWindow
        } else {
            SnapTargetKind::TiledWindow
        },
        label,
        app_id,
        output_name: Some(output_name.to_string()),
        rect,
        is_focused: win.is_focused,
    }
}
