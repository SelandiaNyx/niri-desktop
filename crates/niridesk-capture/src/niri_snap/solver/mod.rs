//! Magnetic hover/drag snap solver facade and public entry points.
//!
//! ## What This Module Owns
//! - [`SnapSolver`] public API surface: construction from targets, Wayland outputs, Niri JSON,
//!   or live IPC, plus hover lookup, focused-window lookup, point snapping, and drag snapping.
//! - Deterministic target priority sorting (`FloatingWindow > TiledWindow > Output`, focused
//!   first, smallest area first).
//!
//! ## Submodules
//! - `json_ingest`: Niri 26.04 JSON parsing, workspace filtering, and window rect resolution.
//! - `scrolling_strip`: Fallback scrolling-column geometry when `tile_pos_in_workspace_view` is null.
//! - `magnetism`: Edge collection, alignment guide emission, and threshold snapping math.

mod json_ingest;
mod magnetism;
mod scrolling_strip;

#[cfg(test)]
mod tests;

use niridesk_wayland::OutputInfo;

use super::ipc_query::fetch_live_niri_jsons;
use super::types::{DragSnapResult, RectF, SnapGuides, SnapTarget, SnapTargetKind};

/// Magnetic snap solver holding all active windows and monitor bounds.
#[derive(Debug, Clone, Default)]
pub struct SnapSolver {
    pub targets: Vec<SnapTarget>,
}

/// Map non-finite areas (`NaN`, `±Inf`) to `+Inf` so ascending `total_cmp` enforces a
/// strict total order and driftsort never panics.
#[inline]
fn finite_or_inf(area: f64) -> f64 {
    if area.is_finite() {
        area
    } else {
        f64::INFINITY
    }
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
                    finite_or_inf(a.rect.area()).total_cmp(&finite_or_inf(b.rect.area()))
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
        let targets = json_ingest::parse_niri_targets(
            outputs_json,
            workspaces_json,
            windows_json,
            fallback_outputs,
        );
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

    /// Snap a single cursor point `(x, y)` to the nearest window or monitor edge within `threshold`.
    pub fn snap_point(&self, x: f64, y: f64, threshold: f64) -> (f64, f64, SnapGuides) {
        magnetism::snap_point(&self.targets, x, y, threshold)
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
        magnetism::snap_drag_rect(
            &self.targets,
            anchor_x,
            anchor_y,
            curr_x,
            curr_y,
            threshold,
            enabled,
        )
    }
}
