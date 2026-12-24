//! Annotation geometry (`Point`, `Rgba`), curated swatch palettes (with strict single-language
//! `zh_CN`/`en_US` labels), tool enums, shape definitions, and item hit-testing/translation.
//!
//! - **What this file owns**: Pure data model & geometric math with zero Cairo/Pango dependencies.
//! - **Explicitly does NOT touch**: Undo/redo state (`document.rs`), pixel kernels (`redaction.rs`),
//!   or rendering (`render.rs`).

use serde::{Deserialize, Serialize};

use crate::niri_snap::RectF;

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
        let lum =
            0.2126 * f64::from(self.r) + 0.7152 * f64::from(self.g) + 0.0722 * f64::from(self.b);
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
                RectF::new(
                    r.x - pad,
                    r.y - pad,
                    r.width + pad * 2.0,
                    r.height + pad * 2.0,
                )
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
