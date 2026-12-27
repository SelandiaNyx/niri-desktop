//! Footer hint pill, status overline badge, frosted status badge, and error feedback pill
//! rendering for `niridesk-lock::renderer::capsule_chrome`.
//!
//! - **Owns**: Pill/badge Cairo + Pango drawing routines with WCAG contrast enforcement and
//!   Liquid Glass specular rims.
//! - **Does NOT own**: Password capsule body (`capsule.rs`) or padlock/spinner glyphs
//!   (`indicators.rs`).
//! - **Fallback boundary**: Non-finite coordinates, scale, or font sizes short-circuit cleanly
//!   without poisoning the Cairo context status.

use std::f64::consts::TAU;

use cairo::Context;
use niridesk_backdrop::{
    RenderError, create_pango_layout, draw_liquid_glass_specular_rim, glass_surface_alpha,
    pill_corner_radius, rounded_rect, set_rgb_alpha, show_pango_layout, theme_font_scale,
};
use niridesk_design::{ResolvedTheme, Rgb, WCAG_AA_NORMAL};
use niridesk_ipc::UiLocale;
use pango::{AttrFontFeatures, AttrInt, AttrList, FontDescription, Weight};

use super::super::types_copy::{AuthVisualState, status_badge_label};
use super::guards::{
    finite_alpha, finite_or, finite_scale, is_finite_point, safe_font_px, safe_letter_spacing,
};

/// Passes `text` to Pango after stripping interior NUL bytes so untrusted strings cannot trigger
/// `GStrInteriorNulError` panics inside glib FFI.
#[inline]
fn set_layout_text_safe(layout: &pango::Layout, text: &str) {
    if text.contains('\0') {
        let sanitized = text.replace('\0', "");
        layout.set_text(&sanitized);
    } else {
        layout.set_text(text);
    }
}

#[allow(clippy::too_many_arguments)] // Cairo draw primitive takes explicit layout/theme/text args (8 > 7).
pub(in super::super) fn draw_footer_pill(
    cr: &Context,
    center_x: f64,
    top_y: f64,
    s: f64,
    vs: f64,
    theme: &ResolvedTheme,
    sans_stack: &str,
    text: &str,
) -> Result<(), RenderError> {
    if !is_finite_point(center_x, top_y) {
        return Ok(());
    }
    let s = finite_scale(s);
    let vs = finite_scale(vs);
    let r = &theme.roles;
    let dark = theme.mode.is_dark();
    let fs = finite_scale(theme_font_scale(theme));
    let Some(font_px) = safe_font_px((13.5 * vs * fs).round()) else {
        return Ok(());
    };

    let layout = create_pango_layout(cr);
    let mut desc = FontDescription::new();
    desc.set_family(sans_stack);
    desc.set_weight(Weight::Medium);
    desc.set_absolute_size(font_px * f64::from(pango::SCALE));
    layout.set_font_description(Some(&desc));
    let attrs = AttrList::new();
    attrs.insert(AttrFontFeatures::new("tnum=1, zero=1"));
    attrs.insert(AttrInt::new_letter_spacing(safe_letter_spacing(0.4 * s)));
    layout.set_attributes(Some(&attrs));
    set_layout_text_safe(&layout, text);

    let (tw, th) = layout.pixel_size();
    let pad_x = (16.0 * s).round();
    let pad_y = (6.0 * s).round();
    let box_w = f64::from(tw) + pad_x * 2.0;
    let box_h = f64::from(th) + pad_y * 2.0;
    let bx = (center_x - box_w * 0.5).round();
    let radius = pill_corner_radius(theme, box_h, s);

    rounded_rect(cr, bx, top_y, box_w, box_h, radius);
    set_rgb_alpha(cr, r.surface_card, glass_surface_alpha(theme, 0.58, false));
    cr.fill()?;
    draw_liquid_glass_specular_rim(cr, bx, top_y, box_w, box_h, radius, s, dark)?;

    rounded_rect(cr, bx, top_y, box_w, box_h, radius);
    cr.set_line_width((f64::from(theme.geometry.border_width_px.max(1)) * s).max(1.0));
    set_rgb_alpha(cr, r.hairline, if dark { 0.55 } else { 0.65 });
    cr.stroke()?;

    let pole = if dark { Rgb::WHITE } else { Rgb::BLACK };
    let text_rgb = r
        .ink_secondary
        .enforce_contrast(pole, r.surface_card, WCAG_AA_NORMAL);
    set_rgb_alpha(cr, text_rgb, 0.92);
    cr.move_to(bx + pad_x, top_y + pad_y);
    show_pango_layout(cr, &layout);
    Ok(())
}

#[allow(clippy::too_many_arguments)] // Cairo draw primitive takes explicit layout/theme/auth args (8 > 7).
pub(in super::super) fn draw_status_overline_badge(
    cr: &Context,
    center_x: f64,
    top_y: f64,
    s: f64,
    theme: &ResolvedTheme,
    locale: UiLocale,
    auth_state: &AuthVisualState,
    sans_stack: &str,
) {
    if !is_finite_point(center_x, top_y) {
        return;
    }
    let s = finite_scale(s);
    let r = &theme.roles;
    let dark = theme.mode.is_dark();
    let fs = finite_scale(theme_font_scale(theme));
    let Some(font_px) = safe_font_px((12.0 * s * fs).round()) else {
        return;
    };

    let dot_color = match auth_state {
        AuthVisualState::Verifying { .. } => r.success,
        AuthVisualState::Error { .. } => r.error,
        AuthVisualState::Typing { .. } | AuthVisualState::Idle { .. } => r.accent,
    };
    let label = status_badge_label(locale, auth_state);

    let layout = create_pango_layout(cr);
    let mut desc = FontDescription::new();
    desc.set_family(sans_stack);
    desc.set_weight(Weight::Semibold);
    desc.set_absolute_size(font_px * f64::from(pango::SCALE));
    layout.set_font_description(Some(&desc));
    let attrs = AttrList::new();
    attrs.insert(AttrInt::new_letter_spacing(safe_letter_spacing(0.8 * s)));
    layout.set_attributes(Some(&attrs));
    set_layout_text_safe(&layout, label);

    let (tw, th) = layout.pixel_size();
    let dot_r = (3.5 * s).round();
    let gap = (8.0 * s).round();
    let pad_x = (14.0 * s).round();
    let pad_y = (5.0 * s).round();
    let content_w = dot_r * 2.0 + gap + f64::from(tw);
    let box_w = content_w + pad_x * 2.0;
    let box_h = f64::from(th) + pad_y * 2.0;
    let bx = (center_x - box_w * 0.5).round();

    let radius = pill_corner_radius(theme, box_h, s);

    rounded_rect(cr, bx, top_y, box_w, box_h, radius);
    set_rgb_alpha(cr, r.surface_card, glass_surface_alpha(theme, 0.82, false));
    let _ = cr.fill();
    let _ = draw_liquid_glass_specular_rim(cr, bx, top_y, box_w, box_h, radius, s, dark);

    rounded_rect(cr, bx, top_y, box_w, box_h, radius);
    cr.set_line_width((f64::from(theme.geometry.border_width_px.max(1)) * s).max(1.0));
    set_rgb_alpha(cr, r.hairline_strong, 0.58);
    let _ = cr.stroke();

    let dot_cx = bx + pad_x + dot_r;
    let dot_cy = top_y + box_h * 0.5;
    if dot_r > 0.0 && is_finite_point(dot_cx, dot_cy) {
        cr.arc(dot_cx, dot_cy, dot_r, 0.0, TAU);
        set_rgb_alpha(cr, dot_color, 0.95);
        let _ = cr.fill();
    }

    let pole = if dark { Rgb::WHITE } else { Rgb::BLACK };
    let text_rgb = r
        .ink_secondary
        .enforce_contrast(pole, r.surface_card, WCAG_AA_NORMAL);
    set_rgb_alpha(cr, text_rgb, 0.94);
    cr.move_to(dot_cx + dot_r + gap, top_y + pad_y);
    show_pango_layout(cr, &layout);
}

#[allow(clippy::too_many_arguments)] // Shared Cairo badge helper parameterizes geometry, typography, and tint (13 > 7).
pub(super) fn draw_frosted_status_badge(
    cr: &Context,
    center_x: f64,
    top_y: f64,
    s: f64,
    theme: &ResolvedTheme,
    sans_stack: &str,
    text: &str,
    font_px: f64,
    weight: Weight,
    tint_rgb: Rgb,
    tint_alpha: f64,
    border_width_px: f64,
    border_alpha: f64,
) -> Result<(), RenderError> {
    if !is_finite_point(center_x, top_y) {
        return Ok(());
    }
    let Some(font_px) = safe_font_px(font_px) else {
        return Ok(());
    };
    let s = finite_scale(s);
    let tint_alpha = finite_alpha(tint_alpha);
    let border_alpha = finite_alpha(border_alpha);
    let border_width_px = finite_or(border_width_px, 1.0);

    let r = &theme.roles;
    let dark = theme.mode.is_dark();
    let layout = create_pango_layout(cr);
    let mut desc = FontDescription::new();
    desc.set_family(sans_stack);
    desc.set_weight(weight);
    desc.set_absolute_size(font_px * f64::from(pango::SCALE));
    layout.set_font_description(Some(&desc));
    set_layout_text_safe(&layout, text);

    let (tw, th) = layout.pixel_size();
    let pad_x = (14.0 * s).round();
    let pad_y = (5.0 * s).round();
    let bw = f64::from(tw) + pad_x * 2.0;
    let bh = f64::from(th) + pad_y * 2.0;
    let bx = (center_x - bw * 0.5).round();

    let radius = pill_corner_radius(theme, bh, s);

    let base_fill = r.surface_card.mix(tint_rgb, tint_alpha);
    let target_pole = if dark { Rgb::WHITE } else { Rgb::BLACK };
    let text_color = tint_rgb.enforce_contrast(target_pole, base_fill, WCAG_AA_NORMAL);

    rounded_rect(cr, bx, top_y, bw, bh, radius);
    set_rgb_alpha(cr, r.surface_card, glass_surface_alpha(theme, 0.96, true));
    cr.fill_preserve()?;
    set_rgb_alpha(cr, tint_rgb, tint_alpha);
    cr.fill()?;
    draw_liquid_glass_specular_rim(cr, bx, top_y, bw, bh, radius, s, dark)?;

    rounded_rect(cr, bx, top_y, bw, bh, radius);
    cr.set_line_width(border_width_px.max(1.0));
    set_rgb_alpha(cr, tint_rgb, border_alpha);
    cr.stroke()?;

    set_rgb_alpha(cr, text_color, 1.0);
    cr.move_to(bx + pad_x, top_y + pad_y);
    show_pango_layout(cr, &layout);
    Ok(())
}

pub(in super::super) fn draw_error_feedback_pill(
    cr: &Context,
    center_x: f64,
    top_y: f64,
    s: f64,
    theme: &ResolvedTheme,
    sans_stack: &str,
    message: &str,
) -> Result<(), RenderError> {
    let s = finite_scale(s);
    let dark = theme.mode.is_dark();
    let fs = finite_scale(theme_font_scale(theme));
    draw_frosted_status_badge(
        cr,
        center_x,
        top_y,
        s,
        theme,
        sans_stack,
        message,
        (13.0 * s * fs).round(),
        Weight::Semibold,
        theme.roles.error,
        0.12,
        1.0 * s,
        if dark { 0.90 } else { 0.82 },
    )
}
