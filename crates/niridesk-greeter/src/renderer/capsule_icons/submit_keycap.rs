//! Submit keycap (`↵`) renderer for `niridesk-greeter::renderer::capsule_icons`.
//!
//! - **Owns**: The tactile right-aligned enter keycap inside the password capsule for
//!   `TypingSecret` and `TypingVisible` states, returning its exact physical-pixel `HitRect`.
//! - **Does NOT own**: Capsule shell (`capsule_shell.rs`) or text/dot content
//!   (`capsule_content.rs`).
//! - **Safety & degradation boundary**: Non-finite coordinates, non-positive capsule width, or
//!   degenerate computed keycap geometry return `Ok(HitRect::default())` without poisoning Cairo.

use cairo::Context;
use niridesk_backdrop::{
    control_corner_radius, draw_liquid_glass_specular_rim, rounded_rect, set_rgb_alpha,
    theme_font_scale,
};
use niridesk_design::{ResolvedTheme, Rgb, WCAG_AA_NORMAL};
use niridesk_lock::renderer::RenderError;
use pango::Weight;

use super::super::chrome_widgets::draw_vertically_centered_text;
use super::super::types_copy::HitRect;
use super::guards::{
    safe_font_px, safe_font_scale, safe_hit_rect, safe_radius, safe_scale, safe_stroke_width,
};

#[allow(clippy::too_many_arguments)] // Cairo keycap helper takes capsule geometry, scale, theme, font, and hover (8 > 7).
pub(super) fn draw_submit_keycap(
    cr: &Context,
    capsule_x: f64,
    capsule_w: f64,
    icon_cy: f64,
    s: f64,
    theme: &ResolvedTheme,
    mono_stack: &str,
    is_hovered: bool,
) -> Result<HitRect, RenderError> {
    if !capsule_x.is_finite()
        || !capsule_w.is_finite()
        || !icon_cy.is_finite()
        || capsule_w <= 0.0
    {
        return Ok(HitRect::default());
    }
    let s = safe_scale(s);
    let r = &theme.roles;
    let dark = theme.mode.is_dark();
    let fs = safe_font_scale(theme_font_scale(theme));
    let pole = if dark { Rgb::WHITE } else { Rgb::BLACK };
    let kc_w = (28.0 * s * fs.clamp(0.95, 1.15)).round();
    let kc_h = (26.0 * s * fs.clamp(0.95, 1.15)).round();
    let kc_x = capsule_x + capsule_w - kc_w - (15.0 * s).round();
    let kc_y = (icon_cy - kc_h * 0.5).round();
    let Some(kc_rect) = safe_hit_rect(HitRect {
        x: kc_x,
        y: kc_y,
        w: kc_w,
        h: kc_h,
    }) else {
        return Ok(HitRect::default());
    };
    let kc_r = safe_radius(
        control_corner_radius(theme, kc_h, s),
        kc_w.min(kc_h) * 0.5,
    );
    let bg_rgb = if is_hovered {
        r.accent
    } else {
        r.accent_container
    };
    rounded_rect(cr, kc_x, kc_y, kc_w, kc_h, kc_r);
    set_rgb_alpha(cr, bg_rgb, 0.94);
    cr.fill()?;
    draw_liquid_glass_specular_rim(cr, kc_x, kc_y, kc_w, kc_h, kc_r, s, dark)?;

    rounded_rect(cr, kc_x, kc_y, kc_w, kc_h, kc_r);
    cr.set_line_width(safe_stroke_width(1.0 * s, 1.0));
    set_rgb_alpha(cr, r.accent, if is_hovered { 0.95 } else { 0.55 });
    cr.stroke()?;

    let fg_seed = if is_hovered {
        r.on_accent
    } else {
        r.on_accent_container
    };
    let fg_rgb = fg_seed.enforce_contrast(pole, bg_rgb, WCAG_AA_NORMAL);
    draw_vertically_centered_text(
        cr,
        kc_x + kc_w * 0.5,
        kc_y,
        kc_h,
        "↵",
        mono_stack,
        safe_font_px((15.0 * s * fs.clamp(0.92, 1.15)).round(), 15.0),
        Weight::Bold,
        false,
        0.0,
        fg_rgb,
        0.96,
        dark,
    );

    Ok(kc_rect)
}
