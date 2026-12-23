//! Spatial Glass v2 Cairo/PangoCairo overlay rendering (scrim, selection frame, corner handles,
//! vector annotations, Liquid Glass specular rims, and HUD status pills).
//!
//! Does NOT own the pixel magnifier loupe (`magnifier.rs`) or GTK input controllers.

use std::f64::consts::PI;

use cairo::{Context, LinearGradient, Operator};
use niridesk_design::{CornerProfile, ResolvedTheme, Rgb, UiLocale, WCAG_AA_NORMAL};
use pango::Weight;

use crate::annotations::{
    AnnotationShape, Rgba, ToolKind, create_pango_layout_styled, paint_annotation_shape,
    paint_selection_highlight, rounded_rect_path, show_pango_layout,
};
use crate::error::CaptureError;
use crate::niri_snap::RectF;
use crate::theme::CaptureTheme;

use super::copy::{format_selection_hud_text, selecting_mode_badge};
use super::magnifier::draw_magnifier_loupe;
use super::state::{CaptureSessionState, DraftGesture, OverlayPhase, compute_live_selection_rect};

///
/// Why polarity-aware: a pitch-black veil clashes harshly over Light-mode surfaces and crushes
/// tonal hierarchy, while a cool architectural frost scrim derived from `surface_sunken` mixed
/// softly with `ink` preserves crisp cutout separation in Light mode without darkening the desktop.
pub(super) fn backdrop_scrim_rgba(theme: &ResolvedTheme, annotating: bool) -> (f64, f64, f64, f64) {
    let r = &theme.roles;
    if theme.mode.is_dark() {
        let veil = r.surface_sunken.mix(Rgb::BLACK, 0.45);
        let alpha = if annotating { 0.62 } else { 0.48 };
        (
            f64::from(veil.r) / 255.0,
            f64::from(veil.g) / 255.0,
            f64::from(veil.b) / 255.0,
            alpha,
        )
    } else {
        let frost = r.surface_sunken.mix(r.ink, 0.22);
        let alpha = if annotating { 0.46 } else { 0.34 };
        (
            f64::from(frost.r) / 255.0,
            f64::from(frost.g) / 255.0,
            f64::from(frost.b) / 255.0,
            alpha,
        )
    }
}

fn capture_ui_font_stack(capture_theme: &CaptureTheme) -> String {
    let t = &capture_theme.theme;
    match capture_theme.locale {
        UiLocale::ZhCn => format!("{}, {}, sans-serif", t.cjk_fallback_family, t.ui_sans_family),
        UiLocale::EnUs => format!("{}, {}, sans-serif", t.ui_sans_family, t.cjk_fallback_family),
    }
}

pub(super) fn capture_mono_font_stack(capture_theme: &CaptureTheme) -> String {
    let t = &capture_theme.theme;
    format!("{}, {}, monospace", t.mono_family, t.cjk_fallback_family)
}

pub(super) fn hud_glass_fill_alpha(theme: &ResolvedTheme) -> f64 {
    let base = f64::from(theme.elevation.osd_opacity).clamp(0.65, 1.0);
    let blur_lift = if theme.elevation.niri_blur_enabled {
        0.0
    } else {
        0.06
    };
    let polarity_lift = if theme.mode.is_dark() { 0.0 } else { 0.04 };
    (base + blur_lift + polarity_lift).clamp(0.76, 0.96)
}

pub(super) fn hud_pill_radius(theme: &ResolvedTheme, box_h: f64) -> f64 {
    f64::from(theme.geometry.pill_radius_px).min(box_h * 0.5)
}

/// Draw a Liquid Glass 1px inset top specular highlight arc inside a rounded surface
/// (`alpha 0.14` in Dark mode, `0.55` in Light mode), matching `niridesk-lock` / `niridesk-greeter`.
pub(super) fn draw_liquid_glass_specular_rim(
    cr: &Context,
    x: f64,
    y: f64,
    w: f64,
    h: f64,
    radius: f64,
    dark: bool,
) -> Result<(), CaptureError> {
    cr.save()?;
    rounded_rect_path(cr, x, y, w, h, radius);
    cr.clip();
    let grad = LinearGradient::new(0.0, y, 0.0, y + h);
    grad.add_color_stop_rgba(0.0, 1.0, 1.0, 1.0, if dark { 0.14 } else { 0.55 });
    grad.add_color_stop_rgba(0.36, 1.0, 1.0, 1.0, if dark { 0.02 } else { 0.12 });
    grad.add_color_stop_rgba(1.0, 1.0, 1.0, 1.0, 0.0);
    rounded_rect_path(cr, x + 0.5, y + 0.5, (w - 1.0).max(1.0), (h - 1.0).max(1.0), (radius - 0.5).max(0.0));
    cr.set_line_width(1.0);
    cr.set_source(&grad)?;
    cr.stroke()?;
    cr.restore()?;
    Ok(())
}

pub(super) fn draw_overlay_frame(
    cr: &Context,
    st: &CaptureSessionState,
    capture_theme: &CaptureTheme,
    widget_w: f64,
    widget_h: f64,
) -> Result<(), CaptureError> {
    let theme = &capture_theme.theme;
    let accent = Rgba::from_design_rgb(theme.roles.accent);

    if st.is_standalone_edit {
        // Editor backdrop using active niridesk-design sunken surface color.
        let bg = theme.roles.surface_sunken;
        cr.set_source_rgb(
            f64::from(bg.r) / 255.0,
            f64::from(bg.g) / 255.0,
            f64::from(bg.b) / 255.0,
        );
        cr.paint()?;
        draw_annotating_canvas(cr, st, accent, widget_w, widget_h)?;
        return Ok(());
    }

    // Frozen full-screen screenshot layer scaled cleanly to logical overlay bounds.
    if let (Some(frame), Some(surf)) = (&st.full_frame, &st.full_surface) {
        cr.save()?;
        let sx = widget_w / f64::from(frame.width.max(1));
        let sy = widget_h / f64::from(frame.height.max(1));
        cr.scale(sx, sy);
        cr.set_source_surface(surf, 0.0, 0.0)?;
        cr.paint()?;
        cr.restore()?;
    }

    match st.phase {
        OverlayPhase::Selecting => {
            let active_rect = compute_live_selection_rect(st);

            // Polarity-aware dim scrim outside the active selection / hovered snapped window.
            let (sr, sg, sb, sa) = backdrop_scrim_rgba(theme, false);
            cr.save()?;
            cr.rectangle(0.0, 0.0, widget_w, widget_h);
            if let Some(sel) = active_rect {
                cr.rectangle(sel.x + sel.width, sel.y, -sel.width, sel.height);
            }
            cr.set_fill_rule(cairo::FillRule::EvenOdd);
            cr.set_source_rgba(sr, sg, sb, sa);
            cr.fill()?;
            cr.restore()?;

            // Magnetic alignment laser guides during drag.
            if !st.active_guides.vertical_x.is_empty() || !st.active_guides.horizontal_y.is_empty() {
                let (ar, ag, ab, _) = accent.to_cairo();
                cr.save()?;
                cr.set_source_rgba(ar, ag, ab, 0.78);
                cr.set_line_width(1.2);
                cr.set_dash(&[6.0, 4.0], 0.0);
                for &vx in &st.active_guides.vertical_x {
                    cr.move_to(vx, 0.0);
                    cr.line_to(vx, widget_h);
                }
                for &hy in &st.active_guides.horizontal_y {
                    cr.move_to(0.0, hy);
                    cr.line_to(widget_w, hy);
                }
                cr.stroke()?;
                cr.restore()?;
            }

            // Highlighted selection / snapped window border + CornerProfile resize handles + HUD pill.
            if let Some(sel) = active_rect {
                let (ar, ag, ab, _) = accent.to_cairo();
                cr.save()?;
                cr.rectangle(sel.x, sel.y, sel.width, sel.height);
                cr.set_source_rgba(ar, ag, ab, 0.96);
                cr.set_line_width(2.0);
                cr.stroke()?;

                draw_corner_handles(cr, sel, accent, theme.corner_profile, theme.mode.is_dark())?;
                cr.restore()?;

                let scale = st.full_frame.as_ref().map_or(1.0, |f| f.scale);
                let phys_w = (sel.width * scale).round() as u32;
                let phys_h = (sel.height * scale).round() as u32;
                let hovered_label = if matches!(st.draft, DraftGesture::None) {
                    st.hovered_target.as_ref().map(|t| t.label.as_str())
                } else {
                    None
                };
                let hud_text = format_selection_hud_text(
                    hovered_label,
                    sel.width.round() as u32,
                    sel.height.round() as u32,
                    phys_w,
                    phys_h,
                );
                let hud_y = if sel.y > 40.0 {
                    sel.y - 36.0
                } else {
                    (sel.y + 10.0).min((widget_h - 42.0).max(12.0))
                };
                draw_hud_pill(cr, sel.x, hud_y, widget_w, &hud_text, capture_theme)?;
            }

            // Top-center concise shortcut hint pill shaped via PangoCairo (zero CJK tofu).
            let mode_badge = selecting_mode_badge(
                capture_theme.locale,
                st.enter_annotate_after_select,
                st.ocr_on_select,
            );
            draw_centered_top_pill(cr, widget_w, mode_badge, capture_theme)?;

            // 8x Pixel Magnifier Loupe with crosshair & tabular mono hex RGB readout.
            if let (Some(cursor), Some(frame)) = (st.cursor, st.full_frame.as_ref()) {
                draw_magnifier_loupe(cr, frame, cursor, widget_w, widget_h, capture_theme)?;
            }
        }
        OverlayPhase::Annotating => {
            // Polarity-aware dim outside the committed selection region so focus locks cleanly onto the cutout.
            let sel = st.selection_local;
            let (sr, sg, sb, sa) = backdrop_scrim_rgba(theme, true);
            cr.save()?;
            cr.rectangle(0.0, 0.0, widget_w, widget_h);
            cr.rectangle(sel.x + sel.width, sel.y, -sel.width, sel.height);
            cr.set_fill_rule(cairo::FillRule::EvenOdd);
            cr.set_source_rgba(sr, sg, sb, sa);
            cr.fill()?;
            cr.restore()?;

            draw_annotating_canvas(cr, st, accent, widget_w, widget_h)?;
        }
    }

    Ok(())
}


fn draw_annotating_canvas(
    cr: &Context,
    st: &CaptureSessionState,
    accent: Rgba,
    widget_w: f64,
    widget_h: f64,
) -> Result<(), CaptureError> {
    let canvas = st.current_canvas_rect(widget_w, widget_h);
    let (doc_w, doc_h) = st.logical_doc_size();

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
    cr.scale(canvas.width / doc_w.max(1.0), canvas.height / doc_h.max(1.0));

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
                    stroke_width: st.stroke_width,
                    filled: false,
                };
                paint_annotation_shape(cr, &s)?;
            }
            ToolKind::Ellipse => {
                let s = AnnotationShape::Ellipse {
                    rect: RectF::from_points(start.x, start.y, current.x, current.y),
                    color: st.color,
                    stroke_width: st.stroke_width,
                    filled: false,
                };
                paint_annotation_shape(cr, &s)?;
            }
            ToolKind::Arrow => {
                let s = AnnotationShape::Arrow {
                    start: *start,
                    end: *current,
                    color: st.color,
                    stroke_width: st.stroke_width,
                };
                paint_annotation_shape(cr, &s)?;
            }
            ToolKind::Pen => {
                let s = AnnotationShape::Pen {
                    points: points.clone(),
                    color: st.color,
                    stroke_width: st.stroke_width,
                };
                paint_annotation_shape(cr, &s)?;
            }
            ToolKind::Highlighter => {
                let s = AnnotationShape::Highlighter {
                    points: points.clone(),
                    color: st.color,
                    stroke_width: st.stroke_width,
                };
                paint_annotation_shape(cr, &s)?;
            }
            ToolKind::Callout => {
                let tail = (start.dist(*current) >= 18.0).then_some(*current);
                let s = AnnotationShape::Callout {
                    number: st.doc.next_callout_number(),
                    center: *start,
                    tail,
                    radius: (st.stroke_width * 1.4 + 10.0).clamp(13.0, 24.0),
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

/// Render selection resize handles honoring the active [`CornerProfile`]:
/// - `SoftTactile`: smooth circular tactile handles with contrasting halo ring.
/// - `ArchitecturalCrisp`: crisp architectural corner L-brackets + sharp `6x6` square anchors.
/// - `TechnicalChamfer`: precision CAD right-angle brackets + compact `5x5` square vertices.
pub(super) fn draw_corner_handles(
    cr: &Context,
    rect: RectF,
    accent: Rgba,
    corner_profile: CornerProfile,
    is_dark: bool,
) -> Result<(), CaptureError> {
    let (ar, ag, ab, _) = accent.to_cairo();
    let (hr, hg, hb, ha) = if is_dark {
        (1.0, 1.0, 1.0, 0.94)
    } else {
        (0.08, 0.11, 0.15, 0.82)
    };
    let corners = [
        (rect.x, rect.y, 1.0_f64, 1.0_f64),
        (rect.right(), rect.y, -1.0_f64, 1.0_f64),
        (rect.x, rect.bottom(), 1.0_f64, -1.0_f64),
        (rect.right(), rect.bottom(), -1.0_f64, -1.0_f64),
    ];

    match corner_profile {
        CornerProfile::SoftTactile => {
            for (cx, cy, _, _) in corners {
                cr.arc(cx, cy, 4.5, 0.0, 2.0 * PI);
                cr.set_source_rgba(ar, ag, ab, 1.0);
                cr.fill_preserve()?;
                cr.set_source_rgba(hr, hg, hb, ha);
                cr.set_line_width(1.5);
                cr.stroke()?;
            }
        }
        CornerProfile::ArchitecturalCrisp => {
            let arm = 10.0_f64.min((rect.width * 0.25).min(rect.height * 0.25)).max(4.0);
            let sq = 6.0;
            let half = sq * 0.5;
            cr.set_line_cap(cairo::LineCap::Square);
            cr.set_line_join(cairo::LineJoin::Miter);
            for (cx, cy, dx, dy) in corners {
                // Crisp outer L-bracket extending along both edges of the selection corner.
                cr.move_to(cx, cy + dy * arm);
                cr.line_to(cx, cy);
                cr.line_to(cx + dx * arm, cy);
                cr.set_source_rgba(hr, hg, hb, ha);
                cr.set_line_width(3.2);
                cr.stroke_preserve()?;
                cr.set_source_rgba(ar, ag, ab, 1.0);
                cr.set_line_width(1.8);
                cr.stroke()?;

                // Sharp square precision anchor vertex.
                cr.rectangle(cx - half, cy - half, sq, sq);
                cr.set_source_rgba(ar, ag, ab, 1.0);
                cr.fill_preserve()?;
                cr.set_source_rgba(hr, hg, hb, ha);
                cr.set_line_width(1.2);
                cr.stroke()?;
            }
        }
        CornerProfile::TechnicalChamfer => {
            let arm = 12.0_f64.min((rect.width * 0.28).min(rect.height * 0.28)).max(5.0);
            let sq = 5.0;
            let half = sq * 0.5;
            cr.set_line_cap(cairo::LineCap::Butt);
            cr.set_line_join(cairo::LineJoin::Bevel);
            for (cx, cy, dx, dy) in corners {
                // Sharp telemetry bracket offset 1px outward for zero-blur CAD alignment.
                let ox = cx - dx * 1.0;
                let oy = cy - dy * 1.0;
                cr.move_to(ox, oy + dy * arm);
                cr.line_to(ox, oy);
                cr.line_to(ox + dx * arm, oy);
                cr.set_source_rgba(hr, hg, hb, ha);
                cr.set_line_width(3.4);
                cr.stroke_preserve()?;
                cr.set_source_rgba(ar, ag, ab, 1.0);
                cr.set_line_width(2.0);
                cr.stroke()?;

                // Compact registration square at the exact selection vertex.
                cr.rectangle(cx - half, cy - half, sq, sq);
                cr.set_source_rgba(ar, ag, ab, 1.0);
                cr.fill_preserve()?;
                cr.set_source_rgba(hr, hg, hb, ha);
                cr.set_line_width(1.0);
                cr.stroke()?;
            }
        }
    }
    Ok(())
}

pub(super) fn draw_hud_pill(
    cr: &Context,
    preferred_x: f64,
    y: f64,
    widget_w: f64,
    text: &str,
    capture_theme: &CaptureTheme,
) -> Result<(), CaptureError> {
    let theme = &capture_theme.theme;
    let ui_stack = capture_ui_font_stack(capture_theme);
    let font_px = (12.5 * f64::from(theme.font_scale).clamp(0.85, 1.35)).clamp(10.5, 18.0);
    let layout = create_pango_layout_styled(cr, text, &ui_stack, font_px, Weight::Semibold, true);
    let (pw, ph) = layout.pixel_size();
    let pad_x = 11.0;
    let pad_y = 5.0;
    let w = f64::from(pw) + pad_x * 2.0;
    let h = (f64::from(ph) + pad_y * 2.0).max(26.0);
    let x = preferred_x.clamp(12.0, (widget_w - w - 12.0).max(12.0));

    draw_glass_pill_with_layout(cr, x, y, w, h, &layout, pad_x, theme)
}

pub(super) fn draw_centered_top_pill(
    cr: &Context,
    widget_w: f64,
    text: &str,
    capture_theme: &CaptureTheme,
) -> Result<(), CaptureError> {
    let theme = &capture_theme.theme;
    let ui_stack = capture_ui_font_stack(capture_theme);
    let font_px = (12.0 * f64::from(theme.font_scale).clamp(0.85, 1.35)).clamp(10.0, 17.5);
    let layout = create_pango_layout_styled(cr, text, &ui_stack, font_px, Weight::Semibold, true);
    let (pw, ph) = layout.pixel_size();
    let pad_x = 13.0;
    let pad_y = 5.5;
    let w = f64::from(pw) + pad_x * 2.0;
    let h = (f64::from(ph) + pad_y * 2.0).max(28.0);
    let x = ((widget_w - w) * 0.5).max(12.0);

    draw_glass_pill_with_layout(cr, x, 16.0, w, h, &layout, pad_x, theme)
}

#[allow(clippy::too_many_arguments)]
fn draw_glass_pill_with_layout(
    cr: &Context,
    x: f64,
    y: f64,
    w: f64,
    h: f64,
    layout: &pango::Layout,
    pad_x: f64,
    theme: &ResolvedTheme,
) -> Result<(), CaptureError> {
    let r = &theme.roles;
    let dark = theme.mode.is_dark();
    let radius = hud_pill_radius(theme, h);
    let fill_alpha = hud_glass_fill_alpha(theme);
    let (_, ph) = layout.pixel_size();

    cr.save()?;
    // Subtle polarity-aware ambient elevation shadow.
    rounded_rect_path(cr, x - 1.0, y + 2.5, w + 2.0, h + 1.5, radius + 1.0);
    cr.set_source_rgba(0.0, 0.0, 0.0, if dark { 0.24 } else { 0.09 });
    cr.fill()?;

    // Spatial Glass translucent body.
    rounded_rect_path(cr, x, y, w, h, radius);
    let bg = Rgba::from_design_rgb(r.surface_card);
    let (br, bg_c, bb, _) = bg.to_cairo();
    cr.set_source_rgba(br, bg_c, bb, fill_alpha);
    cr.fill()?;

    // Liquid Glass inset 1px top specular highlight arc.
    draw_liquid_glass_specular_rim(cr, x, y, w, h, radius, dark)?;

    // Crisp outer hairline accent/border.
    rounded_rect_path(cr, x, y, w, h, radius);
    let border = Rgba::from_design_rgb(r.accent.mix(r.hairline_strong, 0.35));
    let (er, eg, eb, _) = border.to_cairo();
    cr.set_source_rgba(er, eg, eb, if dark { 0.82 } else { 0.72 });
    cr.set_line_width(f64::from(theme.geometry.border_width_px.max(1)));
    cr.stroke()?;

    // Contrast-enforced ink via PangoCairo (zero CJK tofu).
    let pole = if dark { Rgb::WHITE } else { Rgb::BLACK };
    let ink_rgb = r.ink.enforce_contrast(pole, r.surface_card, WCAG_AA_NORMAL);
    let (fr, fg_c, fb, _) = Rgba::from_design_rgb(ink_rgb).to_cairo();
    cr.set_source_rgba(fr, fg_c, fb, 0.98);
    cr.move_to(x + pad_x, (y + (h - f64::from(ph)) * 0.5).round());
    show_pango_layout(cr, layout);
    cr.restore()?;
    Ok(())
}
