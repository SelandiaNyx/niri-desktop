//! Crisp Cairo vector icons for `niridesk-greeter::renderer::capsule_icons`.
//!
//! - **Owns**: Six resolution-independent monochrome vector icons (`padlock`, `key_prompt`,
//!   `user`, `desktop`, `reboot`, `power`) centered at `(cx, cy)`.
//! - **Does NOT own**: Password capsule layout (`capsule_content.rs`), shell ring/spinner
//!   (`capsule_shell.rs`), or selector/power pill chrome (`chrome_widgets/`).
//! - **Safety & degradation boundary**: Non-finite coordinates or non-finite/non-positive opacity
//!   return `Ok(())` without mutating the Cairo path or poisoning its `Context`. Scales are
//!   sanitized through `guards::safe_scale`, and stroke widths stay strictly positive.

use std::f64::consts::{PI, TAU};

use cairo::Context;
use niridesk_backdrop::{rounded_rect, set_rgb_alpha};
use niridesk_design::Rgb;
use niridesk_lock::renderer::RenderError;

use super::guards::{safe_icon_params, safe_radius, safe_stroke_width};

pub(in super::super) fn draw_vector_padlock(
    cr: &Context,
    cx: f64,
    cy: f64,
    s: f64,
    color: Rgb,
    alpha: f64,
) -> Result<(), RenderError> {
    let Some((s, alpha)) = safe_icon_params(cx, cy, s, alpha) else {
        return Ok(());
    };
    let bw = (13.0 * s).round();
    let bh = (10.5 * s).round();
    let bx = (cx - bw * 0.5).round();
    let by = (cy - bh * 0.25).round();

    cr.set_line_width(safe_stroke_width(1.65 * s, 1.2));
    set_rgb_alpha(cr, color, alpha);

    let shackle_r = (4.0 * s).round();
    cr.new_sub_path();
    cr.move_to(cx - shackle_r, by);
    cr.line_to(cx - shackle_r, by - (3.2 * s));
    cr.arc(cx, by - (3.2 * s), shackle_r, PI, TAU);
    cr.line_to(cx + shackle_r, by);
    cr.stroke()?;

    let body_r = safe_radius((2.5 * s).round(), bw.min(bh) * 0.5);
    rounded_rect(cr, bx, by, bw, bh, body_r);
    cr.stroke()?;

    cr.arc(cx, by + bh * 0.52, (1.3 * s).max(1.0), 0.0, TAU);
    cr.fill()?;
    Ok(())
}

pub(in super::super) fn draw_vector_key_prompt_icon(
    cr: &Context,
    cx: f64,
    cy: f64,
    s: f64,
    color: Rgb,
    alpha: f64,
) -> Result<(), RenderError> {
    let Some((s, alpha)) = safe_icon_params(cx, cy, s, alpha) else {
        return Ok(());
    };
    cr.set_line_width(safe_stroke_width(1.7 * s, 1.2));
    set_rgb_alpha(cr, color, alpha);
    let r = 4.2 * s;
    cr.new_sub_path();
    cr.arc(cx - 3.2 * s, cy, r, 0.0, TAU);
    cr.stroke()?;
    cr.move_to(cx + 1.0 * s, cy);
    cr.line_to(cx + 8.0 * s, cy);
    cr.move_to(cx + 5.0 * s, cy);
    cr.line_to(cx + 5.0 * s, cy + 3.2 * s);
    cr.move_to(cx + 8.0 * s, cy);
    cr.line_to(cx + 8.0 * s, cy + 3.2 * s);
    cr.stroke()?;
    Ok(())
}

pub(in super::super) fn draw_vector_user_icon(
    cr: &Context,
    cx: f64,
    cy: f64,
    s: f64,
    color: Rgb,
    alpha: f64,
) -> Result<(), RenderError> {
    let Some((s, alpha)) = safe_icon_params(cx, cy, s, alpha) else {
        return Ok(());
    };
    cr.set_line_width(safe_stroke_width(1.5 * s, 1.1));
    set_rgb_alpha(cr, color, alpha);
    let head_r = 3.2 * s;
    cr.new_sub_path();
    cr.arc(cx, cy - 3.0 * s, head_r, 0.0, TAU);
    cr.stroke()?;
    cr.new_sub_path();
    cr.arc(cx, cy + 6.5 * s, 6.2 * s, 1.15 * PI, 1.85 * PI);
    cr.stroke()?;
    Ok(())
}

pub(in super::super) fn draw_vector_desktop_icon(
    cr: &Context,
    cx: f64,
    cy: f64,
    s: f64,
    color: Rgb,
    alpha: f64,
) -> Result<(), RenderError> {
    let Some((s, alpha)) = safe_icon_params(cx, cy, s, alpha) else {
        return Ok(());
    };
    cr.set_line_width(safe_stroke_width(1.45 * s, 1.1));
    set_rgb_alpha(cr, color, alpha);
    let mw = (13.0 * s).round();
    let mh = (9.5 * s).round();
    let mx = (cx - mw * 0.5).round();
    let my = (cy - mh * 0.5 - 1.5 * s).round();
    let mr = safe_radius((1.8 * s).round(), mw.min(mh) * 0.5);
    rounded_rect(cr, mx, my, mw, mh, mr);
    cr.stroke()?;
    cr.move_to(cx, my + mh);
    cr.line_to(cx, my + mh + 2.8 * s);
    cr.move_to(cx - 4.0 * s, my + mh + 2.8 * s);
    cr.line_to(cx + 4.0 * s, my + mh + 2.8 * s);
    cr.stroke()?;
    Ok(())
}

pub(in super::super) fn draw_vector_reboot_icon(
    cr: &Context,
    cx: f64,
    cy: f64,
    s: f64,
    color: Rgb,
    alpha: f64,
) -> Result<(), RenderError> {
    let Some((s, alpha)) = safe_icon_params(cx, cy, s, alpha) else {
        return Ok(());
    };
    cr.set_line_width(safe_stroke_width(1.55 * s, 1.1));
    set_rgb_alpha(cr, color, alpha);
    let rad = 5.2 * s;
    cr.new_sub_path();
    cr.arc(cx, cy, rad, -0.35 * PI, 1.35 * PI);
    cr.stroke()?;
    let tip_x = cx + rad * (-0.35 * PI).cos();
    let tip_y = cy + rad * (-0.35 * PI).sin();
    cr.move_to(tip_x - 3.5 * s, tip_y - 0.5 * s);
    cr.line_to(tip_x, tip_y);
    cr.line_to(tip_x - 0.5 * s, tip_y - 3.6 * s);
    cr.stroke()?;
    Ok(())
}

pub(in super::super) fn draw_vector_power_icon(
    cr: &Context,
    cx: f64,
    cy: f64,
    s: f64,
    color: Rgb,
    alpha: f64,
) -> Result<(), RenderError> {
    let Some((s, alpha)) = safe_icon_params(cx, cy, s, alpha) else {
        return Ok(());
    };
    cr.set_line_width(safe_stroke_width(1.55 * s, 1.1));
    set_rgb_alpha(cr, color, alpha);
    let rad = 5.2 * s;
    cr.new_sub_path();
    cr.arc(cx, cy, rad, -0.30 * PI, 1.30 * PI);
    cr.stroke()?;
    cr.move_to(cx, cy - rad - 1.2 * s);
    cr.line_to(cx, cy - 0.6 * s);
    cr.stroke()?;
    Ok(())
}
