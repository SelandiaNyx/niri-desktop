//! Session state model (`OverlayPhase`, `DraftGesture`, `CaptureSessionState`) and live
//! selection rectangle geometry for the interactive capture overlay.
//!
//! Does NOT own GTK widgets, Cairo painting, or clipboard/file export pipelines.

use cairo::ImageSurface;
use niridesk_wayland::{CaptureRegion, CapturedFrame};

use crate::annotations::{
    AnnotationDocument, Point, RedactionMode, Rgba, ToolKind, build_redacted_base_surface,
    render_annotated_surface,
};
use crate::cli::{CaptureResult, SaveTarget};
use crate::error::CaptureError;
use crate::niri_snap::{DEFAULT_SNAP_THRESHOLD_PX, RectF, SnapGuides, SnapSolver, SnapTarget};
use crate::output::{captured_frame_to_surface, surface_to_png_bytes};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum OverlayPhase {
    Selecting,
    Annotating,
}

#[derive(Debug, Clone)]
pub(super) enum DraftGesture {
    None,
    /// Dragging a selection box on the frozen screen (anchor in overlay-local logical coordinates).
    Selecting {
        anchor: Point,
        current: Point,
        moved: bool,
    },
    /// Dragging a selected annotation item in `ToolKind::Select`.
    MovingItem {
        last_pt: Point,
    },
    /// Drawing a shape in selection-local logical coordinates.
    DrawingShape {
        tool: ToolKind,
        start: Point,
        current: Point,
        points: Vec<Point>,
    },
}

pub(super) struct CaptureSessionState {
    pub(super) phase: OverlayPhase,
    pub(super) is_standalone_edit: bool,
    pub(super) mode_name: String,

    // Full frozen frame (used in `region` mode)
    pub(super) full_frame: Option<CapturedFrame>,
    pub(super) full_surface: Option<ImageSurface>,
    pub(super) snap_solver: SnapSolver,

    // Pointer & magnetic snap state in overlay-local logical coordinates
    pub(super) cursor: Option<Point>,
    pub(super) hovered_target: Option<SnapTarget>,
    pub(super) active_guides: SnapGuides,
    pub(super) alt_held: bool,

    // Committed region (in overlay-local logical coordinates) & cropped physical base surface
    pub(super) selection_local: RectF,
    pub(super) selection_global: Option<CaptureRegion>,
    pub(super) crop_base_surface: Option<ImageSurface>,
    pub(super) cached_redacted_surface: Option<ImageSurface>,

    // Annotation document & active tool settings
    pub(super) doc: AnnotationDocument,
    pub(super) tool: ToolKind,
    pub(super) color: Rgba,
    pub(super) stroke_width: f64,
    pub(super) draft: DraftGesture,
    pub(super) pending_text_anchor: Option<Point>,

    // Requested behaviors & outputs
    pub(super) enter_annotate_after_select: bool,
    pub(super) ocr_on_select: bool,
    /// Kept across keyboard toggles, annotation tools and nested pin windows.
    pub(super) copy_text_after_scan: bool,
    pub(super) qr_on_select: bool,
    pub(super) pin_on_finish: bool,
    pub(super) copy_on_finish: bool,
    pub(super) save_target: SaveTarget,
    pub(super) ocr_lang: Option<String>,
    pub(super) source_name: Option<String>,

    // Optional floating sticker handed off after the fullscreen overlay exits.
    pub(super) launch_pin_after_close: Option<(ImageSurface, Option<String>)>,

    // Optional deferred non-annotated fast-path capture executed AFTER overlay dismissal so
    // `tesseract` (up to 30s) / `zbarimg` / `wl-copy` NEVER block under `KeyboardMode::Exclusive`.
    pub(super) deferred_immediate_surface: Option<ImageSurface>,

    // Result populated right before quitting GLib MainLoop
    pub(super) outcome: Option<Result<CaptureResult, CaptureError>>,
}

impl CaptureSessionState {
    pub(super) fn current_canvas_rect(&self, widget_w: f64, widget_h: f64) -> RectF {
        if self.is_standalone_edit {
            let safe_w = if widget_w.is_finite() { widget_w } else { 0.0 };
            let safe_h = if widget_h.is_finite() { widget_h } else { 0.0 };
            let Some(ref surf) = self.crop_base_surface else {
                return RectF::new(0.0, 0.0, safe_w.max(1.0), safe_h.max(1.0));
            };
            let img_w = f64::from(surf.width().max(1));
            let img_h = f64::from(surf.height().max(1));
            let pad_x = 24.0;
            let pad_top = 20.0;
            let pad_bottom = 84.0;
            let avail_w = (safe_w - pad_x * 2.0).max(64.0);
            let avail_h = (safe_h - pad_top - pad_bottom).max(64.0);
            let scale = (avail_w / img_w).min(avail_h / img_h).min(1.0);
            let draw_w = img_w * scale;
            let draw_h = img_h * scale;
            let x = (safe_w - draw_w) * 0.5;
            let y = pad_top + (avail_h - draw_h) * 0.5;
            RectF::new(x, y, draw_w, draw_h)
        } else {
            self.selection_local
        }
    }

    pub(super) fn logical_doc_size(&self) -> (f64, f64) {
        if self.is_standalone_edit
            && let Some(ref surf) = self.crop_base_surface
        {
            return (
                f64::from(surf.width().max(1)),
                f64::from(surf.height().max(1)),
            );
        }
        (
            self.selection_local.width.max(1.0),
            self.selection_local.height.max(1.0),
        )
    }

    pub(super) fn widget_to_doc_point(&self, pt: Point, widget_w: f64, widget_h: f64) -> Point {
        let canvas = self.current_canvas_rect(widget_w, widget_h);
        let (doc_w, doc_h) = self.logical_doc_size();
        let nx = (pt.x - canvas.x) / canvas.width.max(1.0);
        let ny = (pt.y - canvas.y) / canvas.height.max(1.0);
        Point::new((nx * doc_w).clamp(0.0, doc_w), (ny * doc_h).clamp(0.0, doc_h))
    }

    pub(super) fn rebuild_redacted_cache(&mut self) {
        let Some(ref base) = self.crop_base_surface else {
            self.cached_redacted_surface = None;
            return;
        };
        let (doc_w, doc_h) = self.logical_doc_size();
        let draft_redaction = match &self.draft {
            DraftGesture::DrawingShape {
                tool: ToolKind::Pixelate,
                start,
                current,
                ..
            } => Some((
                RectF::from_points(start.x, start.y, current.x, current.y),
                RedactionMode::Pixelate { block_size: 12 },
            )),
            DraftGesture::DrawingShape {
                tool: ToolKind::Blur,
                start,
                current,
                ..
            } => Some((
                RectF::from_points(start.x, start.y, current.x, current.y),
                RedactionMode::Blur { radius: 8 },
            )),
            _ => None,
        };
        if !self.doc.has_redactions() && draft_redaction.is_none() {
            self.cached_redacted_surface = None;
            return;
        }
        if let Ok(redacted) =
            build_redacted_base_surface(base, self.doc.items(), draft_redaction, doc_w, doc_h)
        {
            self.cached_redacted_surface = Some(redacted);
        }
    }

    pub(super) fn render_final_surface(&self) -> Result<ImageSurface, CaptureError> {
        let base = self
            .crop_base_surface
            .as_ref()
            .ok_or_else(|| CaptureError::Image("no image surface ready for export".into()))?;
        let (doc_w, doc_h) = self.logical_doc_size();
        render_annotated_surface(base, &self.doc, doc_w, doc_h)
    }

    pub(super) fn render_final_png(&self) -> Result<(Vec<u8>, u32, u32), CaptureError> {
        let rendered = self.render_final_surface()?;
        let w = rendered.width().max(0) as u32;
        let h = rendered.height().max(0) as u32;
        let bytes = surface_to_png_bytes(&rendered)?;
        Ok((bytes, w, h))
    }

    pub(super) fn commit_selection_crop(&mut self, local_rect: RectF) -> Result<(), CaptureError> {
        let frame = self
            .full_frame
            .as_ref()
            .ok_or_else(|| CaptureError::Image("missing frozen capture frame".into()))?;
        if frame.logical_width == 0 || frame.logical_height == 0 {
            return Err(CaptureError::Image(
                "frozen capture frame has zero logical dimensions".into(),
            ));
        }
        let max_w = f64::from(frame.logical_width);
        let max_h = f64::from(frame.logical_height);
        let max_x = f64::from(frame.logical_width.saturating_sub(1));
        let max_y = f64::from(frame.logical_height.saturating_sub(1));
        let safe_x = if local_rect.x.is_finite() {
            local_rect.x
        } else {
            0.0
        };
        let safe_y = if local_rect.y.is_finite() {
            local_rect.y
        } else {
            0.0
        };
        let safe_w = if local_rect.width.is_finite() {
            local_rect.width
        } else {
            max_w
        };
        let safe_h = if local_rect.height.is_finite() {
            local_rect.height
        } else {
            max_h
        };
        let clamped_x = safe_x.clamp(0.0, max_x);
        let clamped_y = safe_y.clamp(0.0, max_y);
        // Clamp width/height to the remaining frame extent so `selection_local` never crosses
        // the right/bottom edge.
        let rem_w = (max_w - clamped_x).max(1.0);
        let rem_h = (max_h - clamped_y).max(1.0);
        let clamped = RectF::new(
            clamped_x,
            clamped_y,
            safe_w.clamp(4.0_f64.min(rem_w), rem_w),
            safe_h.clamp(4.0_f64.min(rem_h), rem_h),
        );
        let global_region = CaptureRegion::new(
            frame.logical_x + clamped.x.round() as i32,
            frame.logical_y + clamped.y.round() as i32,
            clamped.width.round().max(1.0) as u32,
            clamped.height.round().max(1.0) as u32,
        );
        let cropped = frame.crop_logical(global_region)?;
        let surf = captured_frame_to_surface(&cropped)?;
        self.selection_local = clamped;
        self.selection_global = Some(global_region);
        self.crop_base_surface = Some(surf);
        self.cached_redacted_surface = None;
        Ok(())
    }
}


pub(super) fn compute_live_selection_rect(st: &CaptureSessionState) -> Option<RectF> {
    let frame = st.full_frame.as_ref()?;
    match &st.draft {
        DraftGesture::Selecting {
            anchor,
            current,
            moved: true,
        } => {
            let gx0 = f64::from(frame.logical_x) + anchor.x;
            let gy0 = f64::from(frame.logical_y) + anchor.y;
            let gx1 = f64::from(frame.logical_x) + current.x;
            let gy1 = f64::from(frame.logical_y) + current.y;
            let snapped = st.snap_solver.snap_drag_rect(
                gx0,
                gy0,
                gx1,
                gy1,
                DEFAULT_SNAP_THRESHOLD_PX,
                !st.alt_held,
            );
            Some(RectF::new(
                snapped.rect.x - f64::from(frame.logical_x),
                snapped.rect.y - f64::from(frame.logical_y),
                snapped.rect.width,
                snapped.rect.height,
            ))
        }
        _ => st.hovered_target.as_ref().map(|t| {
            RectF::new(
                t.rect.x - f64::from(frame.logical_x),
                t.rect.y - f64::from(frame.logical_y),
                t.rect.width,
                t.rect.height,
            )
        }),
    }
}
