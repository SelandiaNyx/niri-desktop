//! Password capsule elevation shell, Liquid Glass specular rim, accent spine, breathing/status
//! ring, and leading icon/spinner renderer for `niridesk-greeter::renderer::capsule_icons`.
//!
//! - **Owns**: The layered capsule surface container and the left-side state indicator (padlock,
//!   visible-prompt key icon, or animated verifying/starting spinner).
//! - **Does NOT own**: Inner text/dot content (`capsule_content.rs`), submit keycap
//!   (`capsule_content.rs`), or standalone vector icon paths (`vector_icons.rs`).
//! - **Safety & degradation boundary**: Callers pass already-validated `HitRect` and sanitized
//!   `s`; all computed alphas, radii, line widths, and animation phases remain guarded so Cairo
//!   never receives `NaN` or `±inf`.

use std::f64::consts::{PI, TAU};

use cairo::Context;
use niridesk_backdrop::{
    draw_liquid_glass_specular_rim, glass_surface_alpha, rounded_rect, set_rgb_alpha,
};
use niridesk_design::{ResolvedTheme, Rgb};
use niridesk_lock::renderer::{RenderError, verifying_pulse_factor};

use super::super::types_copy::{GreeterAuthVisualState, GreeterFocus, HitRect, HoveredTarget};
use super::guards::{
    finite_or, safe_alpha, safe_phase, safe_radius, safe_scale, safe_spine_width, safe_stroke_width,
};
use super::vector_icons::{draw_vector_key_prompt_icon, draw_vector_padlock};

/// Paint the capsule's shadow stack, translucent glass card, specular rim, optional accent spine,
/// and state-reactive focus/glow ring.
#[allow(clippy::too_many_arguments)] // Cairo shell helper takes rect, radius, scale, theme, focus, and auth state (8 > 7).
pub(super) fn draw_capsule_shell(
    cr: &Context,
    rect: HitRect,
    radius: f64,
    s: f64,
    theme: &ResolvedTheme,
    focus: GreeterFocus,
    hovered: Option<HoveredTarget>,
    auth_state: &GreeterAuthVisualState<'_>,
) -> Result<(), RenderError> {
    let s = safe_scale(s);
    let r = &theme.roles;
    let dark = theme.mode.is_dark();
    let x = rect.x;
    let y = rect.y;
    let w = rect.w;
    let h = rect.h;

    let raw_shadow = finite_or(f64::from(theme.elevation.shadow_alpha), 0.0);
    let shadow_layer_alpha = safe_alpha(if dark {
        (raw_shadow * 0.30).clamp(0.08, 0.16)
    } else {
        (raw_shadow * 0.14).clamp(0.03, 0.08)
    });
    for i in 0..3 {
        let spread = f64::from(i + 1) * 3.5 * s;
        let dy = (6.0 + f64::from(i) * 3.0) * s;
        let sw = w + spread * 2.0;
        let sh = h + spread * 1.4;
        let sr = safe_radius(radius + spread, sw.min(sh) * 0.5);
        rounded_rect(cr, x - spread, y - spread * 0.4 + dy, sw, sh, sr);
        set_rgb_alpha(cr, Rgb::BLACK, shadow_layer_alpha);
        cr.fill()?;
    }

    rounded_rect(cr, x, y, w, h, radius);
    set_rgb_alpha(
        cr,
        r.surface_card,
        safe_alpha(glass_surface_alpha(theme, 0.96, true)),
    );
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
        let spine_w = safe_spine_width(theme.geometry.accent_spine_px, s);
        let spine_h = (h - (26.0 * s)).max(2.0 * s);
        let spine_r = safe_radius(spine_w * 0.5, spine_w.min(spine_h) * 0.5);
        rounded_rect(cr, x + (5.0 * s), y + (13.0 * s), spine_w, spine_h, spine_r);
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
                let pulse = 0.5 + 0.5 * (safe_phase(*breath_phase) * TAU).sin();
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
        cr.set_line_width(safe_stroke_width((4.5 + 2.5 * v_pulse) * s, 1.0));
        set_rgb_alpha(cr, r.success, safe_alpha(0.08 + 0.16 * v_pulse));
        cr.stroke()?;
    } else if matches!(auth_state, GreeterAuthVisualState::Error { .. }) {
        rounded_rect(cr, x, y, w, h, radius);
        cr.set_line_width(safe_stroke_width(4.0 * s, 1.0));
        set_rgb_alpha(cr, r.error, 0.14);
        cr.stroke()?;
    }

    rounded_rect(cr, x, y, w, h, radius);
    cr.set_line_width(safe_stroke_width(ring_width, 1.0));
    set_rgb_alpha(cr, ring_color, safe_alpha(ring_alpha));
    cr.stroke()?;
    Ok(())
}

/// Draw the leading state icon (spinner, error halo + padlock, padlock, or key-prompt icon).
pub(super) fn draw_capsule_leading_icon(
    cr: &Context,
    icon_cx: f64,
    icon_cy: f64,
    s: f64,
    theme: &ResolvedTheme,
    auth_state: &GreeterAuthVisualState<'_>,
) -> Result<(), RenderError> {
    let s = safe_scale(s);
    let r = &theme.roles;
    match auth_state {
        GreeterAuthVisualState::Verifying { spinner_phase, .. }
        | GreeterAuthVisualState::StartingSession { spinner_phase } => {
            let v_pulse = verifying_pulse_factor(*spinner_phase, theme.reduced_motion);
            let spin_r = (8.5 * s).round();
            cr.arc(icon_cx, icon_cy, spin_r + (3.5 * s), 0.0, TAU);
            set_rgb_alpha(cr, r.success, safe_alpha(0.08 + 0.12 * v_pulse));
            cr.fill()?;

            cr.set_line_width(safe_stroke_width(2.0 * s, 1.5));
            set_rgb_alpha(cr, r.success, 0.24);
            cr.arc(icon_cx, icon_cy, spin_r, 0.0, TAU);
            cr.stroke()?;

            let a0 = safe_phase(*spinner_phase) * TAU;
            set_rgb_alpha(cr, r.success, safe_alpha(0.92 + 0.08 * v_pulse));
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
    Ok(())
}
