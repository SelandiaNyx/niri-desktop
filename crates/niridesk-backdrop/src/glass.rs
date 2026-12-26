//! Shared Spatial Glass v2 Cairo geometry, optical scale, alpha, corner radius, and rim helpers.
//!
//! # Responsibilities
//! - Provides pure Cairo drawing primitives (`rounded_rect`, `draw_liquid_glass_specular_rim`,
//!   `draw_architectural_corner_ticks`, `draw_contrast_scrim_halo`) and `ResolvedTheme`-derived
//!   sizing/opacity calculations shared verbatim by `niridesk-lock` and `niridesk-greeter`.
//!
//! # Non-Responsibilities
//! - Does NOT load wallpapers, render Pango layouts, or touch GTK/Wayland APIs.

use std::f64::consts::PI;

use cairo::{Context, LinearGradient, RadialGradient};
use niridesk_design::{ResolvedTheme, Rgb};

use crate::RenderError;

#[inline]
pub fn optical_scale(phys_height: f64, scale_factor: f64) -> f64 {
    let s = if scale_factor.is_finite() {
        scale_factor.clamp(0.75, 4.0)
    } else {
        1.0
    };
    let ratio = if phys_height.is_finite() {
        (phys_height / (1080.0 * s)).clamp(1.0, 1.18)
    } else {
        1.0
    };
    s * ratio
}

#[inline]
pub fn set_rgb_alpha(cr: &Context, color: Rgb, alpha: f64) {
    let a = if alpha.is_finite() {
        alpha.clamp(0.0, 1.0)
    } else {
        0.0
    };
    cr.set_source_rgba(
        f64::from(color.r) / 255.0,
        f64::from(color.g) / 255.0,
        f64::from(color.b) / 255.0,
        a,
    );
}

#[inline]
pub fn add_stop_rgb(grad: &cairo::Gradient, offset: f64, color: Rgb, alpha: f64) {
    if !offset.is_finite() {
        return;
    }
    let a = if alpha.is_finite() {
        alpha.clamp(0.0, 1.0)
    } else {
        0.0
    };
    grad.add_color_stop_rgba(
        offset.clamp(0.0, 1.0),
        f64::from(color.r) / 255.0,
        f64::from(color.g) / 255.0,
        f64::from(color.b) / 255.0,
        a,
    );
}

pub fn rounded_rect(cr: &Context, x: f64, y: f64, w: f64, h: f64, radius: f64) {
    if !x.is_finite()
        || !y.is_finite()
        || !w.is_finite()
        || !h.is_finite()
        || w <= 0.0
        || h <= 0.0
    {
        return;
    }
    let max_r = (w.min(h) * 0.5).max(0.0);
    let r = if radius.is_finite() {
        radius.clamp(0.0, max_r)
    } else {
        0.0
    };
    cr.new_sub_path();
    if r <= 0.1 {
        cr.rectangle(x, y, w, h);
        return;
    }
    cr.arc(x + w - r, y + r, r, -0.5 * PI, 0.0);
    cr.arc(x + w - r, y + h - r, r, 0.0, 0.5 * PI);
    cr.arc(x + r, y + h - r, r, 0.5 * PI, PI);
    cr.arc(x + r, y + r, r, PI, 1.5 * PI);
    cr.close_path();
}

#[inline]
pub fn theme_font_scale(theme: &ResolvedTheme) -> f64 {
    let raw = f64::from(theme.font_scale);
    if raw.is_finite() {
        raw.clamp(0.85, 1.35)
    } else {
        1.0
    }
}

#[inline]
pub fn hero_font_scale(theme: &ResolvedTheme) -> f64 {
    theme_font_scale(theme).clamp(0.88, 1.18)
}

/// Resolve Spatial Glass v2 translucent surface alpha honoring `theme.elevation` opacity and
/// `niri_blur_enabled` (raising floor slightly when backdrop blur is disabled).
#[inline]
pub fn glass_surface_alpha(theme: &ResolvedTheme, tier_scale: f64, use_osd: bool) -> f64 {
    let raw_base = if use_osd {
        f64::from(theme.elevation.osd_opacity)
    } else {
        f64::from(theme.elevation.deck_opacity)
    };
    let base = if raw_base.is_finite() {
        raw_base.clamp(0.65, 1.0)
    } else {
        0.88
    };
    let scale = if tier_scale.is_finite() {
        tier_scale.max(0.0)
    } else {
        1.0
    };
    let blur_lift = if theme.elevation.niri_blur_enabled {
        0.0
    } else {
        0.08
    };
    let polarity_lift = if theme.mode.is_dark() { 0.0 } else { 0.06 };
    (base * scale + blur_lift + polarity_lift).clamp(0.42, 0.97)
}

#[inline]
fn clamp_corner_radius(base_px: f64, box_h: f64, s: f64) -> f64 {
    if !base_px.is_finite() || base_px <= 0.0 || !box_h.is_finite() || box_h <= 0.0 {
        return 0.0;
    }
    let scale = if s.is_finite() { s.max(0.0) } else { 1.0 };
    let max_r = (box_h * 0.5).max(0.0);
    (base_px * scale).round().clamp(0.0, max_r)
}

/// Pill/badge corner radius derived directly from `theme.geometry.pill_radius_px`.
pub fn pill_corner_radius(theme: &ResolvedTheme, box_h: f64, s: f64) -> f64 {
    clamp_corner_radius(f64::from(theme.geometry.pill_radius_px), box_h, s)
}

/// Password capsule corner radius honoring `theme.geometry` (`pill_radius_px` for `SoftTactile`
/// full capsules, `card_radius_px` for `ArchitecturalCrisp` and `TechnicalChamfer`).
pub fn capsule_corner_radius(theme: &ResolvedTheme, box_h: f64, s: f64) -> f64 {
    let base_px = if theme.geometry.pill_radius_px >= 999 {
        f64::from(theme.geometry.pill_radius_px)
    } else {
        f64::from(theme.geometry.card_radius_px)
    };
    clamp_corner_radius(base_px, box_h, s)
}

/// Interactive keycap/control corner radius derived directly from `theme.geometry.control_radius_px`.
pub fn control_corner_radius(theme: &ResolvedTheme, box_h: f64, s: f64) -> f64 {
    clamp_corner_radius(f64::from(theme.geometry.control_radius_px), box_h, s)
}

/// Draw a Liquid Glass v2 1px inset top specular highlight arc inside a rounded surface
/// (`alpha 0.14` in Dark mode / `0.55` in Light mode).
// Explicit geometry/scale/polarity parameters mirror the shared lock/greeter draw call API.
#[allow(clippy::too_many_arguments)]
pub fn draw_liquid_glass_specular_rim(
    cr: &Context,
    x: f64,
    y: f64,
    w: f64,
    h: f64,
    radius: f64,
    s: f64,
    dark: bool,
) -> Result<(), RenderError> {
    if !x.is_finite()
        || !y.is_finite()
        || !w.is_finite()
        || !h.is_finite()
        || w <= 0.0
        || h <= 0.0
    {
        return Ok(());
    }
    let s = if s.is_finite() {
        s.clamp(0.25, 8.0)
    } else {
        1.0
    };
    cr.save()?;
    rounded_rect(cr, x, y, w, h, radius);
    cr.clip();
    let spec_grad = LinearGradient::new(0.0, y, 0.0, y + h);
    spec_grad.add_color_stop_rgba(0.0, 1.0, 1.0, 1.0, if dark { 0.14 } else { 0.55 });
    spec_grad.add_color_stop_rgba(0.36, 1.0, 1.0, 1.0, if dark { 0.02 } else { 0.12 });
    spec_grad.add_color_stop_rgba(1.0, 1.0, 1.0, 1.0, 0.0);
    let inset = 0.5 * s;
    rounded_rect(
        cr,
        x + inset,
        y + inset,
        (w - inset * 2.0).max(1.0),
        (h - inset * 2.0).max(1.0),
        (radius - inset).max(0.0),
    );
    cr.set_line_width((1.0 * s).max(1.0));
    cr.set_source(&spec_grad)?;
    cr.stroke()?;
    cr.restore()?;
    Ok(())
}

/// Draw four precision L-shaped architectural corner registration ticks.
pub fn draw_architectural_corner_ticks(
    cr: &Context,
    w: f64,
    h: f64,
    s: f64,
    theme: &ResolvedTheme,
) {
    if !w.is_finite() || !h.is_finite() || w <= 0.0 || h <= 0.0 {
        return;
    }
    let s = if s.is_finite() {
        s.clamp(0.25, 8.0)
    } else {
        1.0
    };
    let r = &theme.roles;
    let margin = (32.0 * s).round();
    let tick = (18.0 * s).round();
    let line_w = (1.0 * s).max(1.0);

    cr.set_line_width(line_w);
    set_rgb_alpha(cr, r.ink_muted, 0.22);

    for &(cx, cy, dx, dy) in &[
        (margin, margin, 1.0, 1.0),
        (w - margin, margin, -1.0, 1.0),
        (margin, h - margin, 1.0, -1.0),
        (w - margin, h - margin, -1.0, -1.0),
    ] {
        cr.move_to(cx, cy + dy * tick);
        cr.line_to(cx, cy);
        cr.line_to(cx + dx * tick, cy);
        let _ = cr.stroke();
    }
}

/// Draw a soft radial readability scrim halo behind clock/capsule overlays.
pub fn draw_contrast_scrim_halo(
    cr: &Context,
    cx: f64,
    cy: f64,
    radius: f64,
    scrim_rgb: Rgb,
    peak_alpha: f64,
) -> Result<(), RenderError> {
    if !cx.is_finite()
        || !cy.is_finite()
        || !radius.is_finite()
        || !peak_alpha.is_finite()
        || radius <= 0.0
        || peak_alpha <= 0.0
    {
        return Ok(());
    }
    let grad = RadialGradient::new(cx, cy, radius * 0.12, cx, cy, radius);
    add_stop_rgb(&grad, 0.0, scrim_rgb, peak_alpha);
    add_stop_rgb(&grad, 0.58, scrim_rgb, peak_alpha * 0.45);
    add_stop_rgb(&grad, 1.0, scrim_rgb, 0.0);
    cr.set_source(&grad)?;
    cr.rectangle(cx - radius, cy - radius, radius * 2.0, radius * 2.0);
    cr.fill()?;
    Ok(())
}
