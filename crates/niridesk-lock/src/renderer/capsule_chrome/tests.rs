//! Focused unit tests for `niridesk-lock::renderer::capsule_chrome`.
//!
//! - **Owns**: Verification of finite Cairo/Pango guards, badge/capsule/padlock rendering across
//!   auth states, locales, dark/light modes, reduced-motion, and character-overflow indicators.
//! - **Does NOT own**: Full-frame compositor tests (`renderer::tests`).

use cairo::{Context, Format, ImageSurface};
use niridesk_design::{ColorMode, EyeCareMode, default_preset};
use niridesk_ipc::UiLocale;
use pango::Weight;

use super::badges::{
    draw_error_feedback_pill, draw_footer_pill, draw_frosted_status_badge,
    draw_status_overline_badge,
};
use super::capsule::draw_password_capsule;
use super::guards::{
    finite_alpha, finite_or, finite_phase, finite_scale, is_finite_point, is_finite_rect,
    safe_font_px, safe_letter_spacing,
};
use super::indicators::{draw_typing_dots_and_keycap, draw_vector_padlock, draw_verifying_spinner};
use super::super::types_copy::AuthVisualState;

fn make_surface_ctx(w: i32, h: i32) -> (ImageSurface, Context) {
    let surf = ImageSurface::create(Format::ARgb32, w, h).expect("create image surface");
    let cr = Context::new(&surf).expect("create cairo context");
    (surf, cr)
}

fn has_non_zero_pixel(surf: &mut ImageSurface) -> bool {
    surf.flush();
    surf.data()
        .expect("read surface pixels")
        .iter()
        .any(|&b| b != 0)
}

#[test]
fn finite_guards_sanitize_non_finite_and_out_of_domain_inputs() {
    assert_eq!(finite_or(2.5, 9.0), 2.5);
    assert_eq!(finite_or(f64::NAN, 9.0), 9.0);
    assert_eq!(finite_or(f64::INFINITY, 9.0), 9.0);

    assert!(is_finite_point(0.0, -12.5));
    assert!(!is_finite_point(f64::NAN, 1.0));
    assert!(!is_finite_point(1.0, f64::NEG_INFINITY));

    assert!(is_finite_rect(10.0, 20.0, 416.0, 58.0));
    assert!(!is_finite_rect(10.0, 20.0, 0.0, 58.0));
    assert!(!is_finite_rect(10.0, 20.0, 416.0, -1.0));
    assert!(!is_finite_rect(f64::NAN, 20.0, 416.0, 58.0));

    assert_eq!(finite_scale(1.5), 1.5);
    assert_eq!(finite_scale(0.0), 1.0);
    assert_eq!(finite_scale(-2.0), 1.0);
    assert_eq!(finite_scale(f64::NAN), 1.0);
    assert_eq!(finite_scale(f64::INFINITY), 1.0);

    assert_eq!(finite_phase(0.25), 0.25);
    assert_eq!(finite_phase(-0.25), 0.75);
    assert_eq!(finite_phase(f64::NAN), 0.0);
    assert_eq!(finite_phase(f64::INFINITY), 0.0);

    assert_eq!(finite_alpha(0.5), 0.5);
    assert_eq!(finite_alpha(-0.5), 0.0);
    assert_eq!(finite_alpha(2.0), 1.0);
    assert_eq!(finite_alpha(f64::NAN), 0.0);

    assert_eq!(safe_letter_spacing(f64::NAN), 0);
    assert_eq!(safe_letter_spacing(1e12), i32::MAX);
    assert_eq!(safe_letter_spacing(-1e12), i32::MIN);

    assert_eq!(safe_font_px(13.0), Some(13.0));
    assert_eq!(safe_font_px(0.25), Some(1.0));
    assert_eq!(safe_font_px(0.0), None);
    assert_eq!(safe_font_px(-4.0), None);
    assert_eq!(safe_font_px(f64::NAN), None);
}

#[test]
fn non_finite_geometry_short_circuits_without_cairo_error() {
    let theme = default_preset().resolve(ColorMode::Dark, EyeCareMode::Comfort, false);
    let (mut surf, cr) = make_surface_ctx(128, 64);

    draw_footer_pill(&cr, f64::NAN, 10.0, 1.0, 1.0, &theme, "sans", "hint").unwrap();
    draw_status_overline_badge(
        &cr,
        64.0,
        f64::INFINITY,
        1.0,
        &theme,
        UiLocale::EnUs,
        &AuthVisualState::Idle {
            breath_phase: f64::NAN,
        },
        "sans",
    );
    draw_frosted_status_badge(
        &cr,
        64.0,
        10.0,
        f64::NAN,
        &theme,
        "sans",
        "bad",
        f64::NAN,
        Weight::Semibold,
        theme.roles.error,
        f64::NAN,
        f64::INFINITY,
        f64::NEG_INFINITY,
    )
    .unwrap();
    draw_password_capsule(
        &cr,
        0.0,
        0.0,
        0.0,
        58.0,
        f64::NAN,
        &theme,
        UiLocale::EnUs,
        &AuthVisualState::Verifying {
            char_count: 4,
            spinner_phase: f64::INFINITY,
        },
        "sans",
        "monospace",
    )
    .unwrap();
    draw_vector_padlock(&cr, f64::NAN, 32.0, 1.0, theme.roles.accent, 1.0).unwrap();
    draw_verifying_spinner(
        &cr,
        f64::INFINITY,
        32.0,
        f64::NAN,
        f64::NAN,
        false,
        theme.roles.success,
    )
    .unwrap();
    draw_typing_dots_and_keycap(
        &cr,
        0.0,
        0.0,
        200.0,
        -5.0,
        29.0,
        1.0,
        1.0,
        &theme,
        5,
        "monospace",
    )
    .unwrap();

    assert_eq!(cr.status(), Ok(()));
    drop(cr);
    assert!(!has_non_zero_pixel(&mut surf));
}

#[test]
fn password_capsule_renders_all_states_locales_and_overflow_count() {
    let preset = default_preset();
    let states = [
        AuthVisualState::Idle {
            breath_phase: f64::NAN,
        },
        AuthVisualState::Typing { char_count: 0 },
        AuthVisualState::Typing { char_count: 1 },
        AuthVisualState::Typing { char_count: 14 },
        AuthVisualState::Typing { char_count: 24 },
        AuthVisualState::Verifying {
            char_count: 6,
            spinner_phase: f64::INFINITY,
        },
        AuthVisualState::Error {
            failed_attempts: 3,
            shake_offset_px: -6.0,
        },
    ];

    for locale in UiLocale::ALL {
        for mode in [ColorMode::Dark, ColorMode::Light] {
            for reduced_motion in [false, true] {
                let mut theme = preset.resolve(mode, EyeCareMode::Comfort, reduced_motion);
                theme.geometry.accent_spine_px = if reduced_motion { 0 } else { 3 };
                for state in &states {
                    let (mut surf, cr) = make_surface_ctx(480, 110);
                    draw_password_capsule(
                        &cr,
                        32.0,
                        24.0,
                        416.0,
                        58.0,
                        1.0,
                        &theme,
                        locale,
                        state,
                        "sans",
                        "monospace",
                    )
                    .unwrap();
                    assert_eq!(cr.status(), Ok(()));
                    drop(cr);
                    assert!(has_non_zero_pixel(&mut surf));
                }
            }
        }
    }
}

#[test]
fn badges_and_padlock_render_visible_pixels_in_dark_and_light_modes() {
    let preset = default_preset();
    for mode in [ColorMode::Dark, ColorMode::Light] {
        let theme = preset.resolve(mode, EyeCareMode::Comfort, false);
        let (mut surf, cr) = make_surface_ctx(520, 220);

        draw_status_overline_badge(
            &cr,
            260.0,
            12.0,
            1.0,
            &theme,
            UiLocale::ZhCn,
            &AuthVisualState::Typing { char_count: 4 },
            "sans",
        );
        draw_error_feedback_pill(&cr, 260.0, 56.0, 1.0, &theme, "sans", "验证失败").unwrap();
        draw_footer_pill(&cr, 260.0, 108.0, 1.0, 1.0, &theme, "sans", "@alice · Enter 解锁")
            .unwrap();
        draw_vector_padlock(&cr, 260.0, 175.0, 1.25, theme.roles.accent, 0.95).unwrap();

        assert_eq!(cr.status(), Ok(()));
        drop(cr);
        assert!(has_non_zero_pixel(&mut surf));
    }
}
