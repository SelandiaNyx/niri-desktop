//! Footer shortcut hint pill and reboot/power-off action pill renderers for
//! `niridesk-greeter::renderer::chrome_widgets`.
//!
//! - **Owns**: `draw_footer_hint_pill` and `draw_power_action_pill`.
//! - **Does NOT own**: Power execution (`power.rs`) or icon geometry (`capsule_icons.rs`).
//! - **Safety & degradation boundary**: Non-finite coordinates, heights, or scales return safe
//!   empty defaults (`0.0` / `HitRect::default()`) without poisoning Cairo; text strips Bidi and
//!   control characters while keeping intentional footer separator spacing.

use cairo::Context;
use niridesk_backdrop::{
    create_pango_layout, draw_liquid_glass_specular_rim, glass_surface_alpha, pill_corner_radius,
    rounded_rect, set_rgb_alpha, show_pango_layout, theme_font_scale,
};
use niridesk_design::{ResolvedTheme, Rgb, WCAG_AA_NORMAL};
use niridesk_lock::renderer::RenderError;
use pango::{AttrFontFeatures, AttrInt, AttrList, FontDescription, Weight};

use super::super::capsule_icons::{draw_vector_power_icon, draw_vector_reboot_icon};
use super::super::types_copy::HitRect;
use super::guards::{
    MAX_FONT_PX, safe_alpha, safe_pango_i32, safe_positive, safe_radius, safe_scale,
    sanitize_preserving_spacing,
};
use crate::power::PowerAction;

#[allow(clippy::too_many_arguments)] // Cairo pill helper takes explicit position, scale, theme, font, and text (8 > 7).
pub(in super::super) fn draw_footer_hint_pill(
    cr: &Context,
    center_x: f64,
    top_y: f64,
    s: f64,
    vs: f64,
    theme: &ResolvedTheme,
    sans_stack: &str,
    text: &str,
) -> Result<f64, RenderError> {
    if !center_x.is_finite() || !top_y.is_finite() {
        return Ok(0.0);
    }
    let s = safe_scale(s);
    let vs = safe_scale(vs);
    let clean_text = sanitize_preserving_spacing(text);

    let r = &theme.roles;
    let dark = theme.mode.is_dark();
    let fs = safe_positive(theme_font_scale(theme), 1.0);
    let font_px = (13.0 * vs * fs).round().clamp(1.0, MAX_FONT_PX);

    let layout = create_pango_layout(cr);
    let mut desc = FontDescription::new();
    desc.set_family(sans_stack);
    desc.set_weight(Weight::Medium);
    desc.set_absolute_size(font_px * f64::from(pango::SCALE));
    layout.set_font_description(Some(&desc));
    let attrs = AttrList::new();
    attrs.insert(AttrFontFeatures::new("tnum=1, zero=1"));
    attrs.insert(AttrInt::new_letter_spacing(safe_pango_i32(0.35 * s)));
    layout.set_attributes(Some(&attrs));
    layout.set_text(&clean_text);

    let (tw, th) = layout.pixel_size();
    let pad_x = (16.0 * s).round();
    let pad_y = (6.0 * s).round();
    let box_w = f64::from(tw) + pad_x * 2.0;
    let box_h = f64::from(th) + pad_y * 2.0;
    let bx = (center_x - box_w * 0.5).round();
    let radius = safe_radius(pill_corner_radius(theme, box_h, s), box_h);

    rounded_rect(cr, bx, top_y, box_w, box_h, radius);
    set_rgb_alpha(cr, r.surface_card, safe_alpha(glass_surface_alpha(theme, 0.58, false)));
    cr.fill()?;
    draw_liquid_glass_specular_rim(cr, bx, top_y, box_w, box_h, radius, s, dark)?;

    rounded_rect(cr, bx, top_y, box_w, box_h, radius);
    cr.set_line_width(
        safe_positive(f64::from(theme.geometry.border_width_px.max(1)) * s, 1.0).max(1.0),
    );
    set_rgb_alpha(cr, r.hairline, if dark { 0.55 } else { 0.65 });
    cr.stroke()?;

    let pole = if dark { Rgb::WHITE } else { Rgb::BLACK };
    let text_rgb = r.ink_secondary.enforce_contrast(pole, r.surface_card, WCAG_AA_NORMAL);
    set_rgb_alpha(cr, text_rgb, 0.92);
    cr.move_to(bx + pad_x, top_y + pad_y);
    show_pango_layout(cr, &layout);
    Ok(box_h)
}

#[allow(clippy::too_many_arguments)] // Cairo power pill takes geometry, theme, action, hover, and arm state (11 > 7).
pub(in super::super) fn draw_power_action_pill(
    cr: &Context,
    right_edge: f64,
    top_y: f64,
    box_h: f64,
    s: f64,
    theme: &ResolvedTheme,
    sans_stack: &str,
    label: &str,
    action: PowerAction,
    is_hovered: bool,
    is_armed: bool,
) -> Result<HitRect, RenderError> {
    if !right_edge.is_finite() || !top_y.is_finite() || !box_h.is_finite() || box_h <= 0.0 {
        return Ok(HitRect::default());
    }
    let s = safe_scale(s);
    let clean_label = sanitize_preserving_spacing(label);

    let r = &theme.roles;
    let dark = theme.mode.is_dark();
    let fs = safe_positive(theme_font_scale(theme), 1.0);
    let pole = if dark { Rgb::WHITE } else { Rgb::BLACK };
    let font_px = (12.5 * s * fs).round().clamp(1.0, MAX_FONT_PX);

    let layout = create_pango_layout(cr);
    let mut desc = FontDescription::new();
    desc.set_family(sans_stack);
    desc.set_weight(if is_armed {
        Weight::Semibold
    } else {
        Weight::Medium
    });
    desc.set_absolute_size(font_px * f64::from(pango::SCALE));
    layout.set_font_description(Some(&desc));
    layout.set_text(&clean_label);

    let (tw, th) = layout.pixel_size();
    let pad_x = (13.0 * s).round();
    let icon_w = (14.0 * s).round();
    let gap = (7.0 * s).round();
    let bw = pad_x * 2.0 + icon_w + gap + f64::from(tw);
    let bx = (right_edge - bw).round();

    let tint = match action {
        PowerAction::Reboot => r.warning,
        PowerAction::PowerOff => r.error,
    };

    let radius = safe_radius(pill_corner_radius(theme, box_h, s), box_h);
    let base_tier = if is_armed || is_hovered { 0.96 } else { 0.68 };
    let armed_tint_alpha = if dark { 0.22 } else { 0.14 };
    rounded_rect(cr, bx, top_y, bw, box_h, radius);
    set_rgb_alpha(cr, r.surface_card, safe_alpha(glass_surface_alpha(theme, base_tier, true)));
    cr.fill_preserve()?;
    if is_armed {
        set_rgb_alpha(cr, tint, armed_tint_alpha);
        cr.fill()?;
    } else {
        cr.new_path();
    }
    draw_liquid_glass_specular_rim(cr, bx, top_y, bw, box_h, radius, s, dark)?;

    rounded_rect(cr, bx, top_y, bw, box_h, radius);
    cr.set_line_width(
        safe_positive(
            if is_armed {
                1.5 * s
            } else {
                f64::from(theme.geometry.border_width_px.max(1)) * s
            },
            1.0,
        )
        .max(1.0),
    );
    if is_armed {
        set_rgb_alpha(cr, tint, 0.95);
    } else if is_hovered {
        set_rgb_alpha(cr, tint, 0.72);
    } else {
        set_rgb_alpha(cr, r.hairline_strong, 0.55);
    }
    cr.stroke()?;

    let surface_ref = if is_armed {
        r.surface_card.mix(tint, armed_tint_alpha)
    } else {
        r.surface_card
    };
    let icon_cx = bx + pad_x + icon_w * 0.5;
    let icon_cy = top_y + box_h * 0.5;
    let fg = if is_armed || is_hovered {
        tint.enforce_contrast(pole, surface_ref, WCAG_AA_NORMAL)
    } else {
        r.ink_secondary.enforce_contrast(pole, surface_ref, WCAG_AA_NORMAL)
    };
    match action {
        PowerAction::Reboot => draw_vector_reboot_icon(cr, icon_cx, icon_cy, s, fg, 0.94)?,
        PowerAction::PowerOff => draw_vector_power_icon(cr, icon_cx, icon_cy, s, fg, 0.94)?,
    }

    let text_color = if is_armed || is_hovered {
        r.ink.enforce_contrast(pole, surface_ref, WCAG_AA_NORMAL)
    } else {
        r.ink_secondary.enforce_contrast(pole, surface_ref, WCAG_AA_NORMAL)
    };
    set_rgb_alpha(cr, text_color, 0.95);
    cr.move_to(
        bx + pad_x + icon_w + gap,
        (top_y + (box_h - f64::from(th)) * 0.5).round(),
    );
    show_pango_layout(cr, &layout);

    Ok(HitRect {
        x: bx,
        y: top_y,
        w: bw,
        h: box_h,
    })
}
