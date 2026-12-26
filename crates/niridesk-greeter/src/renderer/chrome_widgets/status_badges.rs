//! Status overline badge and frosted status/PAM/error/CapsLock badge renderers for
//! `niridesk-greeter::renderer::chrome_widgets`.
//!
//! - **Owns**: `draw_status_overline_badge` and `draw_frosted_status_badge`.
//! - **Does NOT own**: Top captions/layout pills (`captions_and_badges.rs`), selector pills
//!   (`selector_pill.rs`), or footer/power pills (`footer_and_power.rs`).
//! - **Safety & degradation boundary**: Guards non-finite coordinates, widths, scales, font sizes,
//!   and alphas so Cairo/Pango remain valid; strips Bidi and control characters from badge text
//!   while preserving intentional spacing inside static localized copy.

use std::f64::consts::TAU;

use cairo::Context;
use niridesk_backdrop::{
    create_pango_layout, draw_liquid_glass_specular_rim, glass_surface_alpha, pill_corner_radius,
    rounded_rect, set_rgb_alpha, show_pango_layout, theme_font_scale,
};
use niridesk_design::{ResolvedTheme, Rgb, WCAG_AA_NORMAL};
use niridesk_ipc::UiLocale;
use niridesk_lock::renderer::RenderError;
use pango::{AttrInt, AttrList, EllipsizeMode, FontDescription, Weight};

use super::super::types_copy::{GreeterAuthVisualState, GreeterFocus, status_badge_label};
use super::guards::{
    MAX_FONT_PX, safe_alpha, safe_pango_i32, safe_pango_width_i32, safe_positive, safe_radius,
    safe_scale, sanitize_preserving_spacing,
};

#[allow(clippy::too_many_arguments)] // Cairo badge helper takes position, scale, theme, locale, focus, and auth (9 > 7).
pub(in super::super) fn draw_status_overline_badge(
    cr: &Context,
    center_x: f64,
    top_y: f64,
    s: f64,
    theme: &ResolvedTheme,
    locale: UiLocale,
    focus: GreeterFocus,
    auth_state: &GreeterAuthVisualState<'_>,
    sans_stack: &str,
) {
    if !center_x.is_finite() || !top_y.is_finite() {
        return;
    }
    let s = safe_scale(s);
    let r = &theme.roles;
    let dark = theme.mode.is_dark();
    let fs = safe_positive(theme_font_scale(theme), 1.0);
    let dot_color = match auth_state {
        GreeterAuthVisualState::Verifying { .. }
        | GreeterAuthVisualState::StartingSession { .. } => r.success,
        GreeterAuthVisualState::Error { .. } => r.error,
        GreeterAuthVisualState::TypingVisible { .. } => r.secondary,
        GreeterAuthVisualState::TypingSecret { .. } | GreeterAuthVisualState::Idle { .. } => {
            r.accent
        }
    };
    let label = sanitize_preserving_spacing(status_badge_label(locale, focus, auth_state));
    let font_px = (12.0 * s * fs).round().clamp(1.0, MAX_FONT_PX);

    let layout = create_pango_layout(cr);
    let mut desc = FontDescription::new();
    desc.set_family(sans_stack);
    desc.set_weight(Weight::Semibold);
    desc.set_absolute_size(font_px * f64::from(pango::SCALE));
    layout.set_font_description(Some(&desc));
    let attrs = AttrList::new();
    attrs.insert(AttrInt::new_letter_spacing(safe_pango_i32(0.8 * s)));
    layout.set_attributes(Some(&attrs));
    layout.set_text(&label);

    let (tw, th) = layout.pixel_size();
    let dot_r = (3.5 * s).round();
    let gap = (8.0 * s).round();
    let pad_x = (14.0 * s).round();
    let pad_y = (5.0 * s).round();
    let box_w = dot_r * 2.0 + gap + f64::from(tw) + pad_x * 2.0;
    let box_h = f64::from(th) + pad_y * 2.0;
    let bx = (center_x - box_w * 0.5).round();
    let radius = safe_radius(pill_corner_radius(theme, box_h, s), box_h);

    rounded_rect(cr, bx, top_y, box_w, box_h, radius);
    set_rgb_alpha(cr, r.surface_card, safe_alpha(glass_surface_alpha(theme, 0.82, false)));
    let _ = cr.fill();
    let _ = draw_liquid_glass_specular_rim(cr, bx, top_y, box_w, box_h, radius, s, dark);

    rounded_rect(cr, bx, top_y, box_w, box_h, radius);
    cr.set_line_width(
        safe_positive(f64::from(theme.geometry.border_width_px.max(1)) * s, 1.0).max(1.0),
    );
    set_rgb_alpha(cr, r.hairline_strong, 0.58);
    let _ = cr.stroke();

    let dot_cx = bx + pad_x + dot_r;
    let dot_cy = top_y + box_h * 0.5;
    cr.arc(dot_cx, dot_cy, dot_r, 0.0, TAU);
    set_rgb_alpha(cr, dot_color, 0.95);
    let _ = cr.fill();

    let pole = if dark { Rgb::WHITE } else { Rgb::BLACK };
    let text_rgb = r.ink_secondary.enforce_contrast(pole, r.surface_card, WCAG_AA_NORMAL);
    set_rgb_alpha(cr, text_rgb, 0.94);
    cr.move_to(dot_cx + dot_r + gap, top_y + pad_y);
    show_pango_layout(cr, &layout);
}

#[allow(clippy::too_many_arguments)] // Shared Cairo badge helper parameterizes geometry, typography, and tint (13 > 7).
pub(in super::super) fn draw_frosted_status_badge(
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
) -> Result<f64, RenderError> {
    if !center_x.is_finite() || !top_y.is_finite() {
        return Ok(0.0);
    }
    let s = safe_scale(s);
    let font_px = safe_positive(font_px, 12.0).min(MAX_FONT_PX);
    let tint_alpha = safe_alpha(tint_alpha);
    let border_width_px = safe_positive(border_width_px, 1.0).max(1.0);
    let border_alpha = safe_alpha(border_alpha);
    let clean_text = sanitize_preserving_spacing(text);

    let r = &theme.roles;
    let dark = theme.mode.is_dark();
    let layout = create_pango_layout(cr);
    let mut desc = FontDescription::new();
    desc.set_family(sans_stack);
    desc.set_weight(weight);
    desc.set_absolute_size(font_px * f64::from(pango::SCALE));
    layout.set_font_description(Some(&desc));
    layout.set_width(safe_pango_width_i32(560.0 * s));
    layout.set_ellipsize(EllipsizeMode::End);
    layout.set_text(&clean_text);

    let (tw, th) = layout.pixel_size();
    let pad_x = (14.0 * s).round();
    let pad_y = (5.0 * s).round();
    let bw = f64::from(tw) + pad_x * 2.0;
    let bh = f64::from(th) + pad_y * 2.0;
    let bx = (center_x - bw * 0.5).round();
    let radius = safe_radius(pill_corner_radius(theme, bh, s), bh);

    let base_fill = r.surface_card.mix(tint_rgb, tint_alpha);
    let target_pole = if dark { Rgb::WHITE } else { Rgb::BLACK };
    let text_color = tint_rgb.enforce_contrast(target_pole, base_fill, WCAG_AA_NORMAL);

    rounded_rect(cr, bx, top_y, bw, bh, radius);
    set_rgb_alpha(cr, r.surface_card, safe_alpha(glass_surface_alpha(theme, 0.96, true)));
    cr.fill_preserve()?;
    set_rgb_alpha(cr, tint_rgb, tint_alpha);
    cr.fill()?;
    draw_liquid_glass_specular_rim(cr, bx, top_y, bw, bh, radius, s, dark)?;

    rounded_rect(cr, bx, top_y, bw, bh, radius);
    cr.set_line_width(border_width_px);
    set_rgb_alpha(cr, tint_rgb, border_alpha);
    cr.stroke()?;

    set_rgb_alpha(cr, text_color, 1.0);
    cr.move_to(bx + pad_x, top_y + pad_y);
    show_pango_layout(cr, &layout);
    Ok(bh)
}
