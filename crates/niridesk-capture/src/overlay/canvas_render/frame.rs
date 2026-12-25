//! Top-level overlay frame compositor dispatching standalone edit mode, region-selection scrim
//! with alignment laser guides, resize handles, HUD status pills, magnifier loupe, and annotation
//! canvas painting.
//!
//! Does NOT own vector shape drawing (`annotating.rs`), resize handle geometry (`handles.rs`),
//! or glass pill layout (`pills.rs`).

use cairo::Context;

use crate::annotations::Rgba;
use crate::error::CaptureError;
use crate::theme::CaptureTheme;

use super::super::copy::{format_selection_hud_text, selecting_mode_badge};
use super::super::magnifier::draw_magnifier_loupe;
use super::super::state::{
    CaptureSessionState, DraftGesture, OverlayPhase, compute_live_selection_rect,
};
use super::annotating::draw_annotating_canvas;
use super::handles::draw_corner_handles;
use super::pills::{draw_centered_top_pill, draw_hud_pill};
use super::theme_helpers::backdrop_scrim_rgba;

pub(in crate::overlay) fn draw_overlay_frame(
    cr: &Context,
    st: &CaptureSessionState,
    capture_theme: &CaptureTheme,
    widget_w: f64,
    widget_h: f64,
) -> Result<(), CaptureError> {
    if !widget_w.is_finite() || !widget_h.is_finite() || widget_w <= 0.0 || widget_h <= 0.0 {
        return Ok(());
    }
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
            let active_rect = compute_live_selection_rect(st).filter(|r| {
                r.x.is_finite()
                    && r.y.is_finite()
                    && r.width.is_finite()
                    && r.height.is_finite()
                    && r.width >= 0.0
                    && r.height >= 0.0
            });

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
            if !st.active_guides.vertical_x.is_empty() || !st.active_guides.horizontal_y.is_empty()
            {
                let (ar, ag, ab, _) = accent.to_cairo();
                cr.save()?;
                cr.set_source_rgba(ar, ag, ab, 0.78);
                cr.set_line_width(1.2);
                cr.set_dash(&[6.0, 4.0], 0.0);
                for &vx in &st.active_guides.vertical_x {
                    if vx.is_finite() {
                        cr.move_to(vx, 0.0);
                        cr.line_to(vx, widget_h);
                    }
                }
                for &hy in &st.active_guides.horizontal_y {
                    if hy.is_finite() {
                        cr.move_to(0.0, hy);
                        cr.line_to(widget_w, hy);
                    }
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

                let scale = st
                    .full_frame
                    .as_ref()
                    .map_or(1.0, |f| if f.scale.is_finite() { f.scale.max(0.0) } else { 1.0 });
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
            if sel.x.is_finite()
                && sel.y.is_finite()
                && sel.width.is_finite()
                && sel.height.is_finite()
                && sel.width >= 0.0
                && sel.height >= 0.0
            {
                cr.rectangle(sel.x + sel.width, sel.y, -sel.width, sel.height);
            }
            cr.set_fill_rule(cairo::FillRule::EvenOdd);
            cr.set_source_rgba(sr, sg, sb, sa);
            cr.fill()?;
            cr.restore()?;

            draw_annotating_canvas(cr, st, accent, widget_w, widget_h)?;
        }
    }

    Ok(())
}
