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
    safe_font_px, safe_letter_spacing, safe_shadow_alpha, safe_spine_width,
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

#[test]
fn clamp_guards_handle_negative_zero_nan_and_overflow_scales() {
    // Valid spine widths preserve `(accent_spine_px * s).clamp(2.0 * s, 3.5 * s)`.
    assert_eq!(safe_spine_width(0, 1.0), 2.0);
    assert_eq!(safe_spine_width(3, 1.0), 3.0);
    assert_eq!(safe_spine_width(10, 1.0), 3.5);
    assert_eq!(safe_spine_width(3, 2.0), 6.0);
    // Degenerate or overflowing scales never panic (`min > max`) or emit NaN/Inf.
    for bad_scale in [
        0.0,
        -0.0,
        -1.0,
        -2.5,
        f64::NAN,
        f64::INFINITY,
        f64::NEG_INFINITY,
        1e308,
        f64::MAX / 4.0,
    ] {
        let w = safe_spine_width(3, bad_scale);
        assert!(w.is_finite() && w > 0.0, "bad spine_w for s={bad_scale}: {w}");
    }
    assert!(safe_spine_width(u16::MAX, f64::MAX / 4.0).is_finite());

    // Shadow alpha clamps valid finite inputs and maps NaN/Inf to 0.0 before clamping.
    assert_eq!(safe_shadow_alpha(f32::NAN, true), 0.08);
    assert_eq!(safe_shadow_alpha(f32::NAN, false), 0.03);
    assert_eq!(safe_shadow_alpha(f32::INFINITY, true), 0.08);
    assert_eq!(safe_shadow_alpha(f32::NEG_INFINITY, false), 0.03);
    assert!((safe_shadow_alpha(0.4, true) - 0.12).abs() < 1e-6);
    assert!((safe_shadow_alpha(0.4, false) - 0.056).abs() < 1e-6);
    assert_eq!(safe_shadow_alpha(1.0, true), 0.16);
    assert_eq!(safe_shadow_alpha(1.0, false), 0.08);

    // End-to-end capsule draw with poisoned theme floats and extreme scale stays clean.
    let mut theme = default_preset().resolve(ColorMode::Dark, EyeCareMode::Comfort, false);
    theme.elevation.shadow_alpha = f32::NAN;
    theme.geometry.accent_spine_px = u16::MAX;
    let (_surf, cr) = make_surface_ctx(128, 64);
    for s in [-2.0, 0.0, f64::NAN, f64::INFINITY, 1e308] {
        draw_password_capsule(
            &cr,
            10.0,
            10.0,
            100.0,
            44.0,
            s,
            &theme,
            UiLocale::EnUs,
            &AuthVisualState::Typing { char_count: 3 },
            "sans",
            "monospace",
        )
        .unwrap();
    }
    assert_eq!(cr.status(), Ok(()));
}

#[test]
fn finite_guards_cover_signed_zero_extremes_and_overflow_boundaries() {
    // Signed zero and finite extremes pass through `finite_or` / `is_finite_point`.
    assert!(finite_or(-0.0, 5.0).is_sign_negative());
    assert_eq!(finite_or(f64::MIN, 0.0), f64::MIN);
    assert_eq!(finite_or(f64::MAX, 0.0), f64::MAX);
    assert_eq!(finite_or(f64::MIN_POSITIVE, 0.0), f64::MIN_POSITIVE);
    assert_eq!(finite_or(f64::NEG_INFINITY, 7.5), 7.5);
    assert!(is_finite_point(-0.0, 0.0));
    assert!(is_finite_point(f64::MIN, f64::MAX));
    assert!(!is_finite_point(f64::INFINITY, 0.0));
    assert!(!is_finite_point(0.0, f64::NAN));
    assert!(!is_finite_point(f64::NEG_INFINITY, f64::INFINITY));

    // `is_finite_rect` rejects `-0.0`, non-positive dims, and non-finite coords/dims.
    assert!(is_finite_rect(-0.0, -0.0, f64::MIN_POSITIVE, f64::MIN_POSITIVE));
    assert!(!is_finite_rect(0.0, 0.0, -0.0, 10.0));
    assert!(!is_finite_rect(0.0, 0.0, 10.0, -0.0));
    assert!(!is_finite_rect(f64::INFINITY, 0.0, 10.0, 10.0));
    assert!(!is_finite_rect(0.0, f64::NEG_INFINITY, 10.0, 10.0));
    assert!(!is_finite_rect(0.0, 0.0, f64::INFINITY, 10.0));
    assert!(!is_finite_rect(0.0, 0.0, 10.0, f64::NAN));

    // `finite_scale` rejects `-0.0` and `±Inf`, preserves positive finite extremes.
    assert_eq!(finite_scale(-0.0), 1.0);
    assert_eq!(finite_scale(f64::NEG_INFINITY), 1.0);
    assert_eq!(finite_scale(f64::MIN_POSITIVE), f64::MIN_POSITIVE);
    assert_eq!(finite_scale(f64::MAX), f64::MAX);

    // `finite_phase` wraps multiples and maps non-finite inputs to `0.0`.
    assert_eq!(finite_phase(0.0), 0.0);
    assert_eq!(finite_phase(-0.0), 0.0);
    assert_eq!(finite_phase(1.0), 0.0);
    assert_eq!(finite_phase(2.75), 0.75);
    assert_eq!(finite_phase(-1.25), 0.75);
    assert_eq!(finite_phase(f64::NEG_INFINITY), 0.0);
    // `(-f64::MIN_POSITIVE).rem_euclid(1.0)` rounds up to `1.0` in IEEE 754; guard clamps to `0.0`.
    let sub_neg = finite_phase(-f64::MIN_POSITIVE);
    assert_eq!(sub_neg, 0.0);
    assert!((0.0..1.0).contains(&sub_neg));

    // `finite_alpha` clamps finite extremes and maps non-finite inputs to `0.0`.
    assert_eq!(finite_alpha(0.0), 0.0);
    assert_eq!(finite_alpha(1.0), 1.0);
    assert_eq!(finite_alpha(f64::MIN), 0.0);
    assert_eq!(finite_alpha(f64::MAX), 1.0);
    assert_eq!(finite_alpha(f64::INFINITY), 0.0);
    assert_eq!(finite_alpha(f64::NEG_INFINITY), 0.0);

    // `safe_letter_spacing` handles overflow to `±Inf` via `finite_or(..., 0.0)`.
    assert_eq!(safe_letter_spacing(0.0), 0);
    assert_eq!(safe_letter_spacing(-0.0), 0);
    assert_eq!(safe_letter_spacing(1.0), pango::SCALE);
    assert_eq!(safe_letter_spacing(-1.0), -pango::SCALE);
    assert_eq!(safe_letter_spacing(f64::INFINITY), 0);
    assert_eq!(safe_letter_spacing(f64::NEG_INFINITY), 0);
    assert_eq!(safe_letter_spacing(f64::MAX), 0);
    assert_eq!(safe_letter_spacing(f64::MIN), 0);

    // `safe_font_px` floors tiny positives at `1.0` and rejects `-0.0` / `±Inf`.
    assert_eq!(safe_font_px(-0.0), None);
    assert_eq!(safe_font_px(f64::INFINITY), None);
    assert_eq!(safe_font_px(f64::NEG_INFINITY), None);
    assert_eq!(safe_font_px(f64::MIN_POSITIVE), Some(1.0));
    assert_eq!(safe_font_px(1.0 - f64::EPSILON), Some(1.0));
    assert_eq!(safe_font_px(1.0), Some(1.0));
    assert_eq!(safe_font_px(f64::MAX), Some(f64::MAX));

    // `safe_shadow_alpha` and `safe_spine_width` boundary/overflow checks.
    assert_eq!(safe_shadow_alpha(0.0, true), 0.08);
    assert_eq!(safe_shadow_alpha(-5.0, false), 0.03);
    assert_eq!(safe_shadow_alpha(f32::MAX, true), 0.16);
    assert_eq!(safe_shadow_alpha(f32::MIN, false), 0.03);
    assert_eq!(safe_spine_width(0, 0.5), 1.0);
    assert_eq!(safe_spine_width(4, 0.5), 1.75);
    assert_eq!(safe_spine_width(3, f64::MAX / 3.4), 2.0);
    assert_eq!(safe_spine_width(3, f64::MAX / 2.0), 2.0);
    let max_ok = safe_spine_width(u16::MAX, f64::MAX / 3.5);
    assert!(max_ok.is_finite() && max_ok > 0.0);
}

#[test]
fn typing_dots_overflow_and_narrow_geometry_stay_clean() {
    let preset = default_preset();
    let counts = [0, 1, 2, 13, 14, 15, 256, usize::MAX];
    for mode in [ColorMode::Dark, ColorMode::Light] {
        let theme = preset.resolve(mode, EyeCareMode::Comfort, false);
        for &count in &counts {
            // Very narrow capsule forces `usable_w` clamp to `40.0 * s`.
            let (mut surf, cr) = make_surface_ctx(120, 64);
            draw_typing_dots_and_keycap(
                &cr, 8.0, 8.0, 60.0, 32.0, 24.0, 1.0, 1.0, &theme, count, "monospace",
            )
            .unwrap();
            assert_eq!(cr.status(), Ok(()));
            drop(cr);
            assert!(has_non_zero_pixel(&mut surf), "blank dots for count={count}");
        }
        // Short height (`h < 26.0 * s`) exercises spine height clamp to `2.0 * s`.
        let (mut surf, cr) = make_surface_ctx(128, 48);
        draw_password_capsule(
            &cr,
            10.0,
            10.0,
            80.0,
            12.0,
            1.0,
            &theme,
            UiLocale::EnUs,
            &AuthVisualState::Error {
                failed_attempts: u32::MAX,
                shake_offset_px: f64::NAN,
            },
            "sans",
            "monospace",
        )
        .unwrap();
        assert_eq!(cr.status(), Ok(()));
        drop(cr);
        assert!(has_non_zero_pixel(&mut surf));
    }
}

#[test]
fn badges_and_indicators_sanitize_bidi_controls_unicode_ws_and_bad_args() {
    // Representative 17 Bidi controls, all 65 C0+DEL+C1 controls, and 18 non-ASCII Unicode WS chars.
    let bidi_17 = [
        '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}',
        '\u{202B}', '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}',
        '\u{2068}', '\u{2069}', '\u{FEFF}',
    ];
    let ws_18 = [
        '\u{00A0}', '\u{1680}', '\u{2000}', '\u{2001}', '\u{2002}', '\u{2003}', '\u{2004}',
        '\u{2005}', '\u{2006}', '\u{2007}', '\u{2008}', '\u{2009}', '\u{200A}', '\u{2028}',
        '\u{2029}', '\u{202F}', '\u{205F}', '\u{3000}',
    ];
    assert_eq!(bidi_17.len(), 17);
    assert_eq!(ws_18.len(), 18);

    // All 65 C0+DEL+C1 controls including interior NUL ('\0') must be safe for PangoCairo.
    let mut hostile = String::from("ok");
    hostile.extend(bidi_17);
    hostile.extend('\u{0000}'..='\u{001F}');
    hostile.push('\u{007F}');
    hostile.extend('\u{0080}'..='\u{009F}');
    hostile.extend(ws_18);
    hostile.push_str("end");

    let mut theme = default_preset().resolve(ColorMode::Dark, EyeCareMode::Comfort, false);
    theme.geometry.border_width_px = 0;

    let (mut surf, cr) = make_surface_ctx(320, 120);
    // Empty, interior-NUL, and hostile Unicode/control payloads must never panic or poison Cairo.
    for msg in ["", "   ", "\0", "a\0b\0c", hostile.as_str(), "中🦀e\u{0301}"] {
        draw_footer_pill(&cr, 160.0, 8.0, 1.0, 1.0, &theme, "sans", msg).unwrap();
        draw_error_feedback_pill(&cr, 160.0, 48.0, 1.0, &theme, "sans", msg).unwrap();
        draw_frosted_status_badge(
            &cr,
            160.0,
            84.0,
            -1.0,
            &theme,
            "sans",
            msg,
            12.0,
            Weight::Normal,
            theme.roles.accent,
            5.0,
            -3.0,
            -1.0,
        )
        .unwrap();
    }
    assert_eq!(cr.status(), Ok(()));
    drop(cr);
    assert!(has_non_zero_pixel(&mut surf));

    // Explicit interior-NUL regression check: `draw_footer_pill`, `draw_error_feedback_pill`, and
    // `draw_frosted_status_badge` strip `\0` and render visible pixels without panicking.
    let (mut nul_surf, nul_cr) = make_surface_ctx(240, 120);
    draw_footer_pill(&nul_cr, 120.0, 8.0, 1.0, 1.0, &theme, "sans", "user\0hint").unwrap();
    draw_error_feedback_pill(&nul_cr, 120.0, 48.0, 1.0, &theme, "sans", "err\0msg").unwrap();
    draw_frosted_status_badge(
        &nul_cr,
        120.0,
        84.0,
        1.0,
        &theme,
        "sans",
        "ok\0badge",
        12.0,
        Weight::Semibold,
        theme.roles.accent,
        0.2,
        1.0,
        0.8,
    )
    .unwrap();
    assert_eq!(nul_cr.status(), Ok(()));
    drop(nul_cr);
    assert!(has_non_zero_pixel(&mut nul_surf));

    // Short-circuit checks for non-positive/non-finite `font_px` on `draw_frosted_status_badge`.
    let (mut blank, cr2) = make_surface_ctx(128, 64);
    for bad_px in [0.0, -0.0, -8.0, f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        draw_frosted_status_badge(
            &cr2,
            64.0,
            16.0,
            1.0,
            &theme,
            "sans",
            "skip",
            bad_px,
            Weight::Bold,
            theme.roles.error,
            0.5,
            1.0,
            1.0,
        )
        .unwrap();
    }
    assert_eq!(cr2.status(), Ok(()));
    drop(cr2);
    assert!(!has_non_zero_pixel(&mut blank));

    // Valid spinner & padlock edge alphas/scales render without error in reduced-motion mode.
    let (mut ind_surf, cr3) = make_surface_ctx(128, 64);
    draw_verifying_spinner(&cr3, 32.0, 32.0, 1.0, -0.5, true, theme.roles.success).unwrap();
    draw_vector_padlock(&cr3, 96.0, 32.0, 0.0, theme.roles.accent, 2.5).unwrap();
    assert_eq!(cr3.status(), Ok(()));
    drop(cr3);
    assert!(has_non_zero_pixel(&mut ind_surf));
}

#[test]
fn status_overline_badge_covers_all_states_and_locales_with_valid_copy() {
    let preset = default_preset();
    let states = [
        AuthVisualState::Idle { breath_phase: 0.0 },
        AuthVisualState::Typing { char_count: 1 },
        AuthVisualState::Verifying {
            char_count: 4,
            spinner_phase: 0.5,
        },
        AuthVisualState::Error {
            failed_attempts: 2,
            shake_offset_px: 4.0,
        },
    ];
    for locale in UiLocale::ALL {
        for mode in [ColorMode::Dark, ColorMode::Light] {
            let theme = preset.resolve(mode, EyeCareMode::Comfort, false);
            for state in &states {
                let (mut surf, cr) = make_surface_ctx(260, 48);
                draw_status_overline_badge(&cr, 130.0, 8.0, 1.0, &theme, locale, state, "sans");
                assert_eq!(cr.status(), Ok(()));
                drop(cr);
                assert!(has_non_zero_pixel(&mut surf));

                let label = super::super::types_copy::status_badge_label(locale, state);
                assert!(!label.is_empty());
                assert_eq!(label.trim(), label);
                assert!(!label.chars().any(char::is_control));
            }
        }
    }
}
