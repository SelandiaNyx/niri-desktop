//! Cairo vector painting, high-DPI surface compositing, and safe `libpangocairo-1.0` FFI
//! wrappers (including OpenType tabular numerals `"tnum" 1`).
//!
//! - **What this file owns**: Compositing redacted base surfaces, drawing all annotation shapes,
//!   selection highlights, rounded rectangles, and PangoCairo text shaping.
//! - **Explicitly does NOT touch**: Undo/redo state (`document.rs`) or pixel redaction algorithms
//!   (`redaction.rs`).

use std::f64::consts::PI;

use cairo::{Context, Format, ImageSurface, LineCap, LineJoin, Operator};
use glib::translate::{FromGlibPtrFull, ToGlibPtr};
use pango::{AttrFontFeatures, AttrList, FontDescription, Weight};

use super::document::AnnotationDocument;
use super::model::{AnnotationItem, AnnotationShape, Point, RedactionMode, Rgba};
use super::redaction::{apply_blur_region, apply_pixelate_region, map_rect_to_physical};
use crate::error::CaptureError;
use crate::niri_snap::RectF;

// Direct FFI to libpangocairo-1.0 (linked automatically via gtk4/pango) for crisp CJK + Latin text.
// SAFETY: Declarations match `/usr/include/pango-1.0/pango/pangocairo.h` ABI on x86_64 Linux.
unsafe extern "C" {
    fn pango_cairo_create_layout(cr: *mut cairo::ffi::cairo_t) -> *mut pango::ffi::PangoLayout;
    fn pango_cairo_update_layout(cr: *mut cairo::ffi::cairo_t, layout: *mut pango::ffi::PangoLayout);
    fn pango_cairo_show_layout(cr: *mut cairo::ffi::cairo_t, layout: *mut pango::ffi::PangoLayout);
}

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

fn safe_stroke_width(w: f64) -> f64 { if w.is_finite() { w.clamp(0.5, 64.0) } else { 4.0 } }
fn fin_pt(p: Point) -> bool { p.x.is_finite() && p.y.is_finite() }
fn fin_rect(r: RectF) -> bool { r.x.is_finite() && r.y.is_finite() && r.width.is_finite() && r.height.is_finite() }

/// Paint a single non-redaction vector shape onto a Cairo `Context` in logical selection coordinates.
pub fn paint_annotation_shape(cr: &Context, shape: &AnnotationShape) -> Result<(), CaptureError> {
    cr.save()?;
    match shape {
        AnnotationShape::Rectangle { rect, color, stroke_width, filled } if fin_rect(*rect) => {
            let (r, g, b, a) = color.to_cairo();
            cr.rectangle(rect.x, rect.y, rect.width, rect.height);
            if *filled {
                cr.set_source_rgba(r, g, b, a * 0.25);
                cr.fill_preserve()?;
            }
            cr.set_source_rgba(r, g, b, a);
            cr.set_line_width(safe_stroke_width(*stroke_width));
            cr.set_line_join(LineJoin::Round);
            cr.stroke()?;
        }
        AnnotationShape::Ellipse { rect, color, stroke_width, filled }
            if fin_rect(*rect) && rect.width > 0.5 && rect.height > 0.5 =>
        {
            let (rx, ry) = (rect.width * 0.5, rect.height * 0.5);
            let (cx, cy) = (rect.x + rx, rect.y + ry);
            if cx.is_finite() && cy.is_finite() {
                let (r, g, b, a) = color.to_cairo();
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
                cr.set_line_width(safe_stroke_width(*stroke_width));
                cr.stroke()?;
            }
        }
        AnnotationShape::Arrow { start, end, color, stroke_width }
            if fin_pt(*start) && fin_pt(*end) =>
        {
            let dx = end.x - start.x;
            let dy = end.y - start.y;
            let len = dx.hypot(dy);
            if len.is_finite() && len > 1.0 {
                let safe_stroke = safe_stroke_width(*stroke_width);
                let angle = dy.atan2(dx);
                let head_len = (safe_stroke * 4.2).clamp(14.0, (len * 0.55).max(14.0));
                let head_half_angle = 0.44_f64;
                let shaft_end_x = end.x - (head_len * 0.72) * angle.cos();
                let shaft_end_y = end.y - (head_len * 0.72) * angle.sin();

                let (r, g, b, a) = color.to_cairo();
                cr.set_source_rgba(r, g, b, a);
                cr.set_line_width(safe_stroke);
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
            paint_smooth_polyline(cr, points, *color, safe_stroke_width(*stroke_width), 1.0)?;
        }
        AnnotationShape::Highlighter {
            points,
            color,
            stroke_width,
        } => {
            let wide = (safe_stroke_width(*stroke_width) * 3.2).max(14.0);
            paint_smooth_polyline(cr, points, *color, wide, 0.36)?;
        }
        AnnotationShape::Redaction { .. } => {
            // Pixel redactions are already baked directly into the underlying pixel buffer.
        }
        AnnotationShape::Callout { number, center, tail, radius, color } if fin_pt(*center) => {
            let rad = if radius.is_finite() { radius.clamp(0.0, 256.0) } else { 14.0 };
            let (r, g, b, a) = color.to_cairo();

            // Optional pointer tail wedge extending from circle toward `tail`.
            if let Some(tip) = tail && fin_pt(*tip) && tip.dist(*center) > rad * 1.1 {
                let angle = (tip.y - center.y).atan2(tip.x - center.x);
                let perp = angle + PI * 0.5;
                let base_r = rad * 0.45;
                let (p1x, p1y) = (center.x + base_r * perp.cos(), center.y + base_r * perp.sin());
                let (p2x, p2y) = (center.x - base_r * perp.cos(), center.y - base_r * perp.sin());
                cr.move_to(tip.x, tip.y);
                cr.line_to(p1x, p1y);
                cr.line_to(p2x, p2y);
                cr.close_path();
                cr.set_source_rgba(r, g, b, a);
                cr.fill()?;
            }

            // Subtle drop shadow for separation on bright/dark screenshots.
            cr.arc(center.x, center.y + 1.5, rad + 1.5, 0.0, 2.0 * PI);
            cr.set_source_rgba(0.0, 0.0, 0.0, 0.38);
            cr.fill()?;

            // Filled badge disk + crisp white/dark ring.
            cr.arc(center.x, center.y, rad, 0.0, 2.0 * PI);
            cr.set_source_rgba(r, g, b, a);
            cr.fill_preserve()?;
            cr.set_source_rgba(1.0, 1.0, 1.0, 0.92);
            cr.set_line_width(2.0);
            cr.stroke()?;

            // Centered bold number via PangoCairo.
            let label = number.to_string();
            let font_px = (rad * 1.05).clamp(11.0, 28.0);
            let fg = if color.is_light() { Rgba::rgb(15, 23, 32) } else { Rgba::rgb(255, 255, 255) };
            paint_pango_text(cr, &label, *center, font_px, fg, true, true)?;
        }
        AnnotationShape::Text { anchor, text, font_size, color, background_pill }
            if !text.is_empty() && fin_pt(*anchor) =>
        {
            paint_text_annotation(cr, *anchor, text, *font_size, *color, *background_pill)?;
        }
        _ => {} // Non-finite coordinates or empty text safely skipped with balanced save/restore.
    }
    cr.restore()?;
    Ok(())
}

/// Paint dashed selection outline around a selected annotation item (preview-only, never exported).
pub fn paint_selection_highlight(
    cr: &Context,
    item: &AnnotationItem,
    accent: Rgba,
) -> Result<(), CaptureError> {
    let b = item.bounds();
    if !fin_rect(b) {
        return Ok(());
    }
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
    if !stroke_width.is_finite() || !alpha_mul.is_finite() {
        return Ok(());
    }
    let mut it = points.iter().copied().filter(|&p| fin_pt(p));
    let Some(first) = it.next() else {
        return Ok(());
    };
    let (r, g, b, a) = color.to_cairo();
    cr.set_source_rgba(r, g, b, (a * alpha_mul).clamp(0.0, 1.0));
    cr.set_line_width(stroke_width);
    cr.set_line_cap(LineCap::Round);
    cr.set_line_join(LineJoin::Round);

    let Some(mut prev) = it.next() else {
        cr.arc(first.x, first.y, stroke_width * 0.5, 0.0, 2.0 * PI);
        cr.fill()?;
        return Ok(());
    };
    cr.move_to(first.x, first.y);
    // Halve each operand before summing so huge finite coords (e.g. `f64::MAX`) cannot overflow.
    cr.line_to(first.x * 0.5 + prev.x * 0.5, first.y * 0.5 + prev.y * 0.5);
    for curr in it {
        cr.curve_to(prev.x, prev.y, prev.x, prev.y, prev.x * 0.5 + curr.x * 0.5, prev.y * 0.5 + curr.y * 0.5);
        prev = curr;
    }
    cr.line_to(prev.x, prev.y);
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
    let draw_x = if centered {
        pos.x - f64::from(pw) * 0.5
    } else {
        pos.x
    };
    let draw_y = if centered {
        pos.y - f64::from(ph) * 0.5
    } else {
        pos.y
    };
    let (r, g, b, a) = color.to_cairo();
    cr.move_to(draw_x, draw_y);
    cr.set_source_rgba(r, g, b, a);
    show_pango_layout(cr, &layout);
    Ok(())
}

fn create_pango_layout(
    cr: &Context,
    text: &str,
    font_size_px: f64,
    bold: bool,
) -> super::pango_guard::ScopedPangoLayout {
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
) -> super::pango_guard::ScopedPangoLayout {
    let guard = super::pango_guard::PangoCairoGuard::acquire();
    // SAFETY: `cr.to_raw_none()` is a valid `cairo_t*`; `pango_cairo_create_layout` returns a fresh
    // owned `PangoLayout*` wrapped safely via `from_glib_full`.
    let layout = unsafe {
        let raw = pango_cairo_create_layout(cr.to_raw_none());
        pango::Layout::from_glib_full(raw)
    };
    let mut desc = FontDescription::new();
    desc.set_family(font_families);
    desc.set_weight(weight);
    let safe_px = if font_size_px.is_finite() { font_size_px.clamp(8.0, 96.0) } else { 14.0 };
    desc.set_absolute_size(safe_px * f64::from(pango::SCALE));
    layout.set_font_description(Some(&desc));
    if tabular_numerals {
        let attrs = AttrList::new();
        attrs.insert(AttrFontFeatures::new("\"tnum\" 1"));
        layout.set_attributes(Some(&attrs));
    }
    if text.contains('\0') {
        layout.set_text(&text.replace('\0', ""));
    } else {
        layout.set_text(text);
    }
    // SAFETY: Both `cr` and `layout` are valid live pointers.
    unsafe {
        pango_cairo_update_layout(cr.to_raw_none(), layout.to_glib_none().0);
    }
    super::pango_guard::ScopedPangoLayout::new(layout, guard)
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
    if !x.is_finite() || !y.is_finite() || !w.is_finite() || !h.is_finite() || w < 0.0 || h < 0.0 {
        return;
    }
    let max_r = (w * 0.5).min(h * 0.5).max(0.0);
    let r = if radius.is_finite() { radius.clamp(0.0, max_r) } else { 0.0 };
    cr.new_sub_path();
    cr.arc(x + w - r, y + r, r, -PI * 0.5, 0.0);
    cr.arc(x + w - r, y + h - r, r, 0.0, PI * 0.5);
    cr.arc(x + r, y + h - r, r, PI * 0.5, PI);
    cr.arc(x + r, y + r, r, PI, 1.5 * PI);
    cr.close_path();
}
