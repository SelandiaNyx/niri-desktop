//! Annotating canvas renderer painting the cropped/redacted base surface, committed vector
//! annotations with selection highlights, live draft previews, and the outer editable border.
//!
//! Does NOT own overlay scrims, selection HUD pills (`frame.rs`), or shape hit-testing (`annotations`).

use cairo::{Context, Operator};

use crate::annotations::{
    AnnotationShape, Rgba, ToolKind, paint_annotation_shape, paint_selection_highlight,
};
use crate::error::CaptureError;
use crate::niri_snap::RectF;

use super::super::state::{CaptureSessionState, DraftGesture};

/// Sanitizes draft stroke width against `NaN`/`±Inf`, non-positive, and extreme values so Cairo
/// strokes and derived callout/highlighter geometry stay bounded.
#[inline]
pub(super) fn sanitize_draft_stroke_width(raw: f64) -> f64 {
    if raw.is_finite() {
        raw.clamp(0.5, 64.0)
    } else {
        4.0
    }
}

pub(super) fn draw_annotating_canvas(
    cr: &Context,
    st: &CaptureSessionState,
    accent: Rgba,
    widget_w: f64,
    widget_h: f64,
) -> Result<(), CaptureError> {
    let canvas = st.current_canvas_rect(widget_w, widget_h);
    if !canvas.x.is_finite()
        || !canvas.y.is_finite()
        || !canvas.width.is_finite()
        || !canvas.height.is_finite()
        || canvas.width <= 0.0
        || canvas.height <= 0.0
    {
        return Ok(());
    }
    let (raw_doc_w, raw_doc_h) = st.logical_doc_size();
    let doc_w = if raw_doc_w.is_finite() { raw_doc_w.max(1.0) } else { 1.0 };
    let doc_h = if raw_doc_h.is_finite() { raw_doc_h.max(1.0) } else { 1.0 };

    // Paint either redacted base cache or raw cropped surface clipped to canvas rect.
    if let Some(surf) = st
        .cached_redacted_surface
        .as_ref()
        .or(st.crop_base_surface.as_ref())
    {
        cr.save()?;
        cr.rectangle(canvas.x, canvas.y, canvas.width, canvas.height);
        cr.clip();
        cr.translate(canvas.x, canvas.y);
        cr.scale(
            canvas.width / f64::from(surf.width().max(1)),
            canvas.height / f64::from(surf.height().max(1)),
        );
        cr.set_operator(Operator::Source);
        cr.set_source_surface(surf, 0.0, 0.0)?;
        cr.paint()?;
        cr.restore()?;
    }

    // Paint all committed vector shapes + live in-progress draft shape in document space.
    cr.save()?;
    cr.rectangle(canvas.x, canvas.y, canvas.width, canvas.height);
    cr.clip();
    cr.translate(canvas.x, canvas.y);
    let safe_stroke = sanitize_draft_stroke_width(st.stroke_width);
    cr.scale(canvas.width / doc_w, canvas.height / doc_h);

    for (idx, item) in st.doc.items().iter().enumerate() {
        paint_annotation_shape(cr, &item.shape)?;
        if st.doc.selected_index() == Some(idx) {
            paint_selection_highlight(cr, item, accent)?;
        }
    }

    // Live in-progress draft preview.
    if let DraftGesture::DrawingShape {
        tool,
        start,
        current,
        points,
    } = &st.draft
    {
        match tool {
            ToolKind::Rectangle => {
                let s = AnnotationShape::Rectangle {
                    rect: RectF::from_points(start.x, start.y, current.x, current.y),
                    color: st.color,
                    stroke_width: safe_stroke,
                    filled: false,
                };
                paint_annotation_shape(cr, &s)?;
            }
            ToolKind::Ellipse => {
                let s = AnnotationShape::Ellipse {
                    rect: RectF::from_points(start.x, start.y, current.x, current.y),
                    color: st.color,
                    stroke_width: safe_stroke,
                    filled: false,
                };
                paint_annotation_shape(cr, &s)?;
            }
            ToolKind::Arrow => {
                let s = AnnotationShape::Arrow {
                    start: *start,
                    end: *current,
                    color: st.color,
                    stroke_width: safe_stroke,
                };
                paint_annotation_shape(cr, &s)?;
            }
            ToolKind::Pen => {
                let s = AnnotationShape::Pen {
                    points: points.clone(),
                    color: st.color,
                    stroke_width: safe_stroke,
                };
                paint_annotation_shape(cr, &s)?;
            }
            ToolKind::Highlighter => {
                let s = AnnotationShape::Highlighter {
                    points: points.clone(),
                    color: st.color,
                    stroke_width: safe_stroke,
                };
                paint_annotation_shape(cr, &s)?;
            }
            ToolKind::Callout => {
                let tail = (start.dist(*current) >= 18.0).then_some(*current);
                let s = AnnotationShape::Callout {
                    number: st.doc.next_callout_number(),
                    center: *start,
                    tail,
                    radius: (safe_stroke * 1.4 + 10.0).clamp(13.0, 24.0),
                    color: st.color,
                };
                paint_annotation_shape(cr, &s)?;
            }
            ToolKind::Pixelate | ToolKind::Blur => {
                let r = RectF::from_points(start.x, start.y, current.x, current.y);
                let (ar, ag, ab, _) = accent.to_cairo();
                cr.rectangle(r.x, r.y, r.width, r.height);
                cr.set_source_rgba(ar, ag, ab, 0.9);
                cr.set_line_width(1.5);
                cr.set_dash(&[4.0, 4.0], 0.0);
                cr.stroke()?;
            }
            ToolKind::Select | ToolKind::Text => {}
        }
    }
    cr.restore()?;

    // Crisp frame border around the editable canvas.
    let (ar, ag, ab, _) = accent.to_cairo();
    cr.save()?;
    cr.rectangle(canvas.x, canvas.y, canvas.width, canvas.height);
    cr.set_source_rgba(ar, ag, ab, 0.92);
    cr.set_line_width(2.0);
    cr.stroke()?;
    cr.restore()?;

    Ok(())
}
