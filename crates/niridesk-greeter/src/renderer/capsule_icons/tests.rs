//! Unit tests for `niridesk-greeter::renderer::capsule_icons` non-finite Cairo/Pango guards
//! and password capsule / submit keycap / vector icon rendering invariants.
//!
//! - **Owns**: Focused tests for guard helpers, poisoned float resilience across all 8 public
//!   (`pub(super)`) draw functions, prompt/input Unicode sanitization, single-language label
//!   purity, and `TypingSecret` / `TypingVisible` submit hit-region output.
//! - **Does NOT own**: Full-frame compositor tests (kept in sibling `renderer/tests.rs`).

use cairo::{Context, Format, ImageSurface};
use niridesk_design::{ColorMode, EyeCareMode, Rgb, default_preset};
use niridesk_ipc::UiLocale;

use super::capsule_shell::draw_capsule_shell;
use super::guards::{
    MAX_FONT_PX, finite_or, safe_alpha, safe_font_px, safe_font_scale, safe_hit_rect,
    safe_icon_params, safe_pango_width_i32, safe_phase, safe_radius, safe_scale, safe_spine_width,
    safe_stroke_width, sanitize_prompt_display, sanitize_visible_input,
};
use super::submit_keycap::draw_submit_keycap;
use super::vector_icons::{draw_vector_key_prompt_icon, draw_vector_padlock};
use super::{
    draw_password_capsule, draw_vector_desktop_icon, draw_vector_power_icon,
    draw_vector_reboot_icon, draw_vector_user_icon,
};
use crate::renderer::types_copy::{
    capsule_error_label, capsule_idle_placeholder, capsule_starting_label, capsule_verifying_label,
};
use crate::renderer::{GreeterAuthVisualState, GreeterFocus, HitRect, HoveredTarget};

const CANONICAL_17_BIDI: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}',
    '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
    '\u{FEFF}',
];

fn all_65_c0_del_c1_controls() -> Vec<char> {
    (0x00u8..=0x1Fu8)
        .map(char::from)
        .chain(std::iter::once('\x7F'))
        .chain((0x80u8..=0x9Fu8).map(char::from))
        .collect()
}

fn all_18_non_control_unicode_ws() -> Vec<char> {
    ('\0'..=char::MAX)
        .filter(|&c| c != ' ' && !c.is_control() && c.is_whitespace())
        .collect()
}

fn has_cjk(s: &str) -> bool {
    s.chars()
        .any(|c| ('\u{4E00}'..='\u{9FFF}').contains(&c) || ('\u{3400}'..='\u{4DBF}').contains(&c))
}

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

#[test]
fn guard_numeric_boundaries_and_overflow_saturation() {
    assert_eq!(finite_or(0.0, 9.0), 0.0);
    assert_eq!(finite_or(-0.0, 9.0), -0.0);
    assert_eq!(finite_or(f64::MIN_POSITIVE, 9.0), f64::MIN_POSITIVE);
    assert_eq!(finite_or(f64::MAX, 9.0), f64::MAX);
    assert_eq!(finite_or(f64::MIN, 9.0), f64::MIN);
    assert_eq!(finite_or(f64::NAN, 9.0), 9.0);
    assert_eq!(finite_or(f64::INFINITY, 9.0), 9.0);
    assert_eq!(finite_or(f64::NEG_INFINITY, 9.0), 9.0);

    // Exact clamp edges for scale / font_scale / alpha.
    assert_eq!(safe_scale(0.0), 1.0);
    assert_eq!(safe_scale(-0.0), 1.0);
    assert_eq!(safe_scale(0.01), 0.25);
    assert_eq!(safe_scale(0.25), 0.25);
    assert_eq!(safe_scale(8.0), 8.0);
    assert_eq!(safe_scale(99.0), 8.0);
    assert_eq!(safe_font_scale(0.0), 1.0);
    assert_eq!(safe_font_scale(-1.0), 1.0);
    assert_eq!(safe_font_scale(0.1), 0.85);
    assert_eq!(safe_font_scale(0.85), 0.85);
    assert_eq!(safe_font_scale(1.35), 1.35);
    assert_eq!(safe_alpha(-0.01), 0.0);
    assert_eq!(safe_alpha(0.0), 0.0);
    assert_eq!(safe_alpha(1.0), 1.0);
    assert_eq!(safe_alpha(1.01), 1.0);
    assert_eq!(safe_alpha(f64::INFINITY), 0.0);

    // Radius & stroke floor guards.
    assert_eq!(safe_radius(-5.0, 20.0), 0.0);
    assert_eq!(safe_radius(f64::NEG_INFINITY, 20.0), 0.0);
    assert_eq!(safe_radius(f64::INFINITY, 20.0), 0.0);
    assert_eq!(safe_stroke_width(f64::NAN, f64::NAN), 1.0);
    assert_eq!(safe_stroke_width(f64::INFINITY, 0.0), 1.0);
    assert_eq!(safe_stroke_width(f64::NEG_INFINITY, -2.0), 1.0);
    assert_eq!(safe_stroke_width(4.5, 1.5), 4.5);

    // Phase normalization stays strictly inside [0.0, 1.0) even for extreme finite floats.
    assert_eq!(safe_phase(f64::NEG_INFINITY), 0.0);
    assert_eq!(safe_phase(0.0), 0.0);
    assert_eq!(safe_phase(-0.0), 0.0);
    assert_eq!(safe_phase(1.0), 0.0);
    assert!((0.0..1.0).contains(&safe_phase(1e305)));
    assert!((0.0..1.0).contains(&safe_phase(-1e305)));

    // Font pixel size upper bound and Pango i32 overflow saturation.
    assert_eq!(safe_font_px(0.0, 14.0), 14.0);
    assert_eq!(safe_font_px(-10.0, 14.0), 14.0);
    assert_eq!(safe_font_px(MAX_FONT_PX, 14.0), MAX_FONT_PX);
    assert_eq!(safe_font_px(MAX_FONT_PX + 1.0, 14.0), MAX_FONT_PX);
    assert_eq!(safe_pango_width_i32(0.0), 1);
    assert_eq!(safe_pango_width_i32(-5.0), 1);
    assert_eq!(safe_pango_width_i32(f64::MAX), 1); // `f64::MAX * pango::SCALE` overflows to inf
    assert_eq!(safe_pango_width_i32(f64::from(i32::MAX)), i32::MAX / 2);
    assert_eq!(safe_pango_width_i32(100.0), 100 * pango::SCALE);

    // HitRect rejects zero/negative dimensions and non-finite coordinates.
    for bad in [
        HitRect { x: f64::INFINITY, y: 0.0, w: 10.0, h: 10.0 },
        HitRect { x: 0.0, y: f64::NEG_INFINITY, w: 10.0, h: 10.0 },
        HitRect { x: 0.0, y: 0.0, w: 0.0, h: 10.0 },
        HitRect { x: 0.0, y: 0.0, w: 10.0, h: 0.0 },
        HitRect { x: 0.0, y: 0.0, w: -1.0, h: 10.0 },
        HitRect { x: 0.0, y: 0.0, w: 10.0, h: -1.0 },
    ] {
        assert!(safe_hit_rect(bad).is_none());
    }
    let ok = HitRect { x: -5.0, y: -5.0, w: 10.0, h: 10.0 };
    assert_eq!(safe_hit_rect(ok), Some(ok));

    // Icon parameter guard rejects non-finite coords and non-positive/NaN alpha.
    assert!(safe_icon_params(0.0, f64::NEG_INFINITY, 1.0, 1.0).is_none());
    assert!(safe_icon_params(0.0, 0.0, 1.0, -0.1).is_none());
    assert!(safe_icon_params(0.0, 0.0, 1.0, f64::INFINITY).is_none());
    assert_eq!(safe_icon_params(0.0, 0.0, 10.0, 0.5), Some((8.0, 0.5)));
}

#[test]
fn sanitize_prompt_display_strips_bidi_controls_normalizes_unicode_ws_and_truncates() {
    let controls = all_65_c0_del_c1_controls();
    let unicode_ws = all_18_non_control_unicode_ws();
    assert_eq!(controls.len(), 65);
    assert_eq!(unicode_ws.len(), 18);

    // Zero max_chars always yields empty.
    assert_eq!(sanitize_prompt_display("OTP code", 0), "");
    assert_eq!(sanitize_prompt_display("OTP code", usize::MAX), "OTP code");

    // All 17 canonical Bidi/format chars are stripped without creating spaces.
    for ch in CANONICAL_17_BIDI {
        let raw = format!("A{ch}B");
        assert_eq!(sanitize_prompt_display(&raw, 16), "AB", "bidi U+{:04X}", ch as u32);
    }

    // All 65 C0+DEL+C1 controls: \r, \n, \t collapse as whitespace; the other 62 strip cleanly.
    for ch in controls {
        let raw = format!("A{ch}B");
        let got = sanitize_prompt_display(&raw, 16);
        if matches!(ch, '\r' | '\n' | '\t') {
            assert_eq!(got, "A B", "ws control U+{:04X}", ch as u32);
        } else {
            assert_eq!(got, "AB", "control U+{:04X}", ch as u32);
        }
    }

    // All 18 non-control Unicode whitespace chars collapse to a single ASCII space.
    for ch in unicode_ws {
        let raw = format!("  {ch}A{ch}{ch}B{ch}  ");
        assert_eq!(sanitize_prompt_display(&raw, 16), "A B", "ws U+{:04X}", ch as u32);
    }

    // Only whitespace/bidi/controls yields empty.
    let noise: String = CANONICAL_17_BIDI
        .iter()
        .copied()
        .chain(['\r', '\n', '\t', '\x00', '\x07', '\u{0085}', '\u{3000}'])
        .collect();
    assert_eq!(sanitize_prompt_display(&noise, 16), "");

    // Exact truncation boundaries with ellipsis slot reservation.
    assert_eq!(sanitize_prompt_display("a", 1), "a");
    assert_eq!(sanitize_prompt_display("ab", 1), "…");
    assert_eq!(sanitize_prompt_display("a b", 1), "…");
    assert_eq!(sanitize_prompt_display("a b", 2), "a…");
    assert_eq!(sanitize_prompt_display("a b", 3), "a b");
    assert_eq!(sanitize_prompt_display("ab c", 3), "ab…");
    assert_eq!(sanitize_prompt_display("a  b   ", 3), "a b");
    assert_eq!(sanitize_prompt_display("你好世界", 3), "你好…");
    assert_eq!(sanitize_prompt_display("🔑🔐🔓🔒", 3), "🔑🔐…");
}

#[test]
fn sanitize_visible_input_preserves_spaces_strips_bidi_controls_and_caps_without_ellipsis() {
    let controls = all_65_c0_del_c1_controls();
    let unicode_ws = all_18_non_control_unicode_ws();

    assert_eq!(sanitize_visible_input("123456", 0), "");
    assert_eq!(sanitize_visible_input("  12 34  ", 16), "  12 34  ");
    assert_eq!(sanitize_visible_input("123456", 4), "1234");
    assert_eq!(sanitize_visible_input("123456", usize::MAX), "123456");

    for ch in CANONICAL_17_BIDI {
        let raw = format!("1{ch}2");
        assert_eq!(sanitize_visible_input(&raw, 16), "12", "bidi U+{:04X}", ch as u32);
    }

    for ch in controls {
        let raw = format!("1{ch}2");
        let got = sanitize_visible_input(&raw, 16);
        if matches!(ch, '\r' | '\n' | '\t') {
            assert_eq!(got, "1 2", "ws control U+{:04X}", ch as u32);
        } else {
            assert_eq!(got, "12", "control U+{:04X}", ch as u32);
        }
    }

    for ch in unicode_ws {
        let raw = format!("1{ch}2");
        assert_eq!(sanitize_visible_input(&raw, 16), "1 2", "ws U+{:04X}", ch as u32);
    }

    assert_eq!(sanitize_visible_input("你好世界", 2), "你好");
}

#[test]
fn password_capsule_all_states_and_submit_keycap_degenerate_bounds() {
    let surf = ImageSurface::create(Format::ARgb32, 520, 120).unwrap();
    let cr = Context::new(&surf).unwrap();
    let rect = HitRect {
        x: 32.0,
        y: 30.0,
        w: 456.0,
        h: 58.0,
    };

    for mode in [ColorMode::Dark, ColorMode::Light] {
        let theme = default_preset().resolve(mode, EyeCareMode::Comfort, false);
        for locale in [UiLocale::ZhCn, UiLocale::EnUs] {
            for state in [
                GreeterAuthVisualState::Idle { breath_phase: 0.5 },
                GreeterAuthVisualState::TypingSecret { char_count: 0 },
                GreeterAuthVisualState::TypingSecret { char_count: 1 },
                GreeterAuthVisualState::TypingSecret { char_count: 14 },
                GreeterAuthVisualState::TypingSecret { char_count: 15 },
                GreeterAuthVisualState::TypingVisible { prompt: "", text: "" },
                GreeterAuthVisualState::TypingVisible {
                    prompt: "\u{202E}\x07\u{200B}",
                    text: "",
                },
                // Bidi/control-only visible text sanitizes to empty and renders the placeholder cleanly.
                GreeterAuthVisualState::TypingVisible {
                    prompt: "OTP",
                    text: "\u{202E}\x07",
                },
                GreeterAuthVisualState::Verifying {
                    char_count: 4,
                    spinner_phase: 0.3,
                },
                GreeterAuthVisualState::StartingSession { spinner_phase: 0.7 },
                GreeterAuthVisualState::Error {
                    failed_attempts: 3,
                    shake_offset_px: 4.0,
                    detail: Some("bad password"),
                },
            ] {
                let hit = draw_password_capsule(
                    &cr,
                    rect,
                    1.0,
                    &theme,
                    locale,
                    GreeterFocus::Username,
                    Some(HoveredTarget::SubmitButton),
                    &state,
                    "sans-serif",
                    "monospace",
                )
                .unwrap();
                let expects_submit = matches!(
                    state,
                    GreeterAuthVisualState::TypingSecret { .. }
                        | GreeterAuthVisualState::TypingVisible { .. }
                );
                assert_eq!(hit != HitRect::default(), expects_submit);
            }
        }
    }

    // Degenerate submit keycap inputs degrade to HitRect::default() cleanly.
    let theme = default_preset().resolve(ColorMode::Dark, EyeCareMode::Comfort, false);
    for (cx, cw, cy) in [
        (32.0, 0.0, 59.0),
        (32.0, -50.0, 59.0),
        (f64::NEG_INFINITY, 456.0, 59.0),
        (32.0, 456.0, f64::NAN),
    ] {
        assert_eq!(
            draw_submit_keycap(&cr, cx, cw, cy, 1.0, &theme, "monospace", true).unwrap(),
            HitRect::default()
        );
    }

    let hovered_hit = draw_submit_keycap(&cr, 32.0, 456.0, 59.0, 1.0, &theme, "monospace", true).unwrap();
    let idle_hit = draw_submit_keycap(&cr, 32.0, 456.0, 59.0, 1.0, &theme, "monospace", false).unwrap();
    assert_eq!(hovered_hit, idle_hit);
    assert!(cr.status().is_ok());

    // Regression: Bidi/control-only visible input must render pixel-identically to empty text
    // (placeholder branch with no caret).
    let mut surf_empty = ImageSurface::create(Format::ARgb32, 520, 120).unwrap();
    let mut surf_bidi = ImageSurface::create(Format::ARgb32, 520, 120).unwrap();
    for (surface, input) in [
        (&mut surf_empty, ""),
        (&mut surf_bidi, "\u{202E}\x07\u{200B}"),
    ] {
        let ctx = Context::new(&*surface).unwrap();
        let hit = draw_password_capsule(
            &ctx,
            rect,
            1.0,
            &theme,
            UiLocale::EnUs,
            GreeterFocus::Password,
            None,
            &GreeterAuthVisualState::TypingVisible {
                prompt: "OTP",
                text: input,
            },
            "sans-serif",
            "monospace",
        )
        .unwrap();
        assert_ne!(hit, HitRect::default());
        assert!(ctx.status().is_ok());
        drop(ctx);
        surface.flush();
    }
    assert_eq!(
        &*surf_empty.data().unwrap(),
        &*surf_bidi.data().unwrap(),
        "Bidi/control-only text must render the placeholder identically to empty text"
    );
}

#[test]
fn capsule_copy_labels_preserve_single_language_purity() {
    for zh in [
        capsule_idle_placeholder(UiLocale::ZhCn, GreeterFocus::Password),
        capsule_idle_placeholder(UiLocale::ZhCn, GreeterFocus::Username),
        capsule_verifying_label(UiLocale::ZhCn),
        capsule_starting_label(UiLocale::ZhCn),
        capsule_error_label(UiLocale::ZhCn),
    ] {
        assert!(!zh.is_empty());
        assert!(has_cjk(zh), "expected CJK in ZhCn label: {zh:?}");
    }
    for en in [
        capsule_idle_placeholder(UiLocale::EnUs, GreeterFocus::Password),
        capsule_idle_placeholder(UiLocale::EnUs, GreeterFocus::Username),
        capsule_verifying_label(UiLocale::EnUs),
        capsule_starting_label(UiLocale::EnUs),
        capsule_error_label(UiLocale::EnUs),
    ] {
        assert!(!en.is_empty());
        assert!(!has_cjk(en), "unexpected CJK in EnUs label: {en:?}");
    }
}
