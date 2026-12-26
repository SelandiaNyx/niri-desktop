//! Frosted user/session selector pill renderer for `niridesk-greeter::renderer::chrome_widgets`.
//!
//! - **Owns**: `draw_selector_pill` including its elevation shadow, Spatial Glass rim, vector
//!   icon, optional miniature keycap, ellipsized label, and focused caret.
//! - **Does NOT own**: Icon path geometry (`capsule_icons.rs`) or hit-map storage (`types_copy.rs`).
//! - **Safety & degradation boundary**: Invalid/non-finite `HitRect` or scale values return `Ok(())`
//!   without poisoning Cairo; labels and keycaps pass through `sanitize_display_text` so Bidi
//!   overrides and control characters cannot spoof account or session names.

use cairo::Context;
use niridesk_backdrop::{
    control_corner_radius, create_pango_layout, draw_liquid_glass_specular_rim,
    glass_surface_alpha, pill_corner_radius, rounded_rect, set_rgb_alpha, show_pango_layout,
    theme_font_scale,
};
use niridesk_design::{ResolvedTheme, Rgb, WCAG_AA_NORMAL};
use niridesk_lock::renderer::RenderError;
use pango::{EllipsizeMode, FontDescription, Weight};

use super::super::capsule_icons::{draw_vector_desktop_icon, draw_vector_user_icon};
use super::super::types_copy::HitRect;
use super::captions_and_badges::draw_vertically_centered_text;
use super::guards::{
    MAX_FONT_PX, MAX_KEYCAP_CHARS, MAX_SELECTOR_LABEL_CHARS, finite_or, safe_alpha,
    safe_hit_rect, safe_pango_width_i32, safe_positive, safe_radius, safe_scale,
    sanitize_display_text,
};

#[allow(clippy::too_many_arguments)] // Cairo selector pill takes rect, theme, fonts, label, keycap, and flags (11 > 7).
pub(in super::super) fn draw_selector_pill(
    cr: &Context,
    rect: HitRect,
    s: f64,
    theme: &ResolvedTheme,
    sans_stack: &str,
    mono_stack: &str,
    label: &str,
    keycap: Option<&str>,
    is_focused: bool,
    is_hovered: bool,
    is_user_icon: bool,
) -> Result<(), RenderError> {
    let Some(rect) = safe_hit_rect(rect) else {
        return Ok(());
    };
    let s = safe_scale(s);
    let r = &theme.roles;
    let dark = theme.mode.is_dark();
    let fs = safe_positive(theme_font_scale(theme), 1.0);
    let pole = if dark { Rgb::WHITE } else { Rgb::BLACK };
    let radius = safe_radius(pill_corner_radius(theme, rect.h, s), rect.h);

    // Subtle elevation shadow calibrated to `theme.elevation.shadow_alpha`.
    let raw_shadow = finite_or(f64::from(theme.elevation.shadow_alpha), 0.25);
    let shadow_a = if dark {
        (raw_shadow * 0.40).clamp(0.10, 0.22)
    } else {
        (raw_shadow * 0.16).clamp(0.04, 0.10)
    };
    rounded_rect(
        cr,
        rect.x - 1.5 * s,
        rect.y + 3.0 * s,
        rect.w + 3.0 * s,
        rect.h + 2.0 * s,
        safe_radius(radius + 1.5 * s, rect.h + 2.0 * s),
    );
    set_rgb_alpha(cr, Rgb::BLACK, shadow_a);
    cr.fill()?;

    // Spatial Glass frosted card surface + 1px Liquid Glass specular top rim.
    rounded_rect(cr, rect.x, rect.y, rect.w, rect.h, radius);
    let tier = if is_focused || is_hovered { 0.96 } else { 0.84 };
    set_rgb_alpha(cr, r.surface_card, safe_alpha(glass_surface_alpha(theme, tier, true)));
    cr.fill()?;
    draw_liquid_glass_specular_rim(cr, rect.x, rect.y, rect.w, rect.h, radius, s, dark)?;

    let (border_rgb, border_alpha, border_w) = if is_focused {
        (r.accent, 0.96, 1.8 * s)
    } else if is_hovered {
        (r.accent.mix(r.hairline_strong, 0.35), 0.88, 1.4 * s)
    } else {
        (
            r.hairline_strong,
            0.58,
            f64::from(theme.geometry.border_width_px.max(1)) * s,
        )
    };
    rounded_rect(cr, rect.x, rect.y, rect.w, rect.h, radius);
    cr.set_line_width(safe_positive(border_w, 1.0).max(1.0));
    set_rgb_alpha(cr, border_rgb, border_alpha);
    cr.stroke()?;

    // Left vector glyph
    let icon_cx = rect.x + (20.0 * s).round();
    let icon_cy = rect.y + rect.h * 0.5;
    let icon_rgb = if is_focused || is_hovered {
        r.accent.enforce_contrast(pole, r.surface_card, WCAG_AA_NORMAL)
    } else {
        r.ink_secondary.enforce_contrast(pole, r.surface_card, WCAG_AA_NORMAL)
    };
    if is_user_icon {
        draw_vector_user_icon(cr, icon_cx, icon_cy, s, icon_rgb, 0.94)?;
    } else {
        draw_vector_desktop_icon(cr, icon_cx, icon_cy, s, icon_rgb, 0.94)?;
    }

    // Optional right-side miniature keycap (`F2` / `Tab` / `F3`) aligned to `control_radius_px`.
    let mut right_reserve = (14.0 * s).round();
    if let Some(kc_raw) = keycap {
        let kc = sanitize_display_text(kc_raw, MAX_KEYCAP_CHARS);
        if !kc.is_empty() {
            let kc_w = (26.0 * s * fs.clamp(0.95, 1.15)).round();
            let kc_h = (20.0 * s * fs.clamp(0.95, 1.15)).round();
            let kc_x = rect.x + rect.w - kc_w - (10.0 * s).round();
            let kc_y = (icon_cy - kc_h * 0.5).round();
            let kc_r = safe_radius(control_corner_radius(theme, kc_h, s), kc_h);
            rounded_rect(cr, kc_x, kc_y, kc_w, kc_h, kc_r);
            set_rgb_alpha(cr, r.surface_high, 0.84);
            cr.fill()?;
            draw_liquid_glass_specular_rim(cr, kc_x, kc_y, kc_w, kc_h, kc_r, s, dark)?;

            rounded_rect(cr, kc_x, kc_y, kc_w, kc_h, kc_r);
            cr.set_line_width(safe_positive(0.9 * s, 1.0).max(1.0));
            set_rgb_alpha(cr, r.hairline_strong, 0.55);
            cr.stroke()?;

            let kc_fg = r
                .ink_secondary
                .enforce_contrast(pole, r.surface_high, WCAG_AA_NORMAL);
            draw_vertically_centered_text(
                cr,
                kc_x + kc_w * 0.5,
                kc_y,
                kc_h,
                &kc,
                mono_stack,
                (10.0 * s * fs.clamp(0.90, 1.15)).round().clamp(1.0, MAX_FONT_PX),
                Weight::Bold,
                true,
                0.0,
                kc_fg,
                0.92,
                dark,
            );
            right_reserve = kc_w + (18.0 * s).round();
        }
    }

    // Main label text (sanitized and ellipsized cleanly inside remaining width)
    let clean_label = sanitize_display_text(label, MAX_SELECTOR_LABEL_CHARS);
    let text_x = rect.x + (36.0 * s).round();
    let max_text_w = (rect.w - (36.0 * s).round() - right_reserve).max(24.0 * s);
    let font_px = (13.0 * s * fs).round().clamp(1.0, MAX_FONT_PX);

    let layout = create_pango_layout(cr);
    let mut desc = FontDescription::new();
    desc.set_family(sans_stack);
    desc.set_weight(if is_focused {
        Weight::Semibold
    } else {
        Weight::Medium
    });
    desc.set_absolute_size(font_px * f64::from(pango::SCALE));
    layout.set_font_description(Some(&desc));
    layout.set_width(safe_pango_width_i32(max_text_w));
    layout.set_ellipsize(EllipsizeMode::End);
    layout.set_text(&clean_label);

    let (tw, th) = layout.pixel_size();
    let ty = (rect.y + (rect.h - f64::from(th)) * 0.5).round();
    let label_rgb = r.ink.enforce_contrast(pole, r.surface_card, WCAG_AA_NORMAL);
    set_rgb_alpha(cr, label_rgb, if is_focused { 1.0 } else { 0.94 });
    cr.move_to(text_x, ty);
    show_pango_layout(cr, &layout);

    if is_focused {
        let caret_x = (text_x + f64::from(tw) + 2.0 * s).min(rect.x + rect.w - right_reserve);
        let caret_h = (15.0 * s * fs.clamp(0.95, 1.15)).round();
        let caret_y = (icon_cy - caret_h * 0.5).round();
        set_rgb_alpha(cr, r.accent, 0.95);
        cr.rectangle(caret_x, caret_y, (1.8 * s).max(1.5), caret_h);
        cr.fill()?;
    }

    Ok(())
}
