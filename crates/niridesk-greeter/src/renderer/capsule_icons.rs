//! Tactile password capsule, submit keycap, and crisp Cairo vector icons for
//! `niridesk-greeter::renderer`.

use std::f64::consts::{PI, TAU};

use cairo::Context;
use niridesk_backdrop::{
    capsule_corner_radius, control_corner_radius, create_pango_layout,
    draw_liquid_glass_specular_rim, glass_surface_alpha, rounded_rect, set_rgb_alpha,
    show_pango_layout, theme_font_scale,
};
use niridesk_lock::renderer::RenderError;
use niridesk_design::{ResolvedTheme, Rgb, WCAG_AA_NORMAL, tr};
use niridesk_ipc::UiLocale;
use niridesk_lock::renderer::verifying_pulse_factor;
use pango::{EllipsizeMode, FontDescription, Weight};

use super::chrome_widgets::draw_vertically_centered_text;
use super::types_copy::{
    GreeterAuthVisualState, GreeterFocus, HitRect, HoveredTarget,
    capsule_error_label, capsule_idle_placeholder, capsule_starting_label,
    capsule_verifying_label,
};

#[allow(clippy::too_many_arguments)]
pub(super) fn draw_password_capsule(
    cr: &Context,
    rect: HitRect,
    s: f64,
    theme: &ResolvedTheme,
    locale: UiLocale,
    focus: GreeterFocus,
    hovered: Option<HoveredTarget>,
    auth_state: &GreeterAuthVisualState<'_>,
    sans_stack: &str,
    mono_stack: &str,
) -> Result<HitRect, RenderError> {
    let r = &theme.roles;
    let dark = theme.mode.is_dark();
    let fs = theme_font_scale(theme);
    let pole = if dark { Rgb::WHITE } else { Rgb::BLACK };
    let x = rect.x;
    let y = rect.y;
    let w = rect.w;
    let h = rect.h;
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
            GreeterAuthVisualState::Verifying { .. }
            | GreeterAuthVisualState::StartingSession { .. } => r.success,
            GreeterAuthVisualState::Error { .. } => r.error,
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

    let capsule_hovered = matches!(
        hovered,
        Some(HoveredTarget::InputCapsule | HoveredTarget::SubmitButton)
    );
    let (ring_color, ring_alpha, ring_width) = match auth_state {
        GreeterAuthVisualState::Idle { breath_phase } => {
            if focus == GreeterFocus::Username {
                (r.hairline_strong, 0.52, 1.1 * s)
            } else {
                let pulse = 0.5 + 0.5 * (breath_phase * TAU).sin();
                let base_mix = if capsule_hovered { 0.45 } else { 0.22 };
                let mixed = r.hairline_strong.mix(r.accent, base_mix + 0.25 * pulse);
                (mixed, 0.72 + 0.18 * pulse, 1.3 * s)
            }
        }
        GreeterAuthVisualState::TypingSecret { .. }
        | GreeterAuthVisualState::TypingVisible { .. } => (r.accent, 0.95, 1.8 * s),
        GreeterAuthVisualState::Verifying { spinner_phase, .. }
        | GreeterAuthVisualState::StartingSession { spinner_phase } => {
            let v_pulse = verifying_pulse_factor(*spinner_phase, theme.reduced_motion);
            let col = r.accent.mix(r.success, 0.50 + 0.50 * v_pulse);
            (col, 0.80 + 0.20 * v_pulse, (1.8 + 0.5 * v_pulse) * s)
        }
        GreeterAuthVisualState::Error { .. } => (r.error, 0.98, 2.0 * s),
    };

    if let GreeterAuthVisualState::Verifying { spinner_phase, .. }
    | GreeterAuthVisualState::StartingSession { spinner_phase } = auth_state
    {
        let v_pulse = verifying_pulse_factor(*spinner_phase, theme.reduced_motion);
        rounded_rect(cr, x, y, w, h, radius);
        cr.set_line_width((4.5 + 2.5 * v_pulse) * s);
        set_rgb_alpha(cr, r.success, 0.08 + 0.16 * v_pulse);
        cr.stroke()?;
    } else if matches!(auth_state, GreeterAuthVisualState::Error { .. }) {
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
        GreeterAuthVisualState::Verifying { spinner_phase, .. }
        | GreeterAuthVisualState::StartingSession { spinner_phase } => {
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
        GreeterAuthVisualState::Error { .. } => {
            cr.arc(icon_cx, icon_cy, (12.0 * s).round(), 0.0, TAU);
            set_rgb_alpha(cr, r.error, 0.16);
            cr.fill()?;
            draw_vector_padlock(cr, icon_cx, icon_cy, s, r.error, 0.96)?;
        }
        GreeterAuthVisualState::TypingSecret { .. } => {
            draw_vector_padlock(cr, icon_cx, icon_cy, s, r.accent, 0.95)?;
        }
        GreeterAuthVisualState::TypingVisible { .. } => {
            draw_vector_key_prompt_icon(cr, icon_cx, icon_cy, s, r.accent, 0.95)?;
        }
        GreeterAuthVisualState::Idle { .. } => {
            draw_vector_padlock(cr, icon_cx, icon_cy, s, r.ink_muted, 0.78)?;
        }
    }

    let mut submit_rect = HitRect::default();

    match auth_state {
        GreeterAuthVisualState::Idle { .. } => {
            let fg = r.ink_muted.enforce_contrast(pole, r.surface_card, WCAG_AA_NORMAL);
            draw_vertically_centered_text(
                cr,
                x + w * 0.5 + (6.0 * s),
                y,
                h,
                capsule_idle_placeholder(locale, focus),
                sans_stack,
                (14.0 * s * fs).round(),
                Weight::Medium,
                false,
                0.2 * s,
                fg,
                0.90,
                dark,
            );
        }
        GreeterAuthVisualState::Verifying { .. } => {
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
                dark,
            );
        }
        GreeterAuthVisualState::StartingSession { .. } => {
            let fg = r.success.enforce_contrast(pole, r.surface_card, WCAG_AA_NORMAL);
            draw_vertically_centered_text(
                cr,
                x + w * 0.5 + (8.0 * s),
                y,
                h,
                capsule_starting_label(locale),
                sans_stack,
                (14.0 * s * fs).round(),
                Weight::Semibold,
                false,
                0.2 * s,
                fg,
                0.96,
                dark,
            );
        }
        GreeterAuthVisualState::Error { .. } => {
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
                dark,
            );
        }
        GreeterAuthVisualState::TypingVisible { prompt, text } => {
            let show_text = if text.is_empty() {
                if !prompt.trim().is_empty() {
                    prompt.trim()
                } else {
                    tr(locale, "输入验证信息", "Enter verification response")
                }
            } else {
                text
            };
            let is_placeholder = text.is_empty();
            let usable_left = x + (52.0 * s);
            let usable_w = (w - (108.0 * s)).max(40.0 * s);

            let layout = create_pango_layout(cr);
            let mut desc = FontDescription::new();
            desc.set_family(if is_placeholder {
                sans_stack
            } else {
                mono_stack
            });
            desc.set_weight(Weight::Medium);
            desc.set_absolute_size((14.5 * s * fs).round() * f64::from(pango::SCALE));
            layout.set_font_description(Some(&desc));
            layout.set_width((usable_w * f64::from(pango::SCALE)).round() as i32);
            layout.set_ellipsize(EllipsizeMode::Start);
            layout.set_text(show_text);

            let (tw, th) = layout.pixel_size();
            let ty = (y + (h - f64::from(th)) * 0.5).round();
            let text_rgb = if is_placeholder {
                r.ink_muted.enforce_contrast(pole, r.surface_card, WCAG_AA_NORMAL)
            } else {
                r.ink.enforce_contrast(pole, r.surface_card, WCAG_AA_NORMAL)
            };
            set_rgb_alpha(cr, text_rgb, if is_placeholder { 0.88 } else { 0.98 });
            cr.move_to(usable_left, ty);
            show_pango_layout(cr, &layout);

            if !is_placeholder {
                let caret_x = (usable_left + f64::from(tw) + 2.0 * s).min(usable_left + usable_w);
                let caret_h = (18.0 * s * fs.clamp(0.95, 1.15)).round();
                set_rgb_alpha(cr, r.accent, 0.95);
                cr.rectangle(caret_x, (icon_cy - caret_h * 0.5).round(), (2.0 * s).max(1.5), caret_h);
                cr.fill()?;
            }

            submit_rect = draw_submit_keycap(
                cr,
                x,
                w,
                icon_cy,
                s,
                theme,
                mono_stack,
                hovered == Some(HoveredTarget::SubmitButton),
            )?;
        }
        GreeterAuthVisualState::TypingSecret { char_count } => {
            let visible_dots = (*char_count).clamp(1, 14);
            let dot_r = 4.0 * s;
            let usable_left = x + (52.0 * s);
            let usable_right = x + w - (88.0 * s);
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
                    x + w - (64.0 * s),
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
                    dark,
                );
            }

            submit_rect = draw_submit_keycap(
                cr,
                x,
                w,
                icon_cy,
                s,
                theme,
                mono_stack,
                hovered == Some(HoveredTarget::SubmitButton),
            )?;
        }
    }

    Ok(submit_rect)
}

#[allow(clippy::too_many_arguments)]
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
    let r = &theme.roles;
    let dark = theme.mode.is_dark();
    let fs = theme_font_scale(theme);
    let pole = if dark { Rgb::WHITE } else { Rgb::BLACK };
    let kc_w = (28.0 * s * fs.clamp(0.95, 1.15)).round();
    let kc_h = (26.0 * s * fs.clamp(0.95, 1.15)).round();
    let kc_x = capsule_x + capsule_w - kc_w - (15.0 * s).round();
    let kc_y = (icon_cy - kc_h * 0.5).round();
    let kc_r = control_corner_radius(theme, kc_h, s);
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
    cr.set_line_width((1.0 * s).max(1.0));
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
        (15.0 * s * fs.clamp(0.92, 1.15)).round(),
        Weight::Bold,
        false,
        0.0,
        fg_rgb,
        0.96,
        dark,
    );

    Ok(HitRect {
        x: kc_x,
        y: kc_y,
        w: kc_w,
        h: kc_h,
    })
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

pub(super) fn draw_vector_key_prompt_icon(
    cr: &Context,
    cx: f64,
    cy: f64,
    s: f64,
    color: Rgb,
    alpha: f64,
) -> Result<(), RenderError> {
    cr.set_line_width((1.7 * s).max(1.2));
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

pub(super) fn draw_vector_user_icon(
    cr: &Context,
    cx: f64,
    cy: f64,
    s: f64,
    color: Rgb,
    alpha: f64,
) -> Result<(), RenderError> {
    cr.set_line_width((1.5 * s).max(1.1));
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

pub(super) fn draw_vector_desktop_icon(
    cr: &Context,
    cx: f64,
    cy: f64,
    s: f64,
    color: Rgb,
    alpha: f64,
) -> Result<(), RenderError> {
    cr.set_line_width((1.45 * s).max(1.1));
    set_rgb_alpha(cr, color, alpha);
    let mw = (13.0 * s).round();
    let mh = (9.5 * s).round();
    let mx = (cx - mw * 0.5).round();
    let my = (cy - mh * 0.5 - 1.5 * s).round();
    rounded_rect(cr, mx, my, mw, mh, (1.8 * s).round());
    cr.stroke()?;
    cr.move_to(cx, my + mh);
    cr.line_to(cx, my + mh + 2.8 * s);
    cr.move_to(cx - 4.0 * s, my + mh + 2.8 * s);
    cr.line_to(cx + 4.0 * s, my + mh + 2.8 * s);
    cr.stroke()?;
    Ok(())
}

pub(super) fn draw_vector_reboot_icon(
    cr: &Context,
    cx: f64,
    cy: f64,
    s: f64,
    color: Rgb,
    alpha: f64,
) -> Result<(), RenderError> {
    cr.set_line_width((1.55 * s).max(1.1));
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

pub(super) fn draw_vector_power_icon(
    cr: &Context,
    cx: f64,
    cy: f64,
    s: f64,
    color: Rgb,
    alpha: f64,
) -> Result<(), RenderError> {
    cr.set_line_width((1.55 * s).max(1.1));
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

