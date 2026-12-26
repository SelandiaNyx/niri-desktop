//! High-precision Cairo pixel magnifier loupe rendered during capture region selection.
//!
//! Samples live pixel RGB/hex values with hairline crosshair grid and Spatial Glass rim styling.
//! Does NOT mutate capture state or perform clipboard I/O.

use cairo::Context;
use niridesk_design::{Rgb, WCAG_AA_NORMAL};
use niridesk_wayland::CapturedFrame;
use pango::Weight;

use crate::annotations::{
    Point, Rgba, create_pango_layout_styled, rounded_rect_path, show_pango_layout,
};
use crate::error::CaptureError;
use crate::theme::CaptureTheme;

use super::canvas_render::{
    capture_mono_font_stack, draw_liquid_glass_specular_rim, hud_glass_fill_alpha,
};

pub(super) fn draw_magnifier_loupe(
    cr: &Context,
    frame: &CapturedFrame,
    cursor: Point,
    widget_w: f64,
    widget_h: f64,
    capture_theme: &CaptureTheme,
) -> Result<(), CaptureError> {
    const GRID_RADIUS: i32 = 8; // 17x17 pixels
    const GRID_CELLS: i32 = GRID_RADIUS * 2 + 1;
    const CELL_PX: f64 = 7.0;

    let theme = &capture_theme.theme;
    let r = &theme.roles;
    let dark = theme.mode.is_dark();

    if frame.width == 0
        || frame.height == 0
        || !cursor.x.is_finite()
        || !cursor.y.is_finite()
        || !widget_w.is_finite()
        || !widget_h.is_finite()
        || widget_w <= 0.0
        || widget_h <= 0.0
    {
        return Ok(());
    }
    let (Ok(fw), Ok(fh)) = (i32::try_from(frame.width), i32::try_from(frame.height)) else {
        return Ok(());
    };
    let Some(expected_len) = (frame.width as usize)
        .checked_mul(frame.height as usize)
        .and_then(|px| px.checked_mul(4))
    else {
        return Ok(());
    };
    if frame.rgba.len() < expected_len {
        return Ok(());
    }

    let phys_x = ((cursor.x / widget_w) * f64::from(frame.width))
        .floor()
        .clamp(0.0, f64::from(frame.width - 1)) as i32;
    let phys_y = ((cursor.y / widget_h) * f64::from(frame.height))
        .floor()
        .clamp(0.0, f64::from(frame.height - 1)) as i32;

    let center_idx =
        ((phys_y.clamp(0, fh - 1) as usize) * (frame.width as usize) + (phys_x.clamp(0, fw - 1) as usize)) * 4;
    let center_rgb = (
        frame.rgba[center_idx],
        frame.rgba[center_idx + 1],
        frame.rgba[center_idx + 2],
    );

    // Shape footer pixel-coordinate + hex readout via PangoCairo with tabular numerals (`"tnum" 1`)
    // before sizing the loupe so scaled fonts (`font_scale` up to 1.35) never clip horizontally.
    let info = format!(
        "{},{} #{:02x}{:02x}{:02x}",
        phys_x, phys_y, center_rgb.0, center_rgb.1, center_rgb.2
    );
    let mono_stack = capture_mono_font_stack(capture_theme);
    let raw_scale = f64::from(theme.font_scale);
    let safe_scale = if raw_scale.is_finite() {
        raw_scale.clamp(0.85, 1.35)
    } else {
        1.0
    };
    let mono_px = (10.5 * safe_scale).clamp(9.5, 14.5);
    let info_layout =
        create_pango_layout_styled(cr, &info, &mono_stack, mono_px, Weight::Semibold, true);
    let (info_pw, info_ph) = info_layout.pixel_size();

    let grid_size = f64::from(GRID_CELLS) * CELL_PX;
    let footer_h = (f64::from(info_ph) + 12.0).max(26.0);
    let content_w = grid_size.max(f64::from(info_pw) + 22.0);
    let loupe_w = content_w + 8.0;
    let loupe_h = grid_size + footer_h + 8.0;

    let offset = 22.0;
    let lx = if cursor.x + offset + loupe_w > widget_w - 8.0 {
        (cursor.x - offset - loupe_w).max(8.0)
    } else {
        cursor.x + offset
    };
    let ly = if cursor.y + offset + loupe_h > widget_h - 8.0 {
        (cursor.y - offset - loupe_h).max(8.0)
    } else {
        cursor.y + offset
    };

    let card_radius = f64::from(theme.geometry.card_radius_px).clamp(4.0, 14.0);
    let fill_alpha = hud_glass_fill_alpha(theme);

    cr.save()?;
    // Subtle polarity-aware ambient elevation shadow.
    rounded_rect_path(cr, lx - 1.5, ly + 3.0, loupe_w + 3.0, loupe_h + 2.0, card_radius + 1.5);
    cr.set_source_rgba(0.0, 0.0, 0.0, if dark { 0.28 } else { 0.11 });
    cr.fill()?;

    // Spatial Glass loupe card background + inset specular top rim + crisp accent border.
    rounded_rect_path(cr, lx, ly, loupe_w, loupe_h, card_radius);
    let (br, bg_c, bb, _) = Rgba::from_design_rgb(r.surface_card).to_cairo();
    cr.set_source_rgba(br, bg_c, bb, fill_alpha);
    cr.fill()?;
    draw_liquid_glass_specular_rim(cr, lx, ly, loupe_w, loupe_h, card_radius, dark)?;

    rounded_rect_path(cr, lx, ly, loupe_w, loupe_h, card_radius);
    let (ar, ag, ab, _) = Rgba::from_design_rgb(r.accent).to_cairo();
    cr.set_source_rgba(ar, ag, ab, 0.90);
    cr.set_line_width(1.5);
    cr.stroke()?;

    // Magnified pixel grid centered horizontally inside the card.
    let gx = lx + (loupe_w - grid_size) * 0.5;
    let gy = ly + 4.0;

    for dy in -GRID_RADIUS..=GRID_RADIUS {
        let sy = phys_y.saturating_add(dy).clamp(0, fh - 1) as usize;
        for dx in -GRID_RADIUS..=GRID_RADIUS {
            let sx = phys_x.saturating_add(dx).clamp(0, fw - 1) as usize;
            let idx = (sy * frame.width as usize + sx) * 4;
            let pr = frame.rgba[idx];
            let pg = frame.rgba[idx + 1];
            let pb = frame.rgba[idx + 2];
            cr.set_source_rgb(
                f64::from(pr) / 255.0,
                f64::from(pg) / 255.0,
                f64::from(pb) / 255.0,
            );
            cr.rectangle(
                gx + f64::from(dx + GRID_RADIUS) * CELL_PX,
                gy + f64::from(dy + GRID_RADIUS) * CELL_PX,
                CELL_PX,
                CELL_PX,
            );
            cr.fill()?;
        }
    }

    // Center pixel crosshair highlight
    let cx = gx + f64::from(GRID_RADIUS) * CELL_PX;
    let cy = gy + f64::from(GRID_RADIUS) * CELL_PX;
    cr.rectangle(cx, cy, CELL_PX, CELL_PX);
    cr.set_source_rgba(ar, ag, ab, 1.0);
    cr.set_line_width(1.6);
    cr.stroke()?;

    // Footer with color swatch + exact physical pixel coords & hex color shaped via PangoCairo.
    let footer_top = gy + grid_size + 4.0;
    let swatch_size = 12.0;
    let swatch_x = lx + 6.0;
    let swatch_y = (footer_top + (footer_h - swatch_size) * 0.5).round();
    rounded_rect_path(cr, swatch_x, swatch_y, swatch_size, swatch_size, 2.5);
    cr.set_source_rgb(
        f64::from(center_rgb.0) / 255.0,
        f64::from(center_rgb.1) / 255.0,
        f64::from(center_rgb.2) / 255.0,
    );
    cr.fill_preserve()?;
    cr.set_source_rgba(
        if dark { 1.0 } else { 0.08 },
        if dark { 1.0 } else { 0.11 },
        if dark { 1.0 } else { 0.15 },
        if dark { 0.35 } else { 0.25 },
    );
    cr.set_line_width(1.0);
    cr.stroke()?;

    let pole = if dark { Rgb::WHITE } else { Rgb::BLACK };
    let ink_rgb = r.ink.enforce_contrast(pole, r.surface_card, WCAG_AA_NORMAL);
    let (fr, fg_c, fb, _) = Rgba::from_design_rgb(ink_rgb).to_cairo();
    cr.set_source_rgba(fr, fg_c, fb, 0.96);
    cr.move_to(
        swatch_x + swatch_size + 6.0,
        (footer_top + (footer_h - f64::from(info_ph)) * 0.5).round(),
    );
    show_pango_layout(cr, &info_layout);

    cr.restore()?;
    Ok(())
}

