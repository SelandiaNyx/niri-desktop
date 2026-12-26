//! Top-corner captions, battery badge proxy, vertically centered text proxy, and keyboard layout
//! micro-pill renderers for `niridesk-greeter::renderer::chrome_widgets`.
//!
//! - **Owns**: `draw_vertically_centered_text`, `draw_top_corner_captions`, `draw_battery_badge`,
//!   and `draw_layout_short_pill`.
//! - **Does NOT own**: Status/PAM badges (`status_badges.rs`), selector pills (`selector_pill.rs`),
//!   or footer/power pills (`footer_and_power.rs`).
//! - **Safety & degradation boundary**: Non-finite geometry/scales safely no-op or clamp before
//!   hitting Cairo/Pango; external layout tags pass through `sanitize_display_text`.

use cairo::Context;
use niridesk_backdrop::{
    BatteryBadgeSpec, create_pango_layout, draw_battery_badge as draw_shared_battery_badge,
    draw_liquid_glass_specular_rim, glass_surface_alpha, pill_corner_radius, rounded_rect,
    set_rgb_alpha, show_pango_layout, theme_font_scale,
};
use niridesk_design::{ResolvedTheme, Rgb, WCAG_AA_NORMAL};
use niridesk_ipc::UiLocale;
use niridesk_lock::renderer::RenderError;
use pango::{AttrInt, AttrList, FontDescription, Weight};

use super::super::types_copy::top_right_theme_caption;
use super::guards::{
    MAX_FONT_PX, MAX_LAYOUT_TAG_CHARS, finite_or, safe_alpha, safe_pango_i32, safe_positive,
    safe_radius, safe_scale, sanitize_display_text, sanitize_preserving_spacing,
};
use crate::power_badge::BatteryStatus;

#[allow(clippy::too_many_arguments)] // Shared Cairo/Pango text helper parameterizes box, font, tracking, and color (13 > 7).
pub(in super::super) fn draw_vertically_centered_text(
    cr: &Context,
    center_x: f64,
    box_top: f64,
    box_h: f64,
    text: &str,
    families: &str,
    px_size: f64,
    weight: Weight,
    tabular_nums: bool,
    letter_spacing_px: f64,
    color: Rgb,
    alpha: f64,
    dark: bool,
) -> (f64, f64) {
    if !center_x.is_finite() || !box_top.is_finite() || !box_h.is_finite() || box_h <= 0.0 {
        return (0.0, 0.0);
    }
    let clean = sanitize_preserving_spacing(text);
    let px = safe_positive(px_size, 12.0).min(MAX_FONT_PX);
    let ls = finite_or(letter_spacing_px, 0.0);
    let a = safe_alpha(alpha);

    let (tw, th) = niridesk_backdrop::draw_vertically_centered_text(
        cr,
        center_x,
        box_top,
        box_h,
        &clean,
        families,
        px,
        weight,
        tabular_nums,
        ls,
        color,
        a,
        0.0,
        dark,
    );
    (finite_or(tw, 0.0), finite_or(th, 0.0))
}

pub(in super::super) fn draw_top_corner_captions(
    cr: &Context,
    w: f64,
    s: f64,
    vs: f64,
    theme: &ResolvedTheme,
    locale: UiLocale,
    sans_stack: &str,
) {
    if !w.is_finite() || w <= 0.0 {
        return;
    }
    let s = safe_scale(s);
    let vs = safe_scale(vs);
    let r = &theme.roles;
    let dark = theme.mode.is_dark();
    let fs = safe_positive(theme_font_scale(theme), 1.0);
    let margin = (32.0 * s).round();
    let header_px = (12.5 * vs * fs).round().clamp(1.0, MAX_FONT_PX);
    let shadow_rgb = if dark { Rgb::BLACK } else { Rgb::WHITE };
    let shadow_alpha = if dark { 0.38 } else { 0.40 };
    let shadow_dy = (1.0 * s).round().max(1.0);

    let layout = create_pango_layout(cr);
    let mut desc = FontDescription::new();
    desc.set_family(sans_stack);
    desc.set_weight(Weight::Semibold);
    desc.set_absolute_size(header_px * f64::from(pango::SCALE));
    layout.set_font_description(Some(&desc));

    let attrs = AttrList::new();
    attrs.insert(AttrInt::new_letter_spacing(safe_pango_i32(0.7 * s)));
    layout.set_attributes(Some(&attrs));

    let left_x = margin + (12.0 * s).round();
    let top_y = margin + (8.0 * s).round();
    layout.set_text("NiriDesk");
    set_rgb_alpha(cr, shadow_rgb, shadow_alpha);
    cr.move_to(left_x, top_y + shadow_dy);
    show_pango_layout(cr, &layout);
    set_rgb_alpha(cr, r.ink, 0.88);
    cr.move_to(left_x, top_y);
    show_pango_layout(cr, &layout);

    let right_text = sanitize_preserving_spacing(&top_right_theme_caption(locale, theme));
    layout.set_text(&right_text);
    let (rw, _) = layout.pixel_size();
    let right_x = w - margin - (12.0 * s).round() - f64::from(rw);
    set_rgb_alpha(cr, shadow_rgb, shadow_alpha);
    cr.move_to(right_x, top_y + shadow_dy);
    show_pango_layout(cr, &layout);
    set_rgb_alpha(cr, r.ink, 0.88);
    cr.move_to(right_x, top_y);
    show_pango_layout(cr, &layout);
}

/// Draw the top-right frosted Cairo vector battery badge matching `niridesk-lock`'s visual craft.
/// Returns `(left_x, center_y)` so any adjacent keyboard layout micro-pill aligns cleanly without overlap.
pub(in super::super) fn draw_battery_badge(
    cr: &Context,
    w: f64,
    s: f64,
    theme: &ResolvedTheme,
    sans_stack: &str,
    battery: BatteryStatus,
) -> Result<(f64, f64), RenderError> {
    if !w.is_finite() || w <= 0.0 {
        return Ok((0.0, 0.0));
    }
    let s = safe_scale(s);
    let spec = BatteryBadgeSpec {
        label: battery.percent_label(),
        percent: battery.percent,
        charging: battery.charging,
        full: battery.full,
        low: battery.low,
    };
    let (left_x, center_y) = draw_shared_battery_badge(cr, w, s, theme, sans_stack, &spec)?;
    Ok((finite_or(left_x, 0.0), finite_or(center_y, 0.0)))
}

pub(in super::super) fn draw_layout_short_pill(
    cr: &Context,
    right_edge: f64,
    align_center_y: Option<f64>,
    s: f64,
    theme: &ResolvedTheme,
    sans_stack: &str,
    tag: &str,
) -> Result<(), RenderError> {
    if !right_edge.is_finite() {
        return Ok(());
    }
    let s = safe_scale(s);
    let clean_tag = sanitize_display_text(tag, MAX_LAYOUT_TAG_CHARS);
    if clean_tag.is_empty() {
        return Ok(());
    }

    let r = &theme.roles;
    let dark = theme.mode.is_dark();
    let fs = safe_positive(theme_font_scale(theme), 1.0);
    let margin = (32.0 * s).round();
    let font_px = (11.0 * s * fs).round().clamp(1.0, MAX_FONT_PX);

    let layout = create_pango_layout(cr);
    let mut desc = FontDescription::new();
    desc.set_family(sans_stack);
    desc.set_weight(Weight::Semibold);
    desc.set_absolute_size(font_px * f64::from(pango::SCALE));
    layout.set_font_description(Some(&desc));
    layout.set_text(&clean_tag);

    let (tw, th) = layout.pixel_size();
    let pad_x = (10.0 * s).round();
    let pad_y = (3.5 * s).round();
    let bw = f64::from(tw) + pad_x * 2.0;
    let bh = f64::from(th) + pad_y * 2.0;
    let bx = (right_edge - bw).round();
    let by = match align_center_y.filter(|cy| cy.is_finite()) {
        Some(cy) => (cy - bh * 0.5).round(),
        None => (margin + (30.0 * s * fs.clamp(0.95, 1.2)).round()).round(),
    };
    let radius = safe_radius(pill_corner_radius(theme, bh, s), bh);

    rounded_rect(cr, bx, by, bw, bh, radius);
    set_rgb_alpha(cr, r.surface_card, safe_alpha(glass_surface_alpha(theme, 0.88, false)));
    cr.fill()?;
    draw_liquid_glass_specular_rim(cr, bx, by, bw, bh, radius, s, dark)?;

    rounded_rect(cr, bx, by, bw, bh, radius);
    cr.set_line_width(safe_positive(
        f64::from(theme.geometry.border_width_px.max(1)) * s,
        1.0,
    ).max(1.0));
    set_rgb_alpha(cr, r.hairline_strong, 0.65);
    cr.stroke()?;

    let pole = if dark { Rgb::WHITE } else { Rgb::BLACK };
    let text_rgb = r.ink_secondary.enforce_contrast(pole, r.surface_card, WCAG_AA_NORMAL);
    set_rgb_alpha(cr, text_rgb, 0.94);
    cr.move_to(bx + pad_x, by + pad_y);
    show_pango_layout(cr, &layout);
    Ok(())
}
