//! Spatial Glass PangoCairo HUD pills (selection dimension badge and centered top mode hint)
//! with contrast-enforced ink and Liquid Glass inset specular rims.
//!
//! Does NOT format localized copy strings (`copy.rs`) or paint the magnifier loupe (`magnifier.rs`).

use std::borrow::Cow;

use cairo::Context;
use niridesk_design::{ResolvedTheme, Rgb, WCAG_AA_NORMAL};
use pango::Weight;

use crate::annotations::{
    Rgba, create_pango_layout_styled, rounded_rect_path, show_pango_layout,
};
use crate::error::CaptureError;
use crate::theme::CaptureTheme;

use super::theme_helpers::{
    capture_ui_font_stack, draw_liquid_glass_specular_rim, hud_glass_fill_alpha, hud_pill_radius,
};

/// Strips interior NUL bytes before passing text to PangoCairo so untrusted window titles cannot
/// trigger `GStrInteriorNulError` panics inside glib FFI.
fn strip_interior_nul(text: &str) -> Cow<'_, str> {
    if text.contains('\0') {
        Cow::Owned(text.replace('\0', ""))
    } else {
        Cow::Borrowed(text)
    }
}

pub(in crate::overlay) fn draw_hud_pill(
    cr: &Context,
    preferred_x: f64,
    y: f64,
    widget_w: f64,
    text: &str,
    capture_theme: &CaptureTheme,
) -> Result<(), CaptureError> {
    if !widget_w.is_finite() || widget_w <= 0.0 || !y.is_finite() {
        return Ok(());
    }
    let theme = &capture_theme.theme;
    let ui_stack = capture_ui_font_stack(capture_theme);
    let raw_scale = f64::from(theme.font_scale);
    let scale = if raw_scale.is_finite() {
        raw_scale.clamp(0.85, 1.35)
    } else {
        1.0
    };
    let font_px = (12.5 * scale).clamp(10.5, 18.0);
    let clean_text = strip_interior_nul(text);
    let layout =
        create_pango_layout_styled(cr, &clean_text, &ui_stack, font_px, Weight::Semibold, true);
    let (pw, ph) = layout.pixel_size();
    let pad_x = 11.0;
    let pad_y = 5.0;
    let w = f64::from(pw) + pad_x * 2.0;
    let h = (f64::from(ph) + pad_y * 2.0).max(26.0);
    let pref = if preferred_x.is_finite() { preferred_x } else { 12.0 };
    let x = pref.clamp(12.0, (widget_w - w - 12.0).max(12.0));

    draw_glass_pill_with_layout(cr, x, y, w, h, &layout, pad_x, theme)
}

pub(in crate::overlay) fn draw_centered_top_pill(
    cr: &Context,
    widget_w: f64,
    text: &str,
    capture_theme: &CaptureTheme,
) -> Result<(), CaptureError> {
    if !widget_w.is_finite() || widget_w <= 0.0 {
        return Ok(());
    }
    let theme = &capture_theme.theme;
    let ui_stack = capture_ui_font_stack(capture_theme);
    let raw_scale = f64::from(theme.font_scale);
    let scale = if raw_scale.is_finite() {
        raw_scale.clamp(0.85, 1.35)
    } else {
        1.0
    };
    let font_px = (12.0 * scale).clamp(10.0, 17.5);
    let clean_text = strip_interior_nul(text);
    let layout =
        create_pango_layout_styled(cr, &clean_text, &ui_stack, font_px, Weight::Semibold, true);
    let (pw, ph) = layout.pixel_size();
    let pad_x = 13.0;
    let pad_y = 5.5;
    let w = f64::from(pw) + pad_x * 2.0;
    let h = (f64::from(ph) + pad_y * 2.0).max(28.0);
    let x = ((widget_w - w) * 0.5).max(12.0);

    draw_glass_pill_with_layout(cr, x, 16.0, w, h, &layout, pad_x, theme)
}

// Eight explicit geometry/layout parameters avoid wrapping Cairo frame coordinates in a single-use struct.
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
