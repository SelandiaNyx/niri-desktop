//! Shared Pango/Cairo typography helpers and vector battery badge renderer.
//!
//! # Responsibilities
//! - Owns direct `libpangocairo-1.0` layout bindings (`create_pango_layout`, `show_pango_layout`),
//!   polarity-aware text halos, centered text rendering with tabular numerals / colon optical lift,
//!   and the frosted top-right vector battery badge shared by `niridesk-lock` and `niridesk-greeter`.
//!
//! # Non-Responsibilities
//! - Does NOT probe UPower/sysfs battery devices or own session/lockscreen copy tables.

use cairo::Context;
use glib::translate::{FromGlibPtrFull, ToGlibPtr};
use niridesk_design::{ResolvedTheme, Rgb, WCAG_AA_NORMAL};
use pango::{Alignment, AttrFontFeatures, AttrInt, AttrList, FontDescription, Weight};

use crate::RenderError;
use crate::glass::{
    draw_liquid_glass_specular_rim, glass_surface_alpha, pill_corner_radius, rounded_rect,
    set_rgb_alpha, theme_font_scale,
};

// Direct FFI to installed `/usr/lib/libpangocairo-1.0.so` (zero extra Rust crates needed).
// SAFETY: Declarations match `/usr/include/pango-1.0/pango/pangocairo.h` ABI on x86_64 Linux.
unsafe extern "C" {
    fn pango_cairo_create_layout(cr: *mut cairo::ffi::cairo_t) -> *mut pango::ffi::PangoLayout;
    fn pango_cairo_update_layout(cr: *mut cairo::ffi::cairo_t, layout: *mut pango::ffi::PangoLayout);
    fn pango_cairo_show_layout(cr: *mut cairo::ffi::cairo_t, layout: *mut pango::ffi::PangoLayout);
}

/// Normalized battery badge display state decoupled from lock/greeter-specific structs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BatteryBadgeSpec {
    pub label: String,
    pub percent: u8,
    pub charging: bool,
    pub full: bool,
    pub low: bool,
}

#[inline]
pub fn hero_clock_colon_rise_ratio(theme: &ResolvedTheme) -> f64 {
    let is_mono_display = theme.display_family.eq_ignore_ascii_case(&theme.mono_family)
        || theme.display_family.to_ascii_lowercase().contains("mono");
    if is_mono_display { 0.035 } else { 0.06 }
}

pub fn create_pango_layout(cr: &Context) -> crate::pango_guard::ScopedPangoLayout {
    let guard = crate::pango_guard::PangoCairoGuard::acquire();
    // SAFETY: `cr.to_raw_none()` is a valid live non-null `cairo_t*`; `pango_cairo_create_layout`
    // returns a newly allocated non-null `PangoLayout*` (transfer full) owned by the caller.
    let layout =
        unsafe { pango::Layout::from_glib_full(pango_cairo_create_layout(cr.to_raw_none())) };
    crate::pango_guard::ScopedPangoLayout::new(layout, guard)
}

pub fn show_pango_layout(cr: &Context, layout: &pango::Layout) {
    // SAFETY: Both `cr` and `layout` are valid live GLib/Cairo objects.
    unsafe {
        pango_cairo_update_layout(cr.to_raw_none(), layout.to_glib_none().0);
        pango_cairo_show_layout(cr.to_raw_none(), layout.to_glib_none().0);
    }
}

pub fn pango_weight_from_u16(w: u16) -> Weight {
    match w {
        0..=349 => Weight::Light,
        350..=449 => Weight::Normal,
        450..=549 => Weight::Medium,
        550..=649 => Weight::Semibold,
        _ => Weight::Bold,
    }
}

/// Compute polarity-aware text separation shadow `(color, alpha, dy_px)`: grounded black drop
/// shadow in Dark mode vs soft luminous white halo in Light mode.
#[inline]
pub fn text_shadow_style(dark: bool, shadow_alpha: f64, px_size: f64) -> Option<(Rgb, f64, f64)> {
    if !shadow_alpha.is_finite()
        || !px_size.is_finite()
        || shadow_alpha <= 0.001
        || px_size <= 0.0
    {
        return None;
    }
    if dark {
        Some((
            Rgb::BLACK,
            shadow_alpha.clamp(0.0, 0.70),
            (px_size * 0.045).clamp(1.0, 5.0),
        ))
    } else {
        Some((
            Rgb::WHITE,
            (shadow_alpha * 1.15).clamp(0.12, 0.42),
            (px_size * 0.022).clamp(1.0, 2.5),
        ))
    }
}

// Public typography helper keeps explicit Cairo/Pango style parameters for lock/greeter callers.
#[allow(clippy::too_many_arguments)]
pub fn draw_centered_text(
    cr: &Context,
    center_x: f64,
    top_y: f64,
    text: &str,
    families: &str,
    px_size: f64,
    weight: Weight,
    tabular_nums: bool,
    letter_spacing_px: f64,
    color: Rgb,
    alpha: f64,
    shadow_alpha: f64,
    dark: bool,
) -> (f64, f64) {
    draw_centered_text_inner(
        cr,
        center_x,
        top_y,
        None,
        text,
        families,
        px_size,
        weight,
        tabular_nums,
        tabular_nums,
        letter_spacing_px,
        0.0,
        color,
        alpha,
        shadow_alpha,
        dark,
    )
}

// Public typography helper keeps explicit Cairo/Pango style parameters for lock/greeter callers.
#[allow(clippy::too_many_arguments)]
pub fn draw_vertically_centered_text(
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
    shadow_alpha: f64,
    dark: bool,
) -> (f64, f64) {
    draw_centered_text_inner(
        cr,
        center_x,
        box_top,
        Some(box_h),
        text,
        families,
        px_size,
        weight,
        tabular_nums,
        tabular_nums,
        letter_spacing_px,
        0.0,
        color,
        alpha,
        shadow_alpha,
        dark,
    )
}

// Core Pango text renderer takes explicit layout, OpenType feature, and halo parameters.
#[allow(clippy::too_many_arguments)]
pub fn draw_centered_text_inner(
    cr: &Context,
    center_x: f64,
    top_y: f64,
    box_h_opt: Option<f64>,
    text: &str,
    families: &str,
    px_size: f64,
    weight: Weight,
    tabular_nums: bool,
    slashed_zero: bool,
    letter_spacing_px: f64,
    colon_rise_ratio: f64,
    color: Rgb,
    alpha: f64,
    shadow_alpha: f64,
    dark: bool,
) -> (f64, f64) {
    if !center_x.is_finite() || !top_y.is_finite() || !px_size.is_finite() || px_size <= 0.0 {
        return (0.0, 0.0);
    }
    let px_size = px_size.min(4096.0);
    let layout = create_pango_layout(cr);
    let mut desc = FontDescription::new();
    desc.set_family(families);
    desc.set_weight(weight);
    desc.set_absolute_size(px_size * f64::from(pango::SCALE));
    layout.set_font_description(Some(&desc));
    layout.set_alignment(Alignment::Center);
    layout.set_text(text);

    let attrs = AttrList::new();
    if tabular_nums {
        attrs.insert(AttrFontFeatures::new(if slashed_zero {
            "tnum=1, zero=1"
        } else {
            "tnum=1"
        }));
    }
    if letter_spacing_px.is_finite() && letter_spacing_px.abs() > 0.05 {
        attrs.insert(AttrInt::new_letter_spacing(
            (letter_spacing_px.clamp(-1000.0, 1000.0) * f64::from(pango::SCALE)).round() as i32,
        ));
    }
    if colon_rise_ratio.is_finite()
        && colon_rise_ratio > 0.0
        && let Some(colon_idx) = text.find(':')
        && let Ok(start_idx) = u32::try_from(colon_idx)
        && let Some(end_idx) = start_idx.checked_add(1)
    {
        let rise_pango = (px_size * colon_rise_ratio.min(2.0) * f64::from(pango::SCALE)).round();
        if rise_pango.is_finite() && rise_pango >= 1.0 && rise_pango <= f64::from(i32::MAX) {
            let mut rise = AttrInt::new_rise(rise_pango as i32);
            rise.set_start_index(start_idx);
            rise.set_end_index(end_idx);
            attrs.insert(rise);
        }
    }
    layout.set_attributes(Some(&attrs));

    let (px_w, px_h) = layout.pixel_size();
    let x = (center_x - f64::from(px_w) * 0.5).round();
    let y = match box_h_opt {
        Some(bh) if bh.is_finite() => (top_y + (bh - f64::from(px_h)) * 0.5).round(),
        _ => top_y.round(),
    };

    if let Some((shadow_rgb, eff_alpha, dy)) = text_shadow_style(dark, shadow_alpha, px_size) {
        set_rgb_alpha(cr, shadow_rgb, eff_alpha);
        cr.move_to(x, y + dy);
        show_pango_layout(cr, &layout);
    }

    set_rgb_alpha(cr, color, alpha);
    cr.move_to(x, y);
    show_pango_layout(cr, &layout);

    (f64::from(px_w), f64::from(px_h))
}

/// Draw the top-right frosted Cairo vector battery badge (`tnum=1, zero=1`, proportional fill,
/// charging bolt, and low-battery warning border/tint). Returns `(left_x, center_y)`.
pub fn draw_battery_badge(
    cr: &Context,
    w: f64,
    s: f64,
    theme: &ResolvedTheme,
    sans_stack: &str,
    battery: &BatteryBadgeSpec,
) -> Result<(f64, f64), RenderError> {
    if !w.is_finite() || w <= 0.0 {
        return Ok((0.0, 0.0));
    }
    let s = if s.is_finite() {
        s.clamp(0.25, 8.0)
    } else {
        1.0
    };
    let r = &theme.roles;
    let dark = theme.mode.is_dark();
    let fs = theme_font_scale(theme);
    let margin = (32.0 * s).round();

    let layout = create_pango_layout(cr);
    let mut desc = FontDescription::new();
    desc.set_family(sans_stack);
    desc.set_weight(Weight::Semibold);
    desc.set_absolute_size((11.5 * s * fs).round() * f64::from(pango::SCALE));
    layout.set_font_description(Some(&desc));
    let attrs = AttrList::new();
    attrs.insert(AttrFontFeatures::new("tnum=1, zero=1"));
    layout.set_attributes(Some(&attrs));
    layout.set_text(&battery.label);

    let (tw, th) = layout.pixel_size();
    let icon_w = (20.0 * s).round();
    let icon_h = (10.5 * s).round();
    let nub_w = (2.0 * s).round().max(1.5);
    let gap = (7.0 * s).round();
    let pad_x = (10.5 * s).round();
    let pad_y = (4.5 * s).round();

    let bw = pad_x * 2.0 + icon_w + nub_w + gap + f64::from(tw);
    let bh = f64::from(th).max(icon_h + 2.0 * s) + pad_y * 2.0;
    let bx = (w - margin - (12.0 * s).round() - bw).round();
    let by = (margin + (32.0 * s * fs.clamp(0.95, 1.2)).round()).round();

    let accent_rgb = if battery.low {
        r.warning
    } else if battery.charging || battery.full {
        r.success
    } else {
        r.ink_secondary
    };

    let radius = pill_corner_radius(theme, bh, s);
    rounded_rect(cr, bx, by, bw, bh, radius);
    set_rgb_alpha(cr, r.surface_card, glass_surface_alpha(theme, 0.86, false));
    cr.fill()?;
    draw_liquid_glass_specular_rim(cr, bx, by, bw, bh, radius, s, dark)?;

    rounded_rect(cr, bx, by, bw, bh, radius);
    cr.set_line_width((f64::from(theme.geometry.border_width_px.max(1)) * s).max(1.0));
    set_rgb_alpha(
        cr,
        if battery.low {
            r.warning
        } else {
            r.hairline_strong
        },
        if battery.low { 0.78 } else { 0.62 },
    );
    cr.stroke()?;

    let ix = bx + pad_x;
    let iy = (by + (bh - icon_h) * 0.5).round();
    let shell_r = (2.2 * s).min(icon_h * 0.35);
    rounded_rect(cr, ix, iy, icon_w, icon_h, shell_r);
    cr.set_line_width((1.2 * s).max(1.0));
    set_rgb_alpha(cr, accent_rgb, 0.88);
    cr.stroke()?;

    let nub_h = (icon_h * 0.44).round().max(3.0 * s);
    rounded_rect(
        cr,
        ix + icon_w + (0.8 * s),
        iy + (icon_h - nub_h) * 0.5,
        nub_w,
        nub_h,
        (0.8 * s).max(0.5),
    );
    set_rgb_alpha(cr, accent_rgb, 0.78);
    cr.fill()?;

    let inset = (1.8 * s).max(1.5);
    let inner_w = (icon_w - inset * 2.0).max(2.0);
    let fill_frac = f64::from(battery.percent.min(100)) / 100.0;
    let min_fill = if battery.percent > 0 {
        (1.5 * s).min(inner_w)
    } else {
        0.0
    };
    let fill_w = (inner_w * fill_frac).clamp(min_fill, inner_w);
    if fill_w > 0.1 {
        rounded_rect(
            cr,
            ix + inset,
            iy + inset,
            fill_w,
            (icon_h - inset * 2.0).max(2.0),
            (1.1 * s).min(2.0),
        );
        set_rgb_alpha(cr, accent_rgb, 0.92);
        cr.fill()?;
    }

    if battery.charging {
        let pole_fg = if dark { Rgb::BLACK } else { Rgb::WHITE };
        let b_cx = ix + icon_w * 0.5;
        let b_cy = iy + icon_h * 0.5;
        cr.new_sub_path();
        cr.move_to(b_cx + 0.8 * s, b_cy - 3.6 * s);
        cr.line_to(b_cx - 2.2 * s, b_cy + 0.4 * s);
        cr.line_to(b_cx + 0.1 * s, b_cy + 0.4 * s);
        cr.line_to(b_cx - 0.8 * s, b_cy + 3.6 * s);
        cr.line_to(b_cx + 2.2 * s, b_cy - 0.4 * s);
        cr.line_to(b_cx - 0.1 * s, b_cy - 0.4 * s);
        cr.close_path();
        set_rgb_alpha(cr, pole_fg, 0.92);
        cr.fill()?;
    }

    let pole = if dark { Rgb::WHITE } else { Rgb::BLACK };
    let text_rgb = if battery.low {
        r.warning.enforce_contrast(pole, r.surface_card, WCAG_AA_NORMAL)
    } else {
        r.ink_secondary
            .enforce_contrast(pole, r.surface_card, WCAG_AA_NORMAL)
    };
    set_rgb_alpha(cr, text_rgb, 0.95);
    cr.move_to(ix + icon_w + nub_w + gap, by + (bh - f64::from(th)) * 0.5);
    show_pango_layout(cr, &layout);
    Ok((bx, by + bh * 0.5))
}

#[cfg(test)]
mod tests {
    use super::*;
    use cairo::{Format, ImageSurface};
    use niridesk_design::{ColorMode, EyeCareMode, default_preset};

    #[test]
    fn battery_badge_renders_without_panic() {
        let theme = default_preset().resolve(ColorMode::Dark, EyeCareMode::Standard, false);
        let surf = ImageSurface::create(Format::Rgb24, 480, 120).expect("surface");
        let cr = Context::new(&surf).expect("context");
        let spec = BatteryBadgeSpec {
            label: "82%".to_string(),
            percent: 82,
            charging: true,
            full: false,
            low: false,
        };
        let (bx, cy) =
            draw_battery_badge(&cr, 480.0, 1.0, &theme, "Sans", &spec).expect("badge");
        assert!(bx > 0.0 && bx < 480.0);
        assert!(cy > 0.0 && cy < 120.0);
    }

    #[test]
    fn non_finite_inputs_do_not_panic_or_poison_cairo() {
        assert_eq!(text_shadow_style(true, f64::NAN, 24.0), None);
        assert_eq!(text_shadow_style(true, 0.5, f64::NAN), None);
        assert_eq!(text_shadow_style(false, 0.5, f64::INFINITY), None);
        assert_eq!(text_shadow_style(false, 0.5, 0.0), None);

        let theme = default_preset().resolve(ColorMode::Dark, EyeCareMode::Standard, false);
        let surf = ImageSurface::create(Format::Rgb24, 320, 120).expect("surface");
        let cr = Context::new(&surf).expect("context");
        assert_eq!(
            draw_centered_text_inner(
                &cr,
                160.0,
                20.0,
                Some(f64::NAN),
                "12:34",
                "Sans",
                f64::NAN,
                Weight::Normal,
                true,
                true,
                f64::INFINITY,
                f64::INFINITY,
                Rgb::WHITE,
                f64::NAN,
                f64::NAN,
                true,
            ),
            (0.0, 0.0)
        );
        let (tw, th) = draw_centered_text_inner(
            &cr,
            160.0,
            20.0,
            Some(f64::NAN),
            "12:34",
            "Sans",
            24.0,
            Weight::Normal,
            true,
            true,
            f64::INFINITY,
            f64::INFINITY,
            Rgb::WHITE,
            f64::NAN,
            f64::NAN,
            true,
        );
        assert!(tw > 0.0 && th > 0.0);
        let spec = BatteryBadgeSpec {
            label: "5%".to_string(),
            percent: 5,
            charging: false,
            full: false,
            low: true,
        };
        assert_eq!(
            draw_battery_badge(&cr, f64::NAN, 1.0, &theme, "Sans", &spec).expect("nan width"),
            (0.0, 0.0)
        );
        let (bx, cy) =
            draw_battery_badge(&cr, 320.0, f64::NAN, &theme, "Sans", &spec).expect("nan scale");
        assert!(bx.is_finite() && cy.is_finite());
        assert!(cr.status().is_ok());
    }
}
