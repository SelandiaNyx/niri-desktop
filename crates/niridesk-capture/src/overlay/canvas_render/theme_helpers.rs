//! Theme-derived scrim colors, font stacks, glass fill opacity, pill radii, and Liquid Glass
//! inset specular rim helper shared across capture overlay rendering and `magnifier.rs`.
//!
//! Does NOT own Pango layout shaping (`pills.rs`) or frame composition (`frame.rs`).

use cairo::{Context, LinearGradient};
use niridesk_design::{ResolvedTheme, Rgb, UiLocale};

use crate::annotations::rounded_rect_path;
use crate::error::CaptureError;
use crate::theme::CaptureTheme;

/// Computes polarity-aware RGBA scrim color outside the active capture cutout.
///
/// Why polarity-aware: a pitch-black veil clashes harshly over Light-mode surfaces and crushes
/// tonal hierarchy, while a cool architectural frost scrim derived from `surface_sunken` mixed
/// softly with `ink` preserves crisp cutout separation in Light mode without darkening the desktop.
pub(in crate::overlay) fn backdrop_scrim_rgba(theme: &ResolvedTheme, annotating: bool) -> (f64, f64, f64, f64) {
    let r = &theme.roles;
    if theme.mode.is_dark() {
        let veil = r.surface_sunken.mix(Rgb::BLACK, 0.45);
        let alpha = if annotating { 0.62 } else { 0.48 };
        (
            f64::from(veil.r) / 255.0,
            f64::from(veil.g) / 255.0,
            f64::from(veil.b) / 255.0,
            alpha,
        )
    } else {
        let frost = r.surface_sunken.mix(r.ink, 0.22);
        let alpha = if annotating { 0.46 } else { 0.34 };
        (
            f64::from(frost.r) / 255.0,
            f64::from(frost.g) / 255.0,
            f64::from(frost.b) / 255.0,
            alpha,
        )
    }
}

pub(super) fn capture_ui_font_stack(capture_theme: &CaptureTheme) -> String {
    let t = &capture_theme.theme;
    match capture_theme.locale {
        UiLocale::ZhCn => format!("{}, {}, sans-serif", t.cjk_fallback_family, t.ui_sans_family),
        UiLocale::EnUs => format!("{}, {}, sans-serif", t.ui_sans_family, t.cjk_fallback_family),
    }
}

pub(in crate::overlay) fn capture_mono_font_stack(capture_theme: &CaptureTheme) -> String {
    let t = &capture_theme.theme;
    format!("{}, {}, monospace", t.mono_family, t.cjk_fallback_family)
}

pub(in crate::overlay) fn hud_glass_fill_alpha(theme: &ResolvedTheme) -> f64 {
    let raw = f64::from(theme.elevation.osd_opacity);
    let base = if raw.is_finite() { raw.clamp(0.65, 1.0) } else { 0.85 };
    let blur_lift = if theme.elevation.niri_blur_enabled {
        0.0
    } else {
        0.06
    };
    let polarity_lift = if theme.mode.is_dark() { 0.0 } else { 0.04 };
    (base + blur_lift + polarity_lift).clamp(0.76, 0.96)
}

pub(super) fn hud_pill_radius(theme: &ResolvedTheme, box_h: f64) -> f64 {
    let raw_r = f64::from(theme.geometry.pill_radius_px);
    let r = if raw_r.is_finite() { raw_r.max(0.0) } else { 0.0 };
    let h = if box_h.is_finite() { box_h.max(0.0) } else { 0.0 };
    r.min(h * 0.5)
}

/// Draw a Liquid Glass 1px inset top specular highlight arc inside a rounded surface
/// (`alpha 0.14` in Dark mode, `0.55` in Light mode), matching `niridesk-lock` / `niridesk-greeter`.
pub(in crate::overlay) fn draw_liquid_glass_specular_rim(
    cr: &Context,
    x: f64,
    y: f64,
    w: f64,
    h: f64,
    radius: f64,
    dark: bool,
) -> Result<(), CaptureError> {
    if !x.is_finite()
        || !y.is_finite()
        || !w.is_finite()
        || !h.is_finite()
        || !radius.is_finite()
        || w <= 0.0
        || h <= 0.0
    {
        return Ok(());
    }
    let radius = radius.max(0.0);
    cr.save()?;
    rounded_rect_path(cr, x, y, w, h, radius);
    cr.clip();
    let grad = LinearGradient::new(0.0, y, 0.0, y + h);
    grad.add_color_stop_rgba(0.0, 1.0, 1.0, 1.0, if dark { 0.14 } else { 0.55 });
    grad.add_color_stop_rgba(0.36, 1.0, 1.0, 1.0, if dark { 0.02 } else { 0.12 });
    grad.add_color_stop_rgba(1.0, 1.0, 1.0, 1.0, 0.0);
    rounded_rect_path(
        cr,
        x + 0.5,
        y + 0.5,
        (w - 1.0).max(1.0),
        (h - 1.0).max(1.0),
        (radius - 0.5).max(0.0),
    );
    cr.set_line_width(1.0);
    cr.set_source(&grad)?;
    cr.stroke()?;
    cr.restore()?;
    Ok(())
}
