//! Unit tests for `niridesk-greeter::renderer::capsule_icons` non-finite Cairo/Pango guards
//! and password capsule / submit keycap / vector icon rendering invariants.
//!
//! - **Owns**: Focused tests for guard helpers, poisoned float resilience across all 8 public
//!   (`pub(super)`) draw functions, and `TypingSecret` / `TypingVisible` submit hit-region output.
//! - **Does NOT own**: Full-frame compositor tests (kept in sibling `renderer/tests.rs`).

use cairo::{Context, Format, ImageSurface};
use niridesk_design::{ColorMode, EyeCareMode, Rgb, default_preset};
use niridesk_ipc::UiLocale;

use super::capsule_shell::draw_capsule_shell;
use super::guards::{
    safe_alpha, safe_font_px, safe_font_scale, safe_hit_rect, safe_icon_params,
    safe_pango_width_i32, safe_phase, safe_radius, safe_scale, safe_spine_width, safe_stroke_width,
};
use super::submit_keycap::draw_submit_keycap;
use super::vector_icons::{draw_vector_key_prompt_icon, draw_vector_padlock};
use super::{
    draw_password_capsule, draw_vector_desktop_icon, draw_vector_power_icon,
    draw_vector_reboot_icon, draw_vector_user_icon,
};
use crate::renderer::{GreeterAuthVisualState, GreeterFocus, HitRect, HoveredTarget};

#[test]
fn capsule_icons_guard_non_finite_geometry_phase_alpha_and_scale_without_poisoning_cairo() {
    assert_eq!(safe_scale(f64::NAN), 1.0);
    assert_eq!(safe_scale(f64::INFINITY), 1.0);
    assert_eq!(safe_scale(-3.0), 1.0);
    assert_eq!(safe_scale(1.25), 1.25);
    assert_eq!(safe_font_scale(f64::NAN), 1.0);
    assert_eq!(safe_font_scale(5.0), 1.35);
    assert_eq!(safe_alpha(f64::NAN), 0.0);
    assert_eq!(safe_alpha(f64::NEG_INFINITY), 0.0);
    assert_eq!(safe_alpha(2.0), 1.0);
    assert_eq!(safe_radius(f64::NAN, 29.0), 0.0);
    assert_eq!(safe_radius(999.0, 29.0), 29.0);
    assert_eq!(safe_stroke_width(f64::NAN, 1.5), 1.5);
    assert_eq!(safe_stroke_width(0.2, 1.5), 1.5);
    assert_eq!(safe_phase(f64::NAN), 0.0);
    assert_eq!(safe_phase(f64::INFINITY), 0.0);
    assert!((safe_phase(1.25) - 0.25).abs() < 1e-12);
    assert!((safe_phase(-0.25) - 0.75).abs() < 1e-12);
    assert_eq!(safe_font_px(f64::NAN, 14.0), 14.0);
    assert_eq!(safe_font_px(9999.0, 14.0), 512.0);
    assert_eq!(safe_pango_width_i32(f64::INFINITY), 1);
    assert_eq!(safe_pango_width_i32(f64::NAN), 1);
    assert!(safe_icon_params(f64::NAN, 10.0, 1.0, 0.9).is_none());
    assert!(safe_icon_params(10.0, 10.0, 1.0, f64::NAN).is_none());
    assert!(safe_icon_params(10.0, 10.0, 1.0, 0.0).is_none());
    assert_eq!(safe_icon_params(10.0, 10.0, f64::NAN, 1.5), Some((1.0, 1.0)));
    assert!(
        safe_hit_rect(HitRect {
            x: 0.0,
            y: 0.0,
            w: f64::NAN,
            h: 58.0,
        })
        .is_none()
    );

    let mut theme = default_preset().resolve(ColorMode::Dark, EyeCareMode::Comfort, false);
    theme.elevation.shadow_alpha = f32::NAN;
    theme.elevation.osd_opacity = f32::NAN;
    theme.font_scale = f32::INFINITY;

    let surf = ImageSurface::create(Format::ARgb32, 520, 120).unwrap();
    let cr = Context::new(&surf).unwrap();

    // Invalid capsule rect returns default HitRect without poisoning Cairo.
    let bad_rect = HitRect {
        x: f64::NAN,
        y: 20.0,
        w: 456.0,
        h: 58.0,
    };
    assert_eq!(
        draw_password_capsule(
            &cr,
            bad_rect,
            f64::NAN,
            &theme,
            UiLocale::EnUs,
            GreeterFocus::Password,
            None,
            &GreeterAuthVisualState::Idle {
                breath_phase: f64::NAN,
            },
            "sans-serif",
            "monospace",
        )
        .unwrap(),
        HitRect::default()
    );

    // Valid rect with extreme/non-finite phases, scale, and theme floats still renders cleanly.
    let valid_rect = HitRect {
        x: 32.0,
        y: 30.0,
        w: 456.0,
        h: 58.0,
    };
    draw_password_capsule(
        &cr,
        valid_rect,
        f64::INFINITY,
        &theme,
        UiLocale::EnUs,
        GreeterFocus::Password,
        Some(HoveredTarget::InputCapsule),
        &GreeterAuthVisualState::Verifying {
            char_count: 6,
            spinner_phase: 1e305,
        },
        "sans-serif",
        "monospace",
    )
    .unwrap();

    assert_eq!(
        draw_submit_keycap(
            &cr,
            f64::INFINITY,
            456.0,
            59.0,
            f64::NAN,
            &theme,
            "monospace",
            false,
        )
        .unwrap(),
        HitRect::default()
    );

    for icon in [
        draw_vector_padlock,
        draw_vector_key_prompt_icon,
        draw_vector_user_icon,
        draw_vector_desktop_icon,
        draw_vector_reboot_icon,
        draw_vector_power_icon,
    ] {
        icon(&cr, f64::NAN, 60.0, 1.0, Rgb::WHITE, 0.9).unwrap();
        icon(&cr, 60.0, 60.0, f64::NAN, Rgb::WHITE, f64::INFINITY).unwrap();
        icon(&cr, 60.0, 60.0, 1.25, Rgb::WHITE, 2.0).unwrap();
    }

    assert!(cr.status().is_ok());
}

#[test]
fn password_capsule_returns_submit_hit_rect_for_typing_states_and_clamps_overflow_dots() {
    let theme = default_preset().resolve(ColorMode::Light, EyeCareMode::Comfort, false);
    let surf = ImageSurface::create(Format::ARgb32, 520, 120).unwrap();
    let cr = Context::new(&surf).unwrap();
    let rect = HitRect {
        x: 32.0,
        y: 30.0,
        w: 456.0,
        h: 58.0,
    };

    // Idle state has no interactive submit keycap.
    let idle_submit = draw_password_capsule(
        &cr,
        rect,
        1.0,
        &theme,
        UiLocale::ZhCn,
        GreeterFocus::Password,
        None,
        &GreeterAuthVisualState::Idle { breath_phase: 0.25 },
        "sans-serif",
        "monospace",
    )
    .unwrap();
    assert_eq!(idle_submit, HitRect::default());

    // TypingSecret with huge char count (> 14) clamps dots cleanly and returns valid keycap bounds.
    let secret_submit = draw_password_capsule(
        &cr,
        rect,
        1.0,
        &theme,
        UiLocale::ZhCn,
        GreeterFocus::Password,
        Some(HoveredTarget::SubmitButton),
        &GreeterAuthVisualState::TypingSecret {
            char_count: usize::MAX,
        },
        "sans-serif",
        "monospace",
    )
    .unwrap();
    assert!(secret_submit.w > 20.0 && secret_submit.h > 20.0);
    assert!(secret_submit.x > rect.x + rect.w * 0.5);
    assert!(secret_submit.x + secret_submit.w <= rect.x + rect.w);

    // TypingVisible (both placeholder and typed text) also emits a valid submit keycap.
    let visible_submit = draw_password_capsule(
        &cr,
        rect,
        1.0,
        &theme,
        UiLocale::EnUs,
        GreeterFocus::Password,
        None,
        &GreeterAuthVisualState::TypingVisible {
            prompt: "OTP code",
            text: "123456",
        },
        "sans-serif",
        "monospace",
    )
    .unwrap();
    assert_eq!(visible_submit, secret_submit);
    assert!(cr.status().is_ok());
}

#[test]
fn capsule_guards_handle_negative_cap_nan_fallback_and_bad_spine_scale() {
    assert_eq!(safe_radius(10.0, -5.0), 0.0);
    assert_eq!(safe_radius(10.0, f64::NAN), 0.0);
    assert_eq!(safe_radius(10.0, f64::INFINITY), 0.0);

    assert_eq!(safe_font_px(f64::NAN, f64::NAN), 1.0);
    assert_eq!(safe_font_px(-4.0, f64::NAN), 1.0);
    assert_eq!(safe_font_px(f64::NAN, -5.0), 1.0);
    assert_eq!(safe_font_px(f64::NAN, f64::INFINITY), 1.0);
    assert_eq!(safe_font_px(f64::NAN, 0.0), 1.0);
    assert_eq!(safe_font_px(18.0, f64::NAN), 18.0);

    assert_eq!(safe_spine_width(0, 1.0), 2.0);
    assert_eq!(safe_spine_width(3, 1.0), 3.0);
    assert_eq!(safe_spine_width(10, 1.0), 3.5);
    assert_eq!(safe_spine_width(3, 2.0), 6.0);
    for bad_scale in [
        0.0,
        -0.0,
        -1.0,
        f64::NAN,
        f64::INFINITY,
        f64::NEG_INFINITY,
        1e308,
    ] {
        let w = safe_spine_width(u16::MAX, bad_scale);
        assert!(w.is_finite() && w > 0.0, "bad spine_w for s={bad_scale}: {w}");
    }

    let mut theme = default_preset().resolve(ColorMode::Dark, EyeCareMode::Comfort, false);
    theme.geometry.accent_spine_px = u16::MAX;
    let surf = ImageSurface::create(Format::ARgb32, 240, 100).unwrap();
    let cr = Context::new(&surf).unwrap();
    let rect = HitRect {
        x: 20.0,
        y: 20.0,
        w: 200.0,
        h: 58.0,
    };
    for s in [-2.0, 0.0, f64::NAN, f64::INFINITY, 1e308] {
        draw_capsule_shell(
            &cr,
            rect,
            12.0,
            s,
            &theme,
            GreeterFocus::Password,
            None,
            &GreeterAuthVisualState::TypingSecret { char_count: 4 },
        )
        .unwrap();
    }
    assert!(cr.status().is_ok());
}
