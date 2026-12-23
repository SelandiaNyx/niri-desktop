//! Chrome captions, battery/layout/status badges, selector pills, footer hint & power action
//! pill renderers for `niridesk-greeter::renderer`.

use std::f64::consts::TAU;

use cairo::Context;
use niridesk_backdrop::{
    BatteryBadgeSpec, control_corner_radius, create_pango_layout,
    draw_battery_badge as draw_shared_battery_badge, draw_liquid_glass_specular_rim,
    glass_surface_alpha, pill_corner_radius, rounded_rect, set_rgb_alpha, show_pango_layout,
    theme_font_scale,
};
use niridesk_lock::renderer::RenderError;
use niridesk_design::{ResolvedTheme, Rgb, WCAG_AA_NORMAL};
use niridesk_ipc::UiLocale;
use pango::{AttrFontFeatures, AttrInt, AttrList, EllipsizeMode, FontDescription, Weight};

use super::capsule_icons::{
    draw_vector_desktop_icon, draw_vector_power_icon, draw_vector_reboot_icon, draw_vector_user_icon,
};
use super::types_copy::{
    GreeterAuthVisualState, GreeterFocus, HitRect, status_badge_label, top_right_theme_caption,
};
use crate::power::PowerAction;
use crate::power_badge::BatteryStatus;

#[allow(clippy::too_many_arguments)]
pub(super) fn draw_vertically_centered_text(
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
    niridesk_backdrop::draw_vertically_centered_text(
        cr,
        center_x,
        box_top,
        box_h,
        text,
        families,
        px_size,
        weight,
        tabular_nums,
        letter_spacing_px,
        color,
        alpha,
        0.0,
        dark,
    )
}

pub(super) fn draw_top_corner_captions(
    cr: &Context,
    w: f64,
    s: f64,
    vs: f64,
    theme: &ResolvedTheme,
    locale: UiLocale,
    sans_stack: &str,
) {
    let r = &theme.roles;
    let dark = theme.mode.is_dark();
    let fs = theme_font_scale(theme);
    let margin = (32.0 * s).round();
    let header_px = (12.5 * vs * fs).round();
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
    attrs.insert(AttrInt::new_letter_spacing(
        (0.7 * s * f64::from(pango::SCALE)) as i32,
    ));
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

    let right_text = top_right_theme_caption(locale, theme);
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
pub(super) fn draw_battery_badge(
    cr: &Context,
    w: f64,
    s: f64,
    theme: &ResolvedTheme,
    sans_stack: &str,
    battery: BatteryStatus,
) -> Result<(f64, f64), RenderError> {
    let spec = BatteryBadgeSpec {
        label: battery.percent_label(),
        percent: battery.percent,
        charging: battery.charging,
        full: battery.full,
        low: battery.low,
    };
    draw_shared_battery_badge(cr, w, s, theme, sans_stack, &spec)
}

#[allow(clippy::too_many_arguments)]
pub(super) fn draw_layout_short_pill(
    cr: &Context,
    right_edge: f64,
    align_center_y: Option<f64>,
    s: f64,
    theme: &ResolvedTheme,
    sans_stack: &str,
    tag: &str,
) -> Result<(), RenderError> {
    let r = &theme.roles;
    let dark = theme.mode.is_dark();
    let fs = theme_font_scale(theme);
    let margin = (32.0 * s).round();
    let layout = create_pango_layout(cr);
    let mut desc = FontDescription::new();
    desc.set_family(sans_stack);
    desc.set_weight(Weight::Semibold);
    desc.set_absolute_size((11.0 * s * fs).round() * f64::from(pango::SCALE));
    layout.set_font_description(Some(&desc));
    layout.set_text(tag);

    let (tw, th) = layout.pixel_size();
    let pad_x = (10.0 * s).round();
    let pad_y = (3.5 * s).round();
    let bw = f64::from(tw) + pad_x * 2.0;
    let bh = f64::from(th) + pad_y * 2.0;
    let bx = (right_edge - bw).round();
    let by = match align_center_y {
        Some(cy) => (cy - bh * 0.5).round(),
        None => (margin + (30.0 * s * fs.clamp(0.95, 1.2)).round()).round(),
    };
    let radius = pill_corner_radius(theme, bh, s);

    rounded_rect(cr, bx, by, bw, bh, radius);
    set_rgb_alpha(cr, r.surface_card, glass_surface_alpha(theme, 0.88, false));
    cr.fill()?;
    draw_liquid_glass_specular_rim(cr, bx, by, bw, bh, radius, s, dark)?;

    rounded_rect(cr, bx, by, bw, bh, radius);
    cr.set_line_width((f64::from(theme.geometry.border_width_px.max(1)) * s).max(1.0));
    set_rgb_alpha(cr, r.hairline_strong, 0.65);
    cr.stroke()?;

    let pole = if dark { Rgb::WHITE } else { Rgb::BLACK };
    let text_rgb = r.ink_secondary.enforce_contrast(pole, r.surface_card, WCAG_AA_NORMAL);
    set_rgb_alpha(cr, text_rgb, 0.94);
    cr.move_to(bx + pad_x, by + pad_y);
    show_pango_layout(cr, &layout);
    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub(super) fn draw_status_overline_badge(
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
    let r = &theme.roles;
    let dark = theme.mode.is_dark();
    let fs = theme_font_scale(theme);
    let dot_color = match auth_state {
        GreeterAuthVisualState::Verifying { .. }
        | GreeterAuthVisualState::StartingSession { .. } => r.success,
        GreeterAuthVisualState::Error { .. } => r.error,
        GreeterAuthVisualState::TypingVisible { .. } => r.secondary,
        GreeterAuthVisualState::TypingSecret { .. } | GreeterAuthVisualState::Idle { .. } => {
            r.accent
        }
    };
    let label = status_badge_label(locale, focus, auth_state);

    let layout = create_pango_layout(cr);
    let mut desc = FontDescription::new();
    desc.set_family(sans_stack);
    desc.set_weight(Weight::Semibold);
    desc.set_absolute_size((12.0 * s * fs).round() * f64::from(pango::SCALE));
    layout.set_font_description(Some(&desc));
    let attrs = AttrList::new();
    attrs.insert(AttrInt::new_letter_spacing(
        (0.8 * s * f64::from(pango::SCALE)) as i32,
    ));
    layout.set_attributes(Some(&attrs));
    layout.set_text(label);

    let (tw, th) = layout.pixel_size();
    let dot_r = (3.5 * s).round();
    let gap = (8.0 * s).round();
    let pad_x = (14.0 * s).round();
    let pad_y = (5.0 * s).round();
    let box_w = dot_r * 2.0 + gap + f64::from(tw) + pad_x * 2.0;
    let box_h = f64::from(th) + pad_y * 2.0;
    let bx = (center_x - box_w * 0.5).round();
    let radius = pill_corner_radius(theme, box_h, s);

    rounded_rect(cr, bx, top_y, box_w, box_h, radius);
    set_rgb_alpha(cr, r.surface_card, glass_surface_alpha(theme, 0.82, false));
    let _ = cr.fill();
    let _ = draw_liquid_glass_specular_rim(cr, bx, top_y, box_w, box_h, radius, s, dark);

    rounded_rect(cr, bx, top_y, box_w, box_h, radius);
    cr.set_line_width((f64::from(theme.geometry.border_width_px.max(1)) * s).max(1.0));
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

#[allow(clippy::too_many_arguments)]
pub(super) fn draw_frosted_status_badge(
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
    let r = &theme.roles;
    let dark = theme.mode.is_dark();
    let layout = create_pango_layout(cr);
    let mut desc = FontDescription::new();
    desc.set_family(sans_stack);
    desc.set_weight(weight);
    desc.set_absolute_size(font_px * f64::from(pango::SCALE));
    layout.set_font_description(Some(&desc));
    layout.set_width((560.0 * s * f64::from(pango::SCALE)).round() as i32);
    layout.set_ellipsize(EllipsizeMode::End);
    layout.set_text(text);

    let (tw, th) = layout.pixel_size();
    let pad_x = (14.0 * s).round();
    let pad_y = (5.0 * s).round();
    let bw = f64::from(tw) + pad_x * 2.0;
    let bh = f64::from(th) + pad_y * 2.0;
    let bx = (center_x - bw * 0.5).round();
    let radius = pill_corner_radius(theme, bh, s);

    let base_fill = r.surface_card.mix(tint_rgb, tint_alpha);
    let target_pole = if dark { Rgb::WHITE } else { Rgb::BLACK };
    let text_color = tint_rgb.enforce_contrast(target_pole, base_fill, WCAG_AA_NORMAL);

    rounded_rect(cr, bx, top_y, bw, bh, radius);
    set_rgb_alpha(cr, r.surface_card, glass_surface_alpha(theme, 0.96, true));
    cr.fill_preserve()?;
    set_rgb_alpha(cr, tint_rgb, tint_alpha);
    cr.fill()?;
    draw_liquid_glass_specular_rim(cr, bx, top_y, bw, bh, radius, s, dark)?;

    rounded_rect(cr, bx, top_y, bw, bh, radius);
    cr.set_line_width(border_width_px.max(1.0));
    set_rgb_alpha(cr, tint_rgb, border_alpha);
    cr.stroke()?;

    set_rgb_alpha(cr, text_color, 1.0);
    cr.move_to(bx + pad_x, top_y + pad_y);
    show_pango_layout(cr, &layout);
    Ok(bh)
}

#[allow(clippy::too_many_arguments)]
pub(super) fn draw_selector_pill(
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
    let r = &theme.roles;
    let dark = theme.mode.is_dark();
    let fs = theme_font_scale(theme);
    let pole = if dark { Rgb::WHITE } else { Rgb::BLACK };
    let radius = pill_corner_radius(theme, rect.h, s);

    // Subtle elevation shadow calibrated to `theme.elevation.shadow_alpha`.
    let shadow_a = if dark {
        (f64::from(theme.elevation.shadow_alpha) * 0.40).clamp(0.10, 0.22)
    } else {
        (f64::from(theme.elevation.shadow_alpha) * 0.16).clamp(0.04, 0.10)
    };
    rounded_rect(
        cr,
        rect.x - 1.5 * s,
        rect.y + 3.0 * s,
        rect.w + 3.0 * s,
        rect.h + 2.0 * s,
        radius + 1.5 * s,
    );
    set_rgb_alpha(cr, Rgb::BLACK, shadow_a);
    cr.fill()?;

    // Spatial Glass frosted card surface + 1px Liquid Glass specular top rim.
    rounded_rect(cr, rect.x, rect.y, rect.w, rect.h, radius);
    let tier = if is_focused || is_hovered { 0.96 } else { 0.84 };
    set_rgb_alpha(cr, r.surface_card, glass_surface_alpha(theme, tier, true));
    cr.fill()?;
    draw_liquid_glass_specular_rim(cr, rect.x, rect.y, rect.w, rect.h, radius, s, dark)?;

    let (border_rgb, border_alpha, border_w) = if is_focused {
        (r.accent, 0.96, 1.8 * s)
    } else if is_hovered {
        (r.accent.mix(r.hairline_strong, 0.35), 0.88, 1.4 * s)
    } else {
        (r.hairline_strong, 0.58, f64::from(theme.geometry.border_width_px.max(1)) * s)
    };
    rounded_rect(cr, rect.x, rect.y, rect.w, rect.h, radius);
    cr.set_line_width(border_w.max(1.0));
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
    if let Some(kc) = keycap {
        let kc_w = (26.0 * s * fs.clamp(0.95, 1.15)).round();
        let kc_h = (20.0 * s * fs.clamp(0.95, 1.15)).round();
        let kc_x = rect.x + rect.w - kc_w - (10.0 * s).round();
        let kc_y = (icon_cy - kc_h * 0.5).round();
        let kc_r = control_corner_radius(theme, kc_h, s);
        rounded_rect(cr, kc_x, kc_y, kc_w, kc_h, kc_r);
        set_rgb_alpha(cr, r.surface_high, 0.84);
        cr.fill()?;
        draw_liquid_glass_specular_rim(cr, kc_x, kc_y, kc_w, kc_h, kc_r, s, dark)?;

        rounded_rect(cr, kc_x, kc_y, kc_w, kc_h, kc_r);
        cr.set_line_width((0.9 * s).max(1.0));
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
            kc,
            mono_stack,
            (10.0 * s * fs.clamp(0.90, 1.15)).round(),
            Weight::Bold,
            true,
            0.0,
            kc_fg,
            0.92,
            dark,
        );
        right_reserve = kc_w + (18.0 * s).round();
    }

    // Main label text (ellipsized cleanly inside remaining width)
    let text_x = rect.x + (36.0 * s).round();
    let max_text_w = (rect.w - (36.0 * s).round() - right_reserve).max(24.0 * s);
    let layout = create_pango_layout(cr);
    let mut desc = FontDescription::new();
    desc.set_family(sans_stack);
    desc.set_weight(if is_focused {
        Weight::Semibold
    } else {
        Weight::Medium
    });
    desc.set_absolute_size((13.0 * s * fs).round() * f64::from(pango::SCALE));
    layout.set_font_description(Some(&desc));
    layout.set_width((max_text_w * f64::from(pango::SCALE)).round() as i32);
    layout.set_ellipsize(EllipsizeMode::End);
    layout.set_text(label);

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


#[allow(clippy::too_many_arguments)]
pub(super) fn draw_footer_hint_pill(
    cr: &Context,
    center_x: f64,
    top_y: f64,
    s: f64,
    vs: f64,
    theme: &ResolvedTheme,
    sans_stack: &str,
    text: &str,
) -> Result<f64, RenderError> {
    let r = &theme.roles;
    let dark = theme.mode.is_dark();
    let fs = theme_font_scale(theme);
    let layout = create_pango_layout(cr);
    let mut desc = FontDescription::new();
    desc.set_family(sans_stack);
    desc.set_weight(Weight::Medium);
    desc.set_absolute_size((13.0 * vs * fs).round() * f64::from(pango::SCALE));
    layout.set_font_description(Some(&desc));
    let attrs = AttrList::new();
    attrs.insert(AttrFontFeatures::new("tnum=1, zero=1"));
    attrs.insert(AttrInt::new_letter_spacing(
        (0.35 * s * f64::from(pango::SCALE)) as i32,
    ));
    layout.set_attributes(Some(&attrs));
    layout.set_text(text);

    let (tw, th) = layout.pixel_size();
    let pad_x = (16.0 * s).round();
    let pad_y = (6.0 * s).round();
    let box_w = f64::from(tw) + pad_x * 2.0;
    let box_h = f64::from(th) + pad_y * 2.0;
    let bx = (center_x - box_w * 0.5).round();
    let radius = pill_corner_radius(theme, box_h, s);

    rounded_rect(cr, bx, top_y, box_w, box_h, radius);
    set_rgb_alpha(cr, r.surface_card, glass_surface_alpha(theme, 0.58, false));
    cr.fill()?;
    draw_liquid_glass_specular_rim(cr, bx, top_y, box_w, box_h, radius, s, dark)?;

    rounded_rect(cr, bx, top_y, box_w, box_h, radius);
    cr.set_line_width((f64::from(theme.geometry.border_width_px.max(1)) * s).max(1.0));
    set_rgb_alpha(cr, r.hairline, if dark { 0.55 } else { 0.65 });
    cr.stroke()?;

    let pole = if dark { Rgb::WHITE } else { Rgb::BLACK };
    let text_rgb = r.ink_secondary.enforce_contrast(pole, r.surface_card, WCAG_AA_NORMAL);
    set_rgb_alpha(cr, text_rgb, 0.92);
    cr.move_to(bx + pad_x, top_y + pad_y);
    show_pango_layout(cr, &layout);
    Ok(box_h)
}

#[allow(clippy::too_many_arguments)]
pub(super) fn draw_power_action_pill(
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
    let r = &theme.roles;
    let dark = theme.mode.is_dark();
    let fs = theme_font_scale(theme);
    let pole = if dark { Rgb::WHITE } else { Rgb::BLACK };

    let layout = create_pango_layout(cr);
    let mut desc = FontDescription::new();
    desc.set_family(sans_stack);
    desc.set_weight(if is_armed {
        Weight::Semibold
    } else {
        Weight::Medium
    });
    desc.set_absolute_size((12.5 * s * fs).round() * f64::from(pango::SCALE));
    layout.set_font_description(Some(&desc));
    layout.set_text(label);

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

    let radius = pill_corner_radius(theme, box_h, s);
    let base_tier = if is_armed || is_hovered { 0.96 } else { 0.68 };
    let armed_tint_alpha = if dark { 0.22 } else { 0.14 };
    rounded_rect(cr, bx, top_y, bw, box_h, radius);
    set_rgb_alpha(cr, r.surface_card, glass_surface_alpha(theme, base_tier, true));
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
        if is_armed {
            1.5 * s
        } else {
            f64::from(theme.geometry.border_width_px.max(1)) * s
        }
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
