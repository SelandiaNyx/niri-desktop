//! Tactile password capsule surface, elevation shadows, accent spine, state ring, and state
//! label dispatch for `niridesk-lock::renderer::capsule_chrome`.
//!
//! - **Owns**: Outer capsule shell composition and state-specific icon/content delegation.
//! - **Does NOT own**: Padlock/spinner/typing-dot drawing (`indicators.rs`) or status pills
//!   (`badges.rs`).
//! - **Fallback boundary**: Non-finite/non-positive rectangles short-circuit cleanly; non-finite
//!   `scale` falls back to `1.0`; non-finite animation phases normalize to `0.0`.

use std::f64::consts::TAU;

use cairo::Context;
use niridesk_backdrop::{
    RenderError, capsule_corner_radius, draw_liquid_glass_specular_rim,
    draw_vertically_centered_text, glass_surface_alpha, rounded_rect, set_rgb_alpha,
    theme_font_scale,
};
use niridesk_design::{ResolvedTheme, Rgb, WCAG_AA_NORMAL};
use niridesk_ipc::UiLocale;
use pango::Weight;

use super::super::types_copy::{
    AuthVisualState, capsule_error_label, capsule_idle_placeholder, capsule_verifying_label,
    verifying_pulse_factor,
};
use super::guards::{finite_phase, finite_scale, is_finite_rect};
use super::indicators::{draw_typing_dots_and_keycap, draw_vector_padlock, draw_verifying_spinner};

#[allow(clippy::too_many_arguments)] // Cairo draw primitive takes explicit rect, theme, auth, and font stacks (11 > 7).
pub(in super::super) fn draw_password_capsule(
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
    if !is_finite_rect(x, y, w, h) {
        return Ok(());
    }
    let s = finite_scale(s);
    let r = &theme.roles;
    let dark = theme.mode.is_dark();
    let fs = finite_scale(theme_font_scale(theme));
    let pole = if dark { Rgb::WHITE } else { Rgb::BLACK };

    let radius = capsule_corner_radius(theme, h, s);
    draw_capsule_shell(cr, x, y, w, h, s, radius, theme, auth_state)?;
    draw_capsule_state_ring(cr, x, y, w, h, s, radius, theme, auth_state)?;

    let icon_cx = x + (28.0 * s).round();
    let icon_cy = y + h * 0.5;
    match auth_state {
        AuthVisualState::Verifying { spinner_phase, .. } => {
            draw_verifying_spinner(
                cr,
                icon_cx,
                icon_cy,
                s,
                *spinner_phase,
                theme.reduced_motion,
                r.success,
            )?;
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
            let fg = r
                .ink_muted
                .enforce_contrast(pole, r.surface_card, WCAG_AA_NORMAL);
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
            let fg = r
                .success
                .enforce_contrast(pole, r.surface_card, WCAG_AA_NORMAL);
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
            let fg = r
                .error
                .enforce_contrast(pole, r.surface_card, WCAG_AA_NORMAL);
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
            draw_typing_dots_and_keycap(
                cr, x, y, w, h, icon_cy, s, fs, theme, *char_count, mono_stack,
            )?;
        }
    }

    Ok(())
}

#[allow(clippy::too_many_arguments)] // Internal Cairo helper takes precomputed rect, radius, theme, and auth state (9 > 7).
fn draw_capsule_shell(
    cr: &Context,
    x: f64,
    y: f64,
    w: f64,
    h: f64,
    s: f64,
    radius: f64,
    theme: &ResolvedTheme,
    auth_state: &AuthVisualState,
) -> Result<(), RenderError> {
    let r = &theme.roles;
    let dark = theme.mode.is_dark();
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

    Ok(())
}

#[allow(clippy::too_many_arguments)] // Internal Cairo helper takes precomputed rect, radius, theme, and auth state (9 > 7).
fn draw_capsule_state_ring(
    cr: &Context,
    x: f64,
    y: f64,
    w: f64,
    h: f64,
    s: f64,
    radius: f64,
    theme: &ResolvedTheme,
    auth_state: &AuthVisualState,
) -> Result<(), RenderError> {
    let r = &theme.roles;
    let (ring_color, ring_alpha, ring_width) = match auth_state {
        AuthVisualState::Idle { breath_phase } => {
            let phase = finite_phase(*breath_phase);
            let pulse = 0.5 + 0.5 * (phase * TAU).sin();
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
    Ok(())
}
