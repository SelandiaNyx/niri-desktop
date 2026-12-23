//! Footer hint pill, status overline/frosted badges, error feedback pill, tactile password
//! capsule, and vector padlock icon for `niridesk-lock::renderer`.

use std::f64::consts::{PI, TAU};

use cairo::Context;
use niridesk_backdrop::{
    RenderError, capsule_corner_radius, control_corner_radius, create_pango_layout,
    draw_liquid_glass_specular_rim, draw_vertically_centered_text, glass_surface_alpha,
    pill_corner_radius, rounded_rect, set_rgb_alpha, show_pango_layout, theme_font_scale,
};
use niridesk_design::{ResolvedTheme, Rgb, WCAG_AA_NORMAL};
use niridesk_ipc::UiLocale;
use pango::{AttrFontFeatures, AttrInt, AttrList, FontDescription, Weight};

use super::types_copy::{
    AuthVisualState, capsule_error_label, capsule_idle_placeholder, capsule_verifying_label,
    status_badge_label, verifying_pulse_factor,
};

#[allow(clippy::too_many_arguments)]
pub(super) fn draw_footer_pill(
    cr: &Context,
    center_x: f64,
    top_y: f64,
    s: f64,
    vs: f64,
    theme: &ResolvedTheme,
    sans_stack: &str,
    text: &str,
) -> Result<(), RenderError> {
    let r = &theme.roles;
    let dark = theme.mode.is_dark();
    let fs = theme_font_scale(theme);
    let layout = create_pango_layout(cr);
    let mut desc = FontDescription::new();
    desc.set_family(sans_stack);
    desc.set_weight(Weight::Medium);
    desc.set_absolute_size((13.5 * vs * fs).round() * f64::from(pango::SCALE));
    layout.set_font_description(Some(&desc));
    let attrs = AttrList::new();
    attrs.insert(AttrFontFeatures::new("tnum=1, zero=1"));
    attrs.insert(AttrInt::new_letter_spacing(
        (0.4 * s * f64::from(pango::SCALE)) as i32,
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
    auth_state: &AuthVisualState,
    sans_stack: &str,
) {
    let r = &theme.roles;
    let dark = theme.mode.is_dark();
    let fs = theme_font_scale(theme);
    let dot_color = match auth_state {
        AuthVisualState::Verifying { .. } => r.success,
        AuthVisualState::Error { .. } => r.error,
        AuthVisualState::Typing { .. } | AuthVisualState::Idle { .. } => r.accent,
    };
    let label = status_badge_label(locale, auth_state);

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
    let content_w = dot_r * 2.0 + gap + f64::from(tw);
    let box_w = content_w + pad_x * 2.0;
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
) -> Result<(), RenderError> {
    let r = &theme.roles;
    let dark = theme.mode.is_dark();
    let layout = create_pango_layout(cr);
    let mut desc = FontDescription::new();
    desc.set_family(sans_stack);
    desc.set_weight(weight);
    desc.set_absolute_size(font_px * f64::from(pango::SCALE));
    layout.set_font_description(Some(&desc));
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
    Ok(())
}

pub(super) fn draw_error_feedback_pill(
    cr: &Context,
    center_x: f64,
    top_y: f64,
    s: f64,
    theme: &ResolvedTheme,
    sans_stack: &str,
    message: &str,
) -> Result<(), RenderError> {
    let dark = theme.mode.is_dark();
    let fs = theme_font_scale(theme);
    draw_frosted_status_badge(
        cr,
        center_x,
        top_y,
        s,
        theme,
        sans_stack,
        message,
        (13.0 * s * fs).round(),
        Weight::Semibold,
        theme.roles.error,
        0.12,
        1.0 * s,
        if dark { 0.90 } else { 0.82 },
    )
}

#[allow(clippy::too_many_arguments)]
pub(super) fn draw_password_capsule(
    cr: &Context,
    x: f64,
    y: f64,
    w: f64,
    h: f64,
    s: f64,
    theme: &ResolvedTheme,
    locale: UiLocale,
    auth_state: &AuthVisualState,
    sans_stack: &str,
    mono_stack: &str,
) -> Result<(), RenderError> {
    let r = &theme.roles;
    let dark = theme.mode.is_dark();
    let fs = theme_font_scale(theme);
    let pole = if dark { Rgb::WHITE } else { Rgb::BLACK };

    let radius = capsule_corner_radius(theme, h, s);
    let shadow_layer_alpha = if dark {
        (f64::from(theme.elevation.shadow_alpha) * 0.30).clamp(0.08, 0.16)
    } else {
        (f64::from(theme.elevation.shadow_alpha) * 0.14).clamp(0.03, 0.08)
    };

    for i in 0..3 {
        let spread = f64::from(i + 1) * 3.5 * s;
        let dy = (6.0 + f64::from(i) * 3.0) * s;
        rounded_rect(
            cr,
            x - spread,
            y - spread * 0.4 + dy,
            w + spread * 2.0,
            h + spread * 1.4,
            radius + spread,
        );
        set_rgb_alpha(cr, Rgb::BLACK, shadow_layer_alpha);
        cr.fill()?;
    }

    rounded_rect(cr, x, y, w, h, radius);
    set_rgb_alpha(cr, r.surface_card, glass_surface_alpha(theme, 0.96, true));
    cr.fill()?;

    // Liquid Glass inset 1px top specular highlight arc (`0.14` dark / `0.55` light).
    draw_liquid_glass_specular_rim(cr, x, y, w, h, radius, s, dark)?;

    if theme.geometry.accent_spine_px > 0 {
        cr.save()?;
        rounded_rect(cr, x, y, w, h, radius);
        cr.clip();
        let spine_color = match auth_state {
            AuthVisualState::Verifying { .. } => r.success,
            AuthVisualState::Error { .. } => r.error,
            _ => r.accent,
        };
        set_rgb_alpha(cr, spine_color, 0.92);
        let spine_w = (f64::from(theme.geometry.accent_spine_px) * s).clamp(2.0 * s, 3.5 * s);
        rounded_rect(
            cr,
            x + (5.0 * s),
            y + (13.0 * s),
            spine_w,
            (h - (26.0 * s)).max(2.0 * s),
            spine_w * 0.5,
        );
        cr.fill()?;
        cr.restore()?;
    }

    let (ring_color, ring_alpha, ring_width) = match auth_state {
        AuthVisualState::Idle { breath_phase } => {
            let pulse = 0.5 + 0.5 * (breath_phase * TAU).sin();
            let mixed = r.hairline_strong.mix(r.accent, 0.20 + 0.25 * pulse);
            (mixed, 0.72 + 0.18 * pulse, 1.25 * s)
        }
        AuthVisualState::Typing { .. } => (r.accent, 0.95, 1.8 * s),
        AuthVisualState::Verifying { spinner_phase, .. } => {
            let v_pulse = verifying_pulse_factor(*spinner_phase, theme.reduced_motion);
            let col = r.accent.mix(r.success, 0.50 + 0.50 * v_pulse);
            (col, 0.80 + 0.20 * v_pulse, (1.8 + 0.5 * v_pulse) * s)
        }
        AuthVisualState::Error { .. } => (r.error, 0.98, 2.0 * s),
    };

    if let AuthVisualState::Verifying { spinner_phase, .. } = auth_state {
        let v_pulse = verifying_pulse_factor(*spinner_phase, theme.reduced_motion);
        rounded_rect(cr, x, y, w, h, radius);
        cr.set_line_width((4.5 + 2.5 * v_pulse) * s);
        set_rgb_alpha(cr, r.success, 0.08 + 0.16 * v_pulse);
        cr.stroke()?;
    } else if matches!(auth_state, AuthVisualState::Error { .. }) {
        rounded_rect(cr, x, y, w, h, radius);
        cr.set_line_width(4.0 * s);
        set_rgb_alpha(cr, r.error, 0.14);
        cr.stroke()?;
    }

    rounded_rect(cr, x, y, w, h, radius);
    cr.set_line_width(ring_width.max(1.0));
    set_rgb_alpha(cr, ring_color, ring_alpha);
    cr.stroke()?;

    let icon_cx = x + (28.0 * s).round();
    let icon_cy = y + h * 0.5;
    match auth_state {
        AuthVisualState::Verifying { spinner_phase, .. } => {
            let v_pulse = verifying_pulse_factor(*spinner_phase, theme.reduced_motion);
            let spin_r = (8.5 * s).round();
            cr.arc(icon_cx, icon_cy, spin_r + (3.5 * s), 0.0, TAU);
            set_rgb_alpha(cr, r.success, 0.08 + 0.12 * v_pulse);
            cr.fill()?;

            cr.set_line_width((2.0 * s).max(1.5));
            set_rgb_alpha(cr, r.success, 0.24);
            cr.arc(icon_cx, icon_cy, spin_r, 0.0, TAU);
            cr.stroke()?;

            let a0 = spinner_phase * TAU;
            set_rgb_alpha(cr, r.success, 0.92 + 0.08 * v_pulse);
            cr.arc(icon_cx, icon_cy, spin_r, a0, a0 + 1.35 * PI);
            cr.stroke()?;
        }
        AuthVisualState::Error { .. } => {
            cr.arc(icon_cx, icon_cy, (12.0 * s).round(), 0.0, TAU);
            set_rgb_alpha(cr, r.error, 0.16);
            cr.fill()?;
            draw_vector_padlock(cr, icon_cx, icon_cy, s, r.error, 0.96)?;
        }
        AuthVisualState::Typing { .. } => {
            draw_vector_padlock(cr, icon_cx, icon_cy, s, r.accent, 0.95)?;
        }
        AuthVisualState::Idle { .. } => {
            draw_vector_padlock(cr, icon_cx, icon_cy, s, r.ink_muted, 0.78)?;
        }
    }

    match auth_state {
        AuthVisualState::Idle { .. } => {
            let fg = r.ink_muted.enforce_contrast(pole, r.surface_card, WCAG_AA_NORMAL);
            draw_vertically_centered_text(
                cr,
                x + w * 0.5 + (6.0 * s),
                y,
                h,
                capsule_idle_placeholder(locale),
                sans_stack,
                (14.0 * s * fs).round(),
                Weight::Medium,
                false,
                0.2 * s,
                fg,
                0.90,
                0.0,
                dark,
            );
        }
        AuthVisualState::Verifying { .. } => {
            let fg = r.success.enforce_contrast(pole, r.surface_card, WCAG_AA_NORMAL);
            draw_vertically_centered_text(
                cr,
                x + w * 0.5 + (8.0 * s),
                y,
                h,
                capsule_verifying_label(locale),
                sans_stack,
                (14.0 * s * fs).round(),
                Weight::Semibold,
                false,
                0.2 * s,
                fg,
                0.96,
                0.0,
                dark,
            );
        }
        AuthVisualState::Error { .. } => {
            let fg = r.error.enforce_contrast(pole, r.surface_card, WCAG_AA_NORMAL);
            draw_vertically_centered_text(
                cr,
                x + w * 0.5 + (6.0 * s),
                y,
                h,
                capsule_error_label(locale),
                sans_stack,
                (14.0 * s * fs).round(),
                Weight::Semibold,
                false,
                0.2 * s,
                fg,
                0.96,
                0.0,
                dark,
            );
        }
        AuthVisualState::Typing { char_count } => {
            let visible_dots = (*char_count).clamp(1, 14);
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

            if *char_count > 14 {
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
        }
    }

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

