//! Pure-Rust vector annotation engine, pixel-level privacy redaction (Pixelate Mosaic & Separable
//! Box Blur), hit-testing/selection, PangoCairo text shaping, and full Undo/Redo stack rendered
//! onto Cairo `ImageSurface`.
//!
//! Owns vector annotation geometry, curated swatch palettes (with strict single-language `zh_CN`
//! / `en_US` labels), irreversible pixel redaction kernels, and safe `libpangocairo-1.0` FFI
//! wrappers (including OpenType tabular numerals `"tnum" 1`). Does NOT own GTK4 windowing, layer
//! shell lifecycle, or Wayland screencopy (`overlay.rs`, `output.rs`).

use std::f64::consts::PI;

use cairo::{Context, Format, ImageSurface, LineCap, LineJoin, Operator};
use glib::translate::{FromGlibPtrFull, ToGlibPtr};
use pango::{AttrFontFeatures, AttrList, FontDescription, Weight};
use serde::{Deserialize, Serialize};

use crate::error::CaptureError;
use crate::niri_snap::RectF;

// Direct FFI to libpangocairo-1.0 (linked automatically via gtk4/pango) for crisp CJK + Latin text.
unsafe extern "C" {
    fn pango_cairo_create_layout(cr: *mut cairo::ffi::cairo_t) -> *mut pango::ffi::PangoLayout;
    fn pango_cairo_update_layout(cr: *mut cairo::ffi::cairo_t, layout: *mut pango::ffi::PangoLayout);
    fn pango_cairo_show_layout(cr: *mut cairo::ffi::cairo_t, layout: *mut pango::ffi::PangoLayout);
}

/// 2D point in logical selection-local coordinates.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct Point {
    pub x: f64,
    pub y: f64,
}

impl Point {
    pub const fn new(x: f64, y: f64) -> Self {
        Self { x, y }
    }

    pub fn dist(self, other: Self) -> f64 {
        (self.x - other.x).hypot(self.y - other.y)
    }
}

/// Straight sRGBA color used for vector annotations.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Rgba {
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub a: u8,
}

impl Rgba {
    pub const fn rgb(r: u8, g: u8, b: u8) -> Self {
        Self { r, g, b, a: 255 }
    }

    pub const fn new(r: u8, g: u8, b: u8, a: u8) -> Self {
        Self { r, g, b, a }
    }

    pub fn from_design_rgb(rgb: niridesk_design::Rgb) -> Self {
        Self::rgb(rgb.r, rgb.g, rgb.b)
    }

    pub const fn to_design_rgb(self) -> niridesk_design::Rgb {
        niridesk_design::Rgb::new(self.r, self.g, self.b)
    }

    pub fn to_hex(self) -> String {
        format!("#{:02x}{:02x}{:02x}", self.r, self.g, self.b)
    }

    pub fn to_cairo(self) -> (f64, f64, f64, f64) {
        (
            f64::from(self.r) / 255.0,
            f64::from(self.g) / 255.0,
            f64::from(self.b) / 255.0,
            f64::from(self.a) / 255.0,
        )
    }

    /// Relative luminance for picking high-contrast badge foregrounds (white vs ink).
    pub fn is_light(self) -> bool {
        let lum = 0.2126 * f64::from(self.r) + 0.7152 * f64::from(self.g) + 0.0722 * f64::from(self.b);
        lum > 155.0
    }
}

/// High-visibility curated annotation color swatches (plus theme accent prepended at runtime).
pub const ANNOTATION_SWATCHES: [(&str, Rgba); 8] = [
    ("Crimson", Rgba::rgb(239, 68, 68)),
    ("Amber", Rgba::rgb(245, 158, 11)),
    ("Gold", Rgba::rgb(250, 204, 21)),
    ("Emerald", Rgba::rgb(16, 185, 129)),
    ("Miku Cyan", Rgba::rgb(57, 197, 187)),
    ("Cobalt", Rgba::rgb(59, 130, 246)),
    ("Violet", Rgba::rgb(168, 85, 247)),
    ("Snow", Rgba::rgb(248, 250, 252)),
];

/// Pure Simplified Chinese tooltip labels aligned 1-to-1 with [`ANNOTATION_SWATCHES`] so `zh_CN`
/// color swatch tooltips pass strict `validate_single_language_copy` without English leaks.
pub const ANNOTATION_SWATCH_LABELS_ZH: [&str; 8] = [
    "绯红",
    "琥珀",
    "明黄",
    "翠绿",
    "初音青",
    "钴蓝",
    "紫罗兰",
    "雪白",
];

/// Return the pure single-language tooltip label for the swatch at `index` in [`ANNOTATION_SWATCHES`].
pub fn localized_swatch_label(index: usize, en_fallback: &str, is_zh: bool) -> String {
    if is_zh {
        ANNOTATION_SWATCH_LABELS_ZH
            .get(index)
            .copied()
            .unwrap_or("标注色")
            .to_string()
    } else {
        en_fallback.to_string()
    }
}

/// Curated stroke width presets in logical pixels.
pub const STROKE_WIDTH_PRESETS: [f64; 4] = [2.0, 4.0, 7.0, 11.0];

/// Active interactive annotation tool.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolKind {
    Select,
    Rectangle,
    Ellipse,
    #[default]
    Arrow,
    Pen,
    Highlighter,
    Pixelate,
    Blur,
    Callout,
    Text,
}

impl ToolKind {
    pub const ALL: [Self; 10] = [
        Self::Select,
        Self::Rectangle,
        Self::Ellipse,
        Self::Arrow,
        Self::Pen,
        Self::Highlighter,
        Self::Pixelate,
        Self::Blur,
        Self::Callout,
        Self::Text,
    ];

    pub const fn shortcut_key(self) -> char {
        match self {
            Self::Select => 'V',
            Self::Rectangle => 'R',
            Self::Ellipse => 'E',
            Self::Arrow => 'A',
            Self::Pen => 'P',
            Self::Highlighter => 'H',
            Self::Pixelate => 'X',
            Self::Blur => 'B',
            Self::Callout => 'N',
            Self::Text => 'T',
        }
    }

    pub const fn label(self, is_zh: bool) -> &'static str {
        match (self, is_zh) {
            (Self::Select, true) => "选择",
            (Self::Rectangle, true) => "矩形",
            (Self::Ellipse, true) => "椭圆",
            (Self::Arrow, true) => "箭头",
            (Self::Pen, true) => "画笔",
            (Self::Highlighter, true) => "荧光笔",
            (Self::Pixelate, true) => "马赛克",
            (Self::Blur, true) => "模糊",
            (Self::Callout, true) => "序号",
            (Self::Text, true) => "文字",
            (Self::Select, false) => "Select",
            (Self::Rectangle, false) => "Rect",
            (Self::Ellipse, false) => "Ellipse",
            (Self::Arrow, false) => "Arrow",
            (Self::Pen, false) => "Pen",
            (Self::Highlighter, false) => "Highlight",
            (Self::Pixelate, false) => "Mosaic",
            (Self::Blur, false) => "Blur",
            (Self::Callout, false) => "Callout",
            (Self::Text, false) => "Text",
        }
    }

    pub const fn icon_glyph(self) -> &'static str {
        match self {
            Self::Select => "↖",
            Self::Rectangle => "▭",
            Self::Ellipse => "◯",
            Self::Arrow => "↗",
            Self::Pen => "✎",
            Self::Highlighter => "🖍",
            Self::Pixelate => "▦",
            Self::Blur => "◌",
            Self::Callout => "①",
            Self::Text => "T",
        }
    }
}

/// Privacy redaction algorithm applied directly to underlying image pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RedactionMode {
    /// Irreversible mosaic block averaging (`block_size` in logical pixels, clamped to `>= 4`).
    Pixelate { block_size: u32 },
    /// Irreversible 3-pass separable box blur (`radius` in logical pixels, clamped to `>= 2`).
    Blur { radius: u32 },
}

/// Concrete vector or pixel-redaction annotation shape.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum AnnotationShape {
    Rectangle {
        rect: RectF,
        color: Rgba,
        stroke_width: f64,
        filled: bool,
    },
    Ellipse {
        rect: RectF,
        color: Rgba,
        stroke_width: f64,
        filled: bool,
    },
    Arrow {
        start: Point,
        end: Point,
        color: Rgba,
        stroke_width: f64,
    },
    Pen {
        points: Vec<Point>,
        color: Rgba,
        stroke_width: f64,
    },
    Highlighter {
        points: Vec<Point>,
        color: Rgba,
        stroke_width: f64,
    },
    Redaction {
        rect: RectF,
        mode: RedactionMode,
    },
    Callout {
        number: u32,
        center: Point,
        tail: Option<Point>,
        radius: f64,
        color: Rgba,
    },
    Text {
        anchor: Point,
        text: String,
        font_size: f64,
        color: Rgba,
        background_pill: bool,
    },
}

/// Stored annotation item with monotonic ID.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AnnotationItem {
    pub id: u64,
    pub shape: AnnotationShape,
}

impl AnnotationItem {
    /// Compute logical axis-aligned bounding box for selection handles and hit-testing.
    pub fn bounds(&self) -> RectF {
        match &self.shape {
            AnnotationShape::Rectangle { rect, .. }
            | AnnotationShape::Ellipse { rect, .. }
            | AnnotationShape::Redaction { rect, .. } => *rect,
            AnnotationShape::Arrow {
                start,
                end,
                stroke_width,
                ..
            } => {
                let pad = (stroke_width * 2.5).max(8.0);
                let r = RectF::from_points(start.x, start.y, end.x, end.y);
                RectF::new(r.x - pad, r.y - pad, r.width + pad * 2.0, r.height + pad * 2.0)
            }
            AnnotationShape::Pen {
                points,
                stroke_width,
                ..
            }
            | AnnotationShape::Highlighter {
                points,
                stroke_width,
                ..
            } => {
                if points.is_empty() {
                    return RectF::default();
                }
                let mut min_x = f64::INFINITY;
                let mut min_y = f64::INFINITY;
                let mut max_x = f64::NEG_INFINITY;
                let mut max_y = f64::NEG_INFINITY;
                for p in points {
                    min_x = min_x.min(p.x);
                    min_y = min_y.min(p.y);
                    max_x = max_x.max(p.x);
                    max_y = max_y.max(p.y);
                }
                let pad = (*stroke_width * 0.6).max(6.0);
                RectF::new(
                    min_x - pad,
                    min_y - pad,
                    (max_x - min_x) + pad * 2.0,
                    (max_y - min_y) + pad * 2.0,
                )
            }
            AnnotationShape::Callout {
                center,
                tail,
                radius,
                ..
            } => {
                let mut min_x = center.x - radius;
                let mut min_y = center.y - radius;
                let mut max_x = center.x + radius;
                let mut max_y = center.y + radius;
                if let Some(t) = tail {
                    min_x = min_x.min(t.x);
                    min_y = min_y.min(t.y);
                    max_x = max_x.max(t.x);
                    max_y = max_y.max(t.y);
                }
                RectF::new(min_x, min_y, max_x - min_x, max_y - min_y)
            }
            AnnotationShape::Text {
                anchor,
                text,
                font_size,
                ..
            } => {
                let est_w = (text.chars().count().max(1) as f64) * (*font_size * 0.65) + 16.0;
                let est_h = *font_size * 1.45 + 10.0;
                RectF::new(anchor.x - 6.0, anchor.y - 4.0, est_w, est_h)
            }
        }
    }

    /// Test whether a logical point `(pt.x, pt.y)` hits this annotation item.
    pub fn hit_test(&self, pt: Point, tolerance: f64) -> bool {
        let tol = tolerance.max(6.0);
        match &self.shape {
            AnnotationShape::Rectangle { rect, filled, .. } => {
                if *filled {
                    return rect.contains_point(pt.x, pt.y);
                }
                let outer = RectF::new(
                    rect.x - tol,
                    rect.y - tol,
                    rect.width + tol * 2.0,
                    rect.height + tol * 2.0,
                );
                let inner = RectF::new(
                    rect.x + tol,
                    rect.y + tol,
                    (rect.width - tol * 2.0).max(0.0),
                    (rect.height - tol * 2.0).max(0.0),
                );
                outer.contains_point(pt.x, pt.y) && !inner.contains_point(pt.x, pt.y)
            }
            AnnotationShape::Ellipse { rect, filled, .. } => {
                let rx = (rect.width * 0.5).max(1.0);
                let ry = (rect.height * 0.5).max(1.0);
                let cx = rect.x + rx;
                let cy = rect.y + ry;
                let nx = (pt.x - cx) / rx;
                let ny = (pt.y - cy) / ry;
                let d = nx.hypot(ny);
                if *filled {
                    d <= 1.05
                } else {
                    let ring_tol = (tol / rx.min(ry)).clamp(0.08, 0.45);
                    (d - 1.0).abs() <= ring_tol
                }
            }
            AnnotationShape::Arrow {
                start,
                end,
                stroke_width,
                ..
            } => dist_to_segment(pt, *start, *end) <= (tol + stroke_width * 0.5),
            AnnotationShape::Pen {
                points,
                stroke_width,
                ..
            }
            | AnnotationShape::Highlighter {
                points,
                stroke_width,
                ..
            } => {
                let hit_r = tol + stroke_width * 0.5;
                if points.len() == 1 {
                    return pt.dist(points[0]) <= hit_r;
                }
                points
                    .windows(2)
                    .any(|seg| dist_to_segment(pt, seg[0], seg[1]) <= hit_r)
            }
            AnnotationShape::Redaction { rect, .. } => rect.contains_point(pt.x, pt.y),
            AnnotationShape::Callout { center, radius, .. } => pt.dist(*center) <= radius + tol,
            AnnotationShape::Text { .. } => self.bounds().contains_point(pt.x, pt.y),
        }
    }

    /// Translate the annotation by logical offset `(dx, dy)`.
    pub fn translate(&mut self, dx: f64, dy: f64) {
        match &mut self.shape {
            AnnotationShape::Rectangle { rect, .. }
            | AnnotationShape::Ellipse { rect, .. }
            | AnnotationShape::Redaction { rect, .. } => {
                rect.x += dx;
                rect.y += dy;
            }
            AnnotationShape::Arrow { start, end, .. } => {
                start.x += dx;
                start.y += dy;
                end.x += dx;
                end.y += dy;
            }
            AnnotationShape::Pen { points, .. } | AnnotationShape::Highlighter { points, .. } => {
                for p in points {
                    p.x += dx;
                    p.y += dy;
                }
            }
            AnnotationShape::Callout { center, tail, .. } => {
                center.x += dx;
                center.y += dy;
                if let Some(t) = tail {
                    t.x += dx;
                    t.y += dy;
                }
            }
            AnnotationShape::Text { anchor, .. } => {
                anchor.x += dx;
                anchor.y += dy;
            }
        }
    }
}

/// Stateful vector annotation document with full Undo/Redo history (`Ctrl+Z`/`Ctrl+Y`).
#[derive(Debug, Clone, Default)]
pub struct AnnotationDocument {
    items: Vec<AnnotationItem>,
    selected_index: Option<usize>,
    undo_stack: Vec<Vec<AnnotationItem>>,
    redo_stack: Vec<Vec<AnnotationItem>>,
    next_id: u64,
}

impl AnnotationDocument {
    pub fn new() -> Self {
        Self {
            items: Vec::new(),
            selected_index: None,
            undo_stack: Vec::new(),
            redo_stack: Vec::new(),
            next_id: 1,
        }
    }

    pub fn items(&self) -> &[AnnotationItem] {
        &self.items
    }

    pub fn len(&self) -> usize {
        self.items.len()
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    pub fn selected_index(&self) -> Option<usize> {
        self.selected_index
    }

    pub fn select(&mut self, index: Option<usize>) {
        self.selected_index = index.filter(|&i| i < self.items.len());
    }

    pub fn can_undo(&self) -> bool {
        !self.undo_stack.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo_stack.is_empty()
    }

    /// Snapshot current items onto the undo stack prior to an interactive move or edit.
    pub fn snapshot_for_undo(&mut self) {
        self.undo_stack.push(self.items.clone());
        self.redo_stack.clear();
    }

    /// Append a new annotation item, recording an undo checkpoint and clearing redo history.
    pub fn push(&mut self, shape: AnnotationShape) -> u64 {
        self.snapshot_for_undo();
        let id = self.next_id;
        self.next_id += 1;
        self.items.push(AnnotationItem { id, shape });
        self.selected_index = Some(self.items.len() - 1);
        id
    }

    /// Translate the currently selected item without pushing an extra undo entry (call
    /// [`Self::snapshot_for_undo`] once on drag start).
    pub fn translate_selected(&mut self, dx: f64, dy: f64) -> bool {
        if let Some(idx) = self.selected_index
            && let Some(item) = self.items.get_mut(idx)
        {
            item.translate(dx, dy);
            return true;
        }
        false
    }

    /// Delete the currently selected annotation item (undoable).
    pub fn delete_selected(&mut self) -> bool {
        let Some(idx) = self.selected_index else {
            return false;
        };
        if idx >= self.items.len() {
            self.selected_index = None;
            return false;
        }
        self.snapshot_for_undo();
        self.items.remove(idx);
        self.selected_index = None;
        true
    }

    /// Remove all annotations (undoable).
    pub fn clear(&mut self) {
        if self.items.is_empty() {
            return;
        }
        self.snapshot_for_undo();
        self.items.clear();
        self.selected_index = None;
    }

    /// Undo the most recent document change (`Ctrl+Z`).
    pub fn undo(&mut self) -> bool {
        let Some(prev) = self.undo_stack.pop() else {
            return false;
        };
        self.redo_stack.push(std::mem::replace(&mut self.items, prev));
        self.selected_index = None;
        true
    }

    /// Redo the most recently undone change (`Ctrl+Y` / `Ctrl+Shift+Z`).
    pub fn redo(&mut self) -> bool {
        let Some(next) = self.redo_stack.pop() else {
            return false;
        };
        self.undo_stack.push(std::mem::replace(&mut self.items, next));
        self.selected_index = None;
        true
    }

    /// Hit-test from topmost annotation downward, returning the matched item index.
    pub fn hit_test_topmost(&self, pt: Point, tolerance: f64) -> Option<usize> {
        for (idx, item) in self.items.iter().enumerate().rev() {
            if item.hit_test(pt, tolerance) {
                return Some(idx);
            }
        }
        None
    }

    /// Compute the next sequential numbered callout index (`1, 2, 3, ...`).
    pub fn next_callout_number(&self) -> u32 {
        self.items
            .iter()
            .filter_map(|item| match item.shape {
                AnnotationShape::Callout { number, .. } => Some(number),
                _ => None,
            })
            .max()
            .unwrap_or(0)
            + 1
    }

    /// Returns `true` if any item in the document is a pixel-level redaction.
    pub fn has_redactions(&self) -> bool {
        self.items
            .iter()
            .any(|item| matches!(item.shape, AnnotationShape::Redaction { .. }))
    }
}

// ============================================================================
// Pixel-Level Privacy Redaction (Mosaic Pixelate & 3-Pass Separable Box Blur)
// ============================================================================

/// Clamp a floating logical rect mapped into physical pixel coordinates to `(x, y, w, h)`.
fn map_rect_to_physical(
    rect: RectF,
    logical_w: f64,
    logical_h: f64,
    surf_w: i32,
    surf_h: i32,
) -> Option<(usize, usize, usize, usize, f64)> {
    if surf_w <= 0 || surf_h <= 0 || logical_w <= 0.0 || logical_h <= 0.0 {
        return None;
    }
    let sx = f64::from(surf_w) / logical_w;
    let sy = f64::from(surf_h) / logical_h;

    let x0 = (rect.x * sx).floor().clamp(0.0, f64::from(surf_w)) as usize;
    let y0 = (rect.y * sy).floor().clamp(0.0, f64::from(surf_h)) as usize;
    let x1 = (rect.right() * sx).ceil().clamp(0.0, f64::from(surf_w)) as usize;
    let y1 = (rect.bottom() * sy).ceil().clamp(0.0, f64::from(surf_h)) as usize;
    if x1 <= x0 || y1 <= y0 {
        return None;
    }
    Some((x0, y0, x1 - x0, y1 - y0, (sx + sy) * 0.5))
}

/// Apply irreversible mosaic pixelation directly onto an `ARgb32`/`Rgb24` Cairo `ImageSurface`.
pub fn apply_pixelate_region(
    surface: &mut ImageSurface,
    x: usize,
    y: usize,
    width: usize,
    height: usize,
    block_size: usize,
) -> Result<(), CaptureError> {
    let surf_w = surface.width().max(0) as usize;
    let surf_h = surface.height().max(0) as usize;
    let stride = surface.stride().max(0) as usize;
    if x >= surf_w || y >= surf_h || width == 0 || height == 0 {
        return Ok(());
    }
    let end_x = (x + width).min(surf_w);
    let end_y = (y + height).min(surf_h);
    let blk = block_size.max(2);

    surface.flush();
    {
        let mut data = surface.data()?;
        let mut by = y;
        while by < end_y {
            let tile_y1 = (by + blk).min(end_y);
            let mut bx = x;
            while bx < end_x {
                let tile_x1 = (bx + blk).min(end_x);
                let mut sum_b: u64 = 0;
                let mut sum_g: u64 = 0;
                let mut sum_r: u64 = 0;
                let mut sum_a: u64 = 0;
                let mut count: u64 = 0;

                for py in by..tile_y1 {
                    let row_off = py * stride;
                    for px in bx..tile_x1 {
                        let idx = row_off + px * 4;
                        sum_b += u64::from(data[idx]);
                        sum_g += u64::from(data[idx + 1]);
                        sum_r += u64::from(data[idx + 2]);
                        sum_a += u64::from(data[idx + 3]);
                        count += 1;
                    }
                }

                if let (Some(b), Some(g), Some(r), Some(a)) = (
                    sum_b.checked_div(count),
                    sum_g.checked_div(count),
                    sum_r.checked_div(count),
                    sum_a.checked_div(count),
                ) {
                    let avg = [b as u8, g as u8, r as u8, a as u8];
                    for py in by..tile_y1 {
                        let row_off = py * stride;
                        for px in bx..tile_x1 {
                            let idx = row_off + px * 4;
                            data[idx..idx + 4].copy_from_slice(&avg);
                        }
                    }
                }
                bx = tile_x1;
            }
            by = tile_y1;
        }
    }
    surface.mark_dirty();
    Ok(())
}

/// Apply irreversible 3-pass separable box blur directly onto an `ARgb32`/`Rgb24` Cairo `ImageSurface`.
pub fn apply_blur_region(
    surface: &mut ImageSurface,
    x: usize,
    y: usize,
    width: usize,
    height: usize,
    radius: usize,
) -> Result<(), CaptureError> {
    let surf_w = surface.width().max(0) as usize;
    let surf_h = surface.height().max(0) as usize;
    let stride = surface.stride().max(0) as usize;
    if x >= surf_w || y >= surf_h || width == 0 || height == 0 {
        return Ok(());
    }
    let end_x = (x + width).min(surf_w);
    let end_y = (y + height).min(surf_h);
    let rw = end_x - x;
    let rh = end_y - y;
    let rad = radius.clamp(1, 64);

    surface.flush();
    {
        let mut data = surface.data()?;
        let mut buf = vec![0_u8; rw * rh * 4];
        let mut tmp = vec![0_u8; rw * rh * 4];

        for py in 0..rh {
            let src_start = (y + py) * stride + x * 4;
            let dst_start = py * rw * 4;
            buf[dst_start..dst_start + rw * 4].copy_from_slice(&data[src_start..src_start + rw * 4]);
        }

        // 3 separable horizontal + vertical box passes closely approximate a Gaussian blur.
        let win = (rad * 2 + 1) as u32;
        for _ in 0..3 {
            // Horizontal pass: buf -> tmp
            for row in 0..rh {
                let row_base = row * rw * 4;
                let mut acc = [0_u32; 4];
                for dx in -(rad as isize)..=(rad as isize) {
                    let sx = dx.clamp(0, (rw - 1) as isize) as usize;
                    let off = row_base + sx * 4;
                    for c in 0..4 {
                        acc[c] += u32::from(buf[off + c]);
                    }
                }
                for col in 0..rw {
                    let dst = row_base + col * 4;
                    for c in 0..4 {
                        tmp[dst + c] = (acc[c] / win) as u8;
                    }
                    let add_x = (col + rad + 1).min(rw - 1);
                    let sub_x = col.saturating_sub(rad);
                    let add_off = row_base + add_x * 4;
                    let sub_off = row_base + sub_x * 4;
                    for c in 0..4 {
                        acc[c] = acc[c] + u32::from(buf[add_off + c]) - u32::from(buf[sub_off + c]);
                    }
                }
            }

            // Vertical pass: tmp -> buf
            for col in 0..rw {
                let mut acc = [0_u32; 4];
                for dy in -(rad as isize)..=(rad as isize) {
                    let sy = dy.clamp(0, (rh - 1) as isize) as usize;
                    let off = (sy * rw + col) * 4;
                    for c in 0..4 {
                        acc[c] += u32::from(tmp[off + c]);
                    }
                }
                for row in 0..rh {
                    let dst = (row * rw + col) * 4;
                    for c in 0..4 {
                        buf[dst + c] = (acc[c] / win) as u8;
                    }
                    let add_y = (row + rad + 1).min(rh - 1);
                    let sub_y = row.saturating_sub(rad);
                    let add_off = (add_y * rw + col) * 4;
                    let sub_off = (sub_y * rw + col) * 4;
                    for c in 0..4 {
                        acc[c] = acc[c] + u32::from(tmp[add_off + c]) - u32::from(tmp[sub_off + c]);
                    }
                }
            }
        }

        for py in 0..rh {
            let src_start = py * rw * 4;
            let dst_start = (y + py) * stride + x * 4;
            data[dst_start..dst_start + rw * 4].copy_from_slice(&buf[src_start..src_start + rw * 4]);
        }
    }
    surface.mark_dirty();
    Ok(())
}

// ============================================================================
// Cairo Vector Painting & High-DPI Compositing
// ============================================================================

/// Clone a Cairo `ImageSurface` and apply all pixel-level redactions from `items` (plus an optional
/// in-progress draft redaction) onto the returned surface.
pub fn build_redacted_base_surface(
    base: &ImageSurface,
    items: &[AnnotationItem],
    draft_redaction: Option<(RectF, RedactionMode)>,
    logical_w: f64,
    logical_h: f64,
) -> Result<ImageSurface, CaptureError> {
    let w = base.width();
    let h = base.height();
    let mut out = ImageSurface::create(Format::ARgb32, w, h)?;
    {
        let cr = Context::new(&out)?;
        cr.set_operator(Operator::Source);
        cr.set_source_surface(base, 0.0, 0.0)?;
        cr.paint()?;
    }

    for item in items {
        if let AnnotationShape::Redaction { rect, mode } = item.shape {
            apply_redaction_shape(&mut out, rect, mode, logical_w, logical_h)?;
        }
    }
    if let Some((rect, mode)) = draft_redaction {
        apply_redaction_shape(&mut out, rect, mode, logical_w, logical_h)?;
    }

    Ok(out)
}

fn apply_redaction_shape(
    surface: &mut ImageSurface,
    rect: RectF,
    mode: RedactionMode,
    logical_w: f64,
    logical_h: f64,
) -> Result<(), CaptureError> {
    let Some((px, py, pw, ph, avg_scale)) =
        map_rect_to_physical(rect, logical_w, logical_h, surface.width(), surface.height())
    else {
        return Ok(());
    };
    match mode {
        RedactionMode::Pixelate { block_size } => {
            let phys_blk = ((f64::from(block_size.max(4)) * avg_scale).round() as usize).max(4);
            apply_pixelate_region(surface, px, py, pw, ph, phys_blk)
        }
        RedactionMode::Blur { radius } => {
            let phys_rad = ((f64::from(radius.max(2)) * avg_scale).round() as usize).max(2);
            apply_blur_region(surface, px, py, pw, ph, phys_rad)
        }
    }
}

/// Paint a single non-redaction vector shape onto a Cairo `Context` in logical selection coordinates.
pub fn paint_annotation_shape(cr: &Context, shape: &AnnotationShape) -> Result<(), CaptureError> {
    cr.save()?;
    match shape {
        AnnotationShape::Rectangle {
            rect,
            color,
            stroke_width,
            filled,
        } => {
            let (r, g, b, a) = color.to_cairo();
            cr.rectangle(rect.x, rect.y, rect.width, rect.height);
            if *filled {
                cr.set_source_rgba(r, g, b, a * 0.25);
                cr.fill_preserve()?;
            }
            cr.set_source_rgba(r, g, b, a);
            cr.set_line_width(*stroke_width);
            cr.set_line_join(LineJoin::Round);
            cr.stroke()?;
        }
        AnnotationShape::Ellipse {
            rect,
            color,
            stroke_width,
            filled,
        } => {
            if rect.width > 0.5 && rect.height > 0.5 {
                let (r, g, b, a) = color.to_cairo();
                let rx = rect.width * 0.5;
                let ry = rect.height * 0.5;
                let cx = rect.x + rx;
                let cy = rect.y + ry;
                cr.save()?;
                cr.translate(cx, cy);
                cr.scale(rx, ry);
                cr.arc(0.0, 0.0, 1.0, 0.0, 2.0 * PI);
                cr.restore()?;
                if *filled {
                    cr.set_source_rgba(r, g, b, a * 0.25);
                    cr.fill_preserve()?;
                }
                cr.set_source_rgba(r, g, b, a);
                cr.set_line_width(*stroke_width);
                cr.stroke()?;
            }
        }
        AnnotationShape::Arrow {
            start,
            end,
            color,
            stroke_width,
        } => {
            let dx = end.x - start.x;
            let dy = end.y - start.y;
            let len = dx.hypot(dy);
            if len > 1.0 {
                let angle = dy.atan2(dx);
                let head_len = (stroke_width * 4.2).clamp(14.0, (len * 0.55).max(14.0));
                let head_half_angle = 0.44_f64;
                let shaft_end_x = end.x - (head_len * 0.72) * angle.cos();
                let shaft_end_y = end.y - (head_len * 0.72) * angle.sin();

                let (r, g, b, a) = color.to_cairo();
                cr.set_source_rgba(r, g, b, a);
                cr.set_line_width(*stroke_width);
                cr.set_line_cap(LineCap::Round);
                cr.move_to(start.x, start.y);
                cr.line_to(shaft_end_x, shaft_end_y);
                cr.stroke()?;

                let left_x = end.x - head_len * (angle - head_half_angle).cos();
                let left_y = end.y - head_len * (angle - head_half_angle).sin();
                let right_x = end.x - head_len * (angle + head_half_angle).cos();
                let right_y = end.y - head_len * (angle + head_half_angle).sin();

                cr.move_to(end.x, end.y);
                cr.line_to(left_x, left_y);
                cr.line_to(right_x, right_y);
                cr.close_path();
                cr.fill()?;
            }
        }
        AnnotationShape::Pen {
            points,
            color,
            stroke_width,
        } => {
            paint_smooth_polyline(cr, points, *color, *stroke_width, 1.0)?;
        }
        AnnotationShape::Highlighter {
            points,
            color,
            stroke_width,
        } => {
            let wide = (*stroke_width * 3.2).max(14.0);
            paint_smooth_polyline(cr, points, *color, wide, 0.36)?;
        }
        AnnotationShape::Redaction { .. } => {
            // Pixel redactions are already baked directly into the underlying pixel buffer.
        }
        AnnotationShape::Callout {
            number,
            center,
            tail,
            radius,
            color,
        } => {
            let (r, g, b, a) = color.to_cairo();

            // Optional pointer tail wedge extending from circle toward `tail`.
            if let Some(tip) = tail
                && tip.dist(*center) > *radius * 1.1
            {
                let angle = (tip.y - center.y).atan2(tip.x - center.x);
                let perp = angle + PI * 0.5;
                let base_r = radius * 0.45;
                let p1x = center.x + base_r * perp.cos();
                let p1y = center.y + base_r * perp.sin();
                let p2x = center.x - base_r * perp.cos();
                let p2y = center.y - base_r * perp.sin();
                cr.move_to(tip.x, tip.y);
                cr.line_to(p1x, p1y);
                cr.line_to(p2x, p2y);
                cr.close_path();
                cr.set_source_rgba(r, g, b, a);
                cr.fill()?;
            }

            // Subtle drop shadow for separation on bright/dark screenshots.
            cr.arc(center.x, center.y + 1.5, *radius + 1.5, 0.0, 2.0 * PI);
            cr.set_source_rgba(0.0, 0.0, 0.0, 0.38);
            cr.fill()?;

            // Filled badge disk + crisp white/dark ring.
            cr.arc(center.x, center.y, *radius, 0.0, 2.0 * PI);
            cr.set_source_rgba(r, g, b, a);
            cr.fill_preserve()?;
            cr.set_source_rgba(1.0, 1.0, 1.0, 0.92);
            cr.set_line_width(2.0);
            cr.stroke()?;

            // Centered bold number via PangoCairo.
            let label = number.to_string();
            let font_px = (*radius * 1.05).clamp(11.0, 28.0);
            let fg = if color.is_light() {
                Rgba::rgb(15, 23, 32)
            } else {
                Rgba::rgb(255, 255, 255)
            };
            paint_pango_text(cr, &label, *center, font_px, fg, true, true)?;
        }
        AnnotationShape::Text {
            anchor,
            text,
            font_size,
            color,
            background_pill,
        } => {
            if !text.is_empty() {
                paint_text_annotation(cr, *anchor, text, *font_size, *color, *background_pill)?;
            }
        }
    }
    cr.restore()?;
    Ok(())
}

/// Paint dashed selection outline around a selected annotation item (preview-only, never exported).
pub fn paint_selection_highlight(cr: &Context, item: &AnnotationItem, accent: Rgba) -> Result<(), CaptureError> {
    let b = item.bounds();
    let (r, g, b_c, _) = accent.to_cairo();
    cr.save()?;
    cr.rectangle(b.x - 4.0, b.y - 4.0, b.width + 8.0, b.height + 8.0);
    cr.set_source_rgba(r, g, b_c, 0.92);
    cr.set_line_width(1.5);
    cr.set_dash(&[5.0, 4.0], 0.0);
    cr.stroke()?;
    cr.restore()?;
    Ok(())
}

/// Composite all pixel redactions + vector annotations from `doc` onto a fresh full-resolution
/// `cairo::ImageSurface` ready for PNG export or clipboard copy.
pub fn render_annotated_surface(
    base: &ImageSurface,
    doc: &AnnotationDocument,
    logical_w: f64,
    logical_h: f64,
) -> Result<ImageSurface, CaptureError> {
    let out = build_redacted_base_surface(base, doc.items(), None, logical_w, logical_h)?;
    let sx = if logical_w > 0.0 {
        f64::from(out.width()) / logical_w
    } else {
        1.0
    };
    let sy = if logical_h > 0.0 {
        f64::from(out.height()) / logical_h
    } else {
        1.0
    };

    {
        let cr = Context::new(&out)?;
        cr.scale(sx, sy);
        for item in doc.items() {
            paint_annotation_shape(&cr, &item.shape)?;
        }
    }
    out.flush();
    Ok(out)
}

fn paint_smooth_polyline(
    cr: &Context,
    points: &[Point],
    color: Rgba,
    stroke_width: f64,
    alpha_mul: f64,
) -> Result<(), CaptureError> {
    if points.is_empty() {
        return Ok(());
    }
    let (r, g, b, a) = color.to_cairo();
    cr.set_source_rgba(r, g, b, (a * alpha_mul).clamp(0.0, 1.0));
    cr.set_line_width(stroke_width);
    cr.set_line_cap(LineCap::Round);
    cr.set_line_join(LineJoin::Round);

    if points.len() == 1 {
        cr.arc(points[0].x, points[0].y, stroke_width * 0.5, 0.0, 2.0 * PI);
        cr.fill()?;
        return Ok(());
    }

    cr.move_to(points[0].x, points[0].y);
    for i in 1..points.len() {
        let prev = points[i - 1];
        let curr = points[i];
        let mid_x = (prev.x + curr.x) * 0.5;
        let mid_y = (prev.y + curr.y) * 0.5;
        if i == 1 {
            cr.line_to(mid_x, mid_y);
        } else {
            cr.curve_to(prev.x, prev.y, prev.x, prev.y, mid_x, mid_y);
        }
    }
    if let Some(last) = points.last() {
        cr.line_to(last.x, last.y);
    }
    cr.stroke()?;
    Ok(())
}

fn paint_text_annotation(
    cr: &Context,
    anchor: Point,
    text: &str,
    font_size: f64,
    color: Rgba,
    background_pill: bool,
) -> Result<(), CaptureError> {
    let layout = create_pango_layout(cr, text, font_size, true);
    let (pw, ph) = layout.pixel_size();
    let pad_x = 8.0;
    let pad_y = 4.0;

    if background_pill {
        let pill_bg = if color.is_light() {
            (0.07, 0.09, 0.12, 0.80)
        } else {
            (0.97, 0.98, 0.99, 0.86)
        };
        rounded_rect_path(
            cr,
            anchor.x - pad_x,
            anchor.y - pad_y,
            f64::from(pw) + pad_x * 2.0,
            f64::from(ph) + pad_y * 2.0,
            6.0,
        );
        cr.set_source_rgba(pill_bg.0, pill_bg.1, pill_bg.2, pill_bg.3);
        cr.fill()?;
    }

    let (r, g, b, a) = color.to_cairo();
    cr.move_to(anchor.x, anchor.y);
    cr.set_source_rgba(r, g, b, a);
    show_pango_layout(cr, &layout);
    Ok(())
}

fn paint_pango_text(
    cr: &Context,
    text: &str,
    pos: Point,
    font_size: f64,
    color: Rgba,
    bold: bool,
    centered: bool,
) -> Result<(), CaptureError> {
    let layout = create_pango_layout(cr, text, font_size, bold);
    let (pw, ph) = layout.pixel_size();
    let draw_x = if centered { pos.x - f64::from(pw) * 0.5 } else { pos.x };
    let draw_y = if centered { pos.y - f64::from(ph) * 0.5 } else { pos.y };
    let (r, g, b, a) = color.to_cairo();
    cr.move_to(draw_x, draw_y);
    cr.set_source_rgba(r, g, b, a);
    show_pango_layout(cr, &layout);
    Ok(())
}

fn create_pango_layout(cr: &Context, text: &str, font_size_px: f64, bold: bool) -> pango::Layout {
    create_pango_layout_styled(
        cr,
        text,
        "Inter, Noto Sans CJK SC, Sans",
        font_size_px,
        if bold { Weight::Bold } else { Weight::Normal },
        true,
    )
}

/// Create a shaped PangoCairo [`pango::Layout`] using explicit `ResolvedTheme` font families,
/// absolute pixel size, weight, and optional OpenType tabular numerals (`"tnum" 1`).
///
/// Why PangoCairo instead of Cairo's toy font API (`select_font_face` + `show_text`):
/// Cairo's toy API bypasses Fontconfig multi-script fallback chains and renders CJK glyphs as tofu
/// boxes whenever the primary Latin/UI family lacks Han ideographs. PangoCairo shapes CJK, Latin,
/// and mathematical symbols cleanly across arbitrary Arch font stacks and supports OpenType `tnum`
/// so live coordinate/dimension HUD readouts remain rock-steady during drags.
pub(crate) fn create_pango_layout_styled(
    cr: &Context,
    text: &str,
    font_families: &str,
    font_size_px: f64,
    weight: Weight,
    tabular_numerals: bool,
) -> pango::Layout {
    // SAFETY: `cr.to_raw_none()` is a valid `cairo_t*`; `pango_cairo_create_layout` returns a fresh
    // owned `PangoLayout*` wrapped safely via `from_glib_full`.
    let layout = unsafe {
        let raw = pango_cairo_create_layout(cr.to_raw_none());
        pango::Layout::from_glib_full(raw)
    };
    let mut desc = FontDescription::new();
    desc.set_family(font_families);
    desc.set_weight(weight);
    desc.set_absolute_size(font_size_px.clamp(8.0, 96.0) * f64::from(pango::SCALE));
    layout.set_font_description(Some(&desc));
    if tabular_numerals {
        let attrs = AttrList::new();
        attrs.insert(AttrFontFeatures::new("\"tnum\" 1"));
        layout.set_attributes(Some(&attrs));
    }
    layout.set_text(text);
    // SAFETY: Both `cr` and `layout` are valid live pointers.
    unsafe {
        pango_cairo_update_layout(cr.to_raw_none(), layout.to_glib_none().0);
    }
    layout
}

pub(crate) fn show_pango_layout(cr: &Context, layout: &pango::Layout) {
    // SAFETY: Both `cr` and `layout` are valid live pointers. Calling `update_layout` right before
    // `show_layout` keeps Pango metrics synchronized even if the caller transformed `cr` after
    // layout creation.
    unsafe {
        pango_cairo_update_layout(cr.to_raw_none(), layout.to_glib_none().0);
        pango_cairo_show_layout(cr.to_raw_none(), layout.to_glib_none().0);
    }
}

/// Trace a rounded rectangle subpath on `cr` (also reusable by overlay HUD pills).
pub fn rounded_rect_path(cr: &Context, x: f64, y: f64, w: f64, h: f64, radius: f64) {
    let r = radius.clamp(0.0, (w * 0.5).min(h * 0.5));
    cr.new_sub_path();
    cr.arc(x + w - r, y + r, r, -PI * 0.5, 0.0);
    cr.arc(x + w - r, y + h - r, r, 0.0, PI * 0.5);
    cr.arc(x + r, y + h - r, r, PI * 0.5, PI);
    cr.arc(x + r, y + r, r, PI, 1.5 * PI);
    cr.close_path();
}

fn dist_to_segment(p: Point, a: Point, b: Point) -> f64 {
    let dx = b.x - a.x;
    let dy = b.y - a.y;
    let len_sq = dx * dx + dy * dy;
    if len_sq <= f64::EPSILON {
        return p.dist(a);
    }
    let t = (((p.x - a.x) * dx + (p.y - a.y) * dy) / len_sq).clamp(0.0, 1.0);
    let proj = Point::new(a.x + t * dx, a.y + t * dy);
    p.dist(proj)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_checkerboard_surface(w: i32, h: i32) -> ImageSurface {
        let mut surf = ImageSurface::create(Format::ARgb32, w, h).unwrap();
        let stride = surf.stride() as usize;
        {
            let mut data = surf.data().unwrap();
            for y in 0..h as usize {
                for x in 0..w as usize {
                    let bright = ((x + y) % 2) == 0;
                    let val = if bright { 240_u8 } else { 20_u8 };
                    let off = y * stride + x * 4;
                    data[off] = val;
                    data[off + 1] = val;
                    data[off + 2] = val;
                    data[off + 3] = 255;
                }
            }
        }
        surf.mark_dirty();
        surf
    }

    #[test]
    fn undo_redo_callout_numbering_and_selection_move_work_deterministically() {
        let mut doc = AnnotationDocument::new();
        assert!(!doc.can_undo());
        assert_eq!(doc.next_callout_number(), 1);

        doc.push(AnnotationShape::Rectangle {
            rect: RectF::new(10.0, 10.0, 80.0, 60.0),
            color: Rgba::rgb(239, 68, 68),
            stroke_width: 3.0,
            filled: false,
        });
        doc.push(AnnotationShape::Callout {
            number: doc.next_callout_number(),
            center: Point::new(40.0, 40.0),
            tail: None,
            radius: 14.0,
            color: Rgba::rgb(57, 197, 187),
        });
        assert_eq!(doc.len(), 2);
        assert_eq!(doc.next_callout_number(), 2);

        // Hit-test callout & move it with undo checkpoint.
        assert_eq!(doc.hit_test_topmost(Point::new(40.0, 40.0), 6.0), Some(1));
        doc.select(Some(1));
        doc.snapshot_for_undo();
        assert!(doc.translate_selected(20.0, 15.0));
        if let AnnotationShape::Callout { center, .. } = doc.items()[1].shape {
            assert_eq!(center, Point::new(60.0, 55.0));
        } else {
            panic!("expected callout");
        }

        // Undo reverts move, second undo removes callout (resetting next_callout_number to 1!).
        assert!(doc.undo());
        if let AnnotationShape::Callout { center, .. } = doc.items()[1].shape {
            assert_eq!(center, Point::new(40.0, 40.0));
        }
        assert!(doc.undo());
        assert_eq!(doc.len(), 1);
        assert_eq!(doc.next_callout_number(), 1);

        // Redo brings callout back!
        assert!(doc.redo());
        assert_eq!(doc.len(), 2);
        assert_eq!(doc.next_callout_number(), 2);
    }

    #[test]
    fn pixelate_and_blur_redactions_irreversibly_collapse_checkerboard_detail() {
        let base = make_checkerboard_surface(160, 120);
        let mut doc = AnnotationDocument::new();
        doc.push(AnnotationShape::Redaction {
            rect: RectF::new(16.0, 16.0, 48.0, 48.0),
            mode: RedactionMode::Pixelate { block_size: 16 },
        });
        doc.push(AnnotationShape::Redaction {
            rect: RectF::new(80.0, 16.0, 48.0, 48.0),
            mode: RedactionMode::Blur { radius: 6 },
        });
        doc.push(AnnotationShape::Arrow {
            start: Point::new(10.0, 90.0),
            end: Point::new(140.0, 90.0),
            color: Rgba::rgb(239, 68, 68),
            stroke_width: 4.0,
        });
        doc.push(AnnotationShape::Text {
            anchor: Point::new(20.0, 96.0),
            text: "Test 标注".into(),
            font_size: 16.0,
            color: Rgba::rgb(255, 255, 255),
            background_pill: true,
        });

        let mut rendered = render_annotated_surface(&base, &doc, 160.0, 120.0).unwrap();
        let stride = rendered.stride() as usize;
        let data = rendered.data().unwrap();

        // Inside the pixelated 16x16 block (16..32, 16..32), alternating 20/240 pixels collapse to ~130!
        let p_a = data[20 * stride + 20 * 4];
        let p_b = data[20 * stride + 21 * 4];
        assert_eq!(p_a, p_b, "adjacent pixels inside mosaic block must be identical");
        assert!((i16::from(p_a) - 130).abs() <= 2);

        // Inside the blurred region (80..128, 16..64), checkerboard contrast collapses near 130!
        let blur_px = data[40 * stride + 104 * 4];
        assert!((i16::from(blur_px) - 130).abs() <= 10);

        // Outside redacted/drawn region (e.g. top-left corner), raw 240/20 checkerboard remains intact.
        assert_eq!(data[0], 240);
        assert_eq!(data[4], 20);
    }
}
