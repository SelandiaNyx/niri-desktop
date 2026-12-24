//! Geometry primitives, magnetic snap target/guide models, and Niri 26.04 raw JSON schemas.
//!
//! ## What This Module Owns
//! - `RectF`, `SnapTargetKind`, `SnapTarget`, `SnapGuides`, `DragSnapResult`.
//! - Deserialization types matching Niri `outputs`, `workspaces`, and `windows` JSON payloads.
//!
//! ## What This Module Does NOT Own
//! - IPC transport (`ipc_query`) or edge-snapping algorithms (`solver`).

use niridesk_wayland::CaptureRegion;
use serde::{Deserialize, Serialize};

/// Default magnetic edge snapping radius in logical pixels.
pub const DEFAULT_SNAP_THRESHOLD_PX: f64 = 12.0;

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
    pub(super) const fn priority(self) -> u8 {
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
pub(super) struct NiriLogicalOutputRaw {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
    #[serde(default = "default_scale")]
    pub scale: f64,
}

fn default_scale() -> f64 {
    1.0
}

#[derive(Debug, Clone, Deserialize)]
pub(super) struct NiriOutputRaw {
    pub name: String,
    #[serde(default)]
    pub logical: Option<NiriLogicalOutputRaw>,
}

#[derive(Debug, Clone, Deserialize)]
pub(super) struct NiriWorkspaceRaw {
    pub id: u64,
    #[serde(default)]
    pub output: Option<String>,
    #[serde(default)]
    pub is_active: bool,
    #[serde(default)]
    pub is_focused: bool,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub(super) struct NiriWindowLayoutRaw {
    #[serde(default)]
    pub pos_in_scrolling_layout: Option<[usize; 2]>,
    #[serde(default)]
    pub tile_size: [f64; 2],
    #[serde(default)]
    pub window_size: [i32; 2],
    #[serde(default)]
    pub tile_pos_in_workspace_view: Option<[f64; 2]>,
    #[serde(default)]
    pub window_offset_in_tile: [f64; 2],
}

#[derive(Debug, Clone, Deserialize)]
pub(super) struct NiriWindowRaw {
    pub id: u64,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub app_id: Option<String>,
    #[serde(default)]
    pub workspace_id: Option<u64>,
    #[serde(default)]
    pub is_focused: bool,
    #[serde(default)]
    pub is_floating: bool,
    #[serde(default)]
    pub layout: NiriWindowLayoutRaw,
}
