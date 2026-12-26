//! Vector padlock icon, verifying spinner arc, and masked typing dots + Return keycap for
//! `niridesk-lock::renderer::capsule_chrome`.
//!
//! - **Owns**: Inner capsule glyph and input indicator rendering routines.
//! - **Does NOT own**: Capsule shell/border/shadow (`capsule.rs`) or status pills (`badges.rs`).
//! - **Fallback boundary**: Non-finite coordinates, scale, alpha, or spinner phases are sanitized
//!   before invoking Cairo path primitives.

use std::f64::consts::{PI, TAU};

use cairo::Context;
use niridesk_backdrop::{
    RenderError, control_corner_radius, draw_liquid_glass_specular_rim,
    draw_vertically_centered_text, rounded_rect, set_rgb_alpha,
};
use niridesk_design::{ResolvedTheme, Rgb, WCAG_AA_NORMAL};
use pango::Weight;

use super::super::types_copy::verifying_pulse_factor;
use super::guards::{finite_alpha, finite_phase, finite_scale, is_finite_point, is_finite_rect};

pub(super) fn draw_verifying_spinner(
    cr: &Context,
    icon_cx: f64,
    icon_cy: f64,
    s: f64,
    spinner_phase: f64,
    reduced_motion: bool,
    color: Rgb,
) -> Result<(), RenderError> {
    if !is_finite_point(icon_cx, icon_cy) {
        return Ok(());
    }
    let s = finite_scale(s);
    let safe_phase = finite_phase(spinner_phase);
    let v_pulse = verifying_pulse_factor(safe_phase, reduced_motion);
    let spin_r = (8.5 * s).round();

    cr.arc(icon_cx, icon_cy, spin_r + (3.5 * s), 0.0, TAU);
    set_rgb_alpha(cr, color, 0.08 + 0.12 * v_pulse);
    cr.fill()?;

    cr.set_line_width((2.0 * s).max(1.5));
    set_rgb_alpha(cr, color, 0.24);
    cr.arc(icon_cx, icon_cy, spin_r, 0.0, TAU);
    cr.stroke()?;

    let a0 = safe_phase * TAU;
    set_rgb_alpha(cr, color, 0.92 + 0.08 * v_pulse);
    cr.arc(icon_cx, icon_cy, spin_r, a0, a0 + 1.35 * PI);
    cr.stroke()?;
    Ok(())
}

#[allow(clippy::too_many_arguments)] // Internal Cairo helper takes precomputed rect, scale, theme, and dot state (11 > 7).
pub(super) fn draw_typing_dots_and_keycap(
    cr: &Context,
    x: f64,
    y: f64,
    w: f64,
    h: f64,
    icon_cy: f64,
    s: f64,
    fs: f64,
    theme: &ResolvedTheme,
    char_count: usize,
    mono_stack: &str,
) -> Result<(), RenderError> {
    if !is_finite_rect(x, y, w, h) || !icon_cy.is_finite() {
        return Ok(());
    }
    let s = finite_scale(s);
    let fs = finite_scale(fs);
    let r = &theme.roles;
    let dark = theme.mode.is_dark();
    let pole = if dark { Rgb::WHITE } else { Rgb::BLACK };

    let visible_dots = char_count.clamp(1, 14);
    let dot_r = 4.0 * s;
    let usable_left = x + (52.0 * s);
    let usable_right = x + w - (84.0 * s);
    let usable_w = (usable_right - usable_left).max(40.0 * s);
    let base_step = 16.5 * s;
    let step = if visible_dots > 1 {
        base_step.min(usable_w / (visible_dots - 1) as f64)
    } else {
        base_step
    };
    let total_dots_w = (visible_dots.saturating_sub(1) as f64) * step;
    let center_track = (usable_left + usable_right) * 0.5;
    let start_x = center_track - total_dots_w * 0.5;

    cr.save()?;
    cr.set_antialias(cairo::Antialias::Best);
    for i in 0..visible_dots {
        let dx = start_x + (i as f64) * step;
        let is_latest = i + 1 == visible_dots;
        if is_latest {
            cr.arc(dx, icon_cy, dot_r * 1.85, 0.0, TAU);
            set_rgb_alpha(cr, r.accent, 0.20);
            cr.fill()?;
        }
        let col = if is_latest { r.accent } else { r.ink };
        let rad = if is_latest { dot_r * 1.15 } else { dot_r };
        cr.arc(dx, icon_cy, rad, 0.0, TAU);
        set_rgb_alpha(cr, col, if is_latest { 1.0 } else { 0.90 });
        cr.fill()?;
    }
    cr.restore()?;

    if char_count > 14 {
        let extra = format!("+{}", char_count - 14);
        let extra_fg = r
            .ink_secondary
            .enforce_contrast(pole, r.surface_card, WCAG_AA_NORMAL);
        draw_vertically_centered_text(
            cr,
            x + w - (62.0 * s),
            y,
            h,
            &extra,
            mono_stack,
            (11.5 * s * fs).round(),
            Weight::Bold,
            true,
            0.0,
            extra_fg,
            0.92,
            0.0,
            dark,
        );
    }

    let kc_w = (26.0 * s * fs.clamp(0.95, 1.15)).round();
    let kc_h = (24.0 * s * fs.clamp(0.95, 1.15)).round();
    let kc_x = x + w - kc_w - (16.0 * s).round();
    let kc_y = (icon_cy - kc_h * 0.5).round();
    let kc_r = control_corner_radius(theme, kc_h, s);
    rounded_rect(cr, kc_x, kc_y, kc_w, kc_h, kc_r);
    set_rgb_alpha(cr, r.accent_container, 0.92);
    cr.fill()?;
    draw_liquid_glass_specular_rim(cr, kc_x, kc_y, kc_w, kc_h, kc_r, s, dark)?;

    rounded_rect(cr, kc_x, kc_y, kc_w, kc_h, kc_r);
    cr.set_line_width((1.0 * s).max(1.0));
    set_rgb_alpha(cr, r.accent, 0.55);
    cr.stroke()?;

    let kc_fg = r
        .on_accent_container
        .enforce_contrast(pole, r.accent_container, WCAG_AA_NORMAL);
    draw_vertically_centered_text(
        cr,
        kc_x + kc_w * 0.5,
        kc_y,
        kc_h,
        "↵",
        mono_stack,
        (15.0 * s * fs.clamp(0.92, 1.15)).round(),
        Weight::Bold,
        false,
        0.0,
        kc_fg,
        0.96,
        0.0,
        dark,
    );
    Ok(())
}

pub(super) fn draw_vector_padlock(
    cr: &Context,
    cx: f64,
    cy: f64,
    s: f64,
    color: Rgb,
    alpha: f64,
) -> Result<(), RenderError> {
    if !is_finite_point(cx, cy) {
        return Ok(());
    }
    let s = finite_scale(s);
    let alpha = finite_alpha(alpha);

    let bw = (13.0 * s).round();
    let bh = (10.5 * s).round();
    let bx = (cx - bw * 0.5).round();
    let by = (cy - bh * 0.25).round();

    cr.set_line_width((1.65 * s).max(1.2));
    set_rgb_alpha(cr, color, alpha);

    let shackle_r = (4.0 * s).round();
    cr.new_sub_path();
    cr.move_to(cx - shackle_r, by);
    cr.line_to(cx - shackle_r, by - (3.2 * s));
    cr.arc(cx, by - (3.2 * s), shackle_r, PI, TAU);
    cr.line_to(cx + shackle_r, by);
    cr.stroke()?;

    rounded_rect(cr, bx, by, bw, bh, (2.5 * s).round());
    cr.stroke()?;

    cr.arc(cx, by + bh * 0.52, (1.3 * s).max(1.0), 0.0, TAU);
    cr.fill()?;
    Ok(())
}
