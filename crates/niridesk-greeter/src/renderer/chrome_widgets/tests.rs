//! Unit tests for `niridesk-greeter::renderer::chrome_widgets` sanitization, numeric guards,
//! and Cairo/Pango widget rendering invariants.
//!
//! - **Owns**: Focused tests for all 17 Bidi/invisible format codepoints, all 65 Unicode control
//!   characters, all 18 non-ASCII non-control Unicode whitespace characters, truncation/overflow
//!   boundaries, non-finite geometry/scale clamping, and widget draw paths across states/modes.
//! - **Does NOT own**: Full-frame rendering tests (kept in sibling `renderer/tests.rs`).
//!   Zero GTK display, zero `env::set_var`, zero hardcoded host paths.

use cairo::{Context, Format, ImageSurface};
use niridesk_design::{ColorMode, EyeCareMode, Rgb, default_preset};
use niridesk_ipc::UiLocale;
use pango::Weight;

use super::guards::{
    finite_or, safe_alpha, safe_hit_rect, safe_pango_i32, safe_pango_width_i32, safe_positive,
    safe_radius, safe_scale, sanitize_display_text, sanitize_preserving_spacing,
};
use super::{
    draw_battery_badge, draw_footer_hint_pill, draw_frosted_status_badge, draw_layout_short_pill,
    draw_power_action_pill, draw_selector_pill, draw_status_overline_badge,
    draw_top_corner_captions, draw_vertically_centered_text,
};
use crate::power::PowerAction;
use crate::power_badge::BatteryStatus;
use crate::renderer::{GreeterAuthVisualState, GreeterFocus, HitRect};

const BIDI_17: &[char] = &[
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}',
    '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
    '\u{FEFF}',
];

const UNICODE_WS_18: &[char] = &[
    '\u{00A0}', '\u{1680}', '\u{2000}', '\u{2001}', '\u{2002}', '\u{2003}', '\u{2004}', '\u{2005}',
    '\u{2006}', '\u{2007}', '\u{2008}', '\u{2009}', '\u{200A}', '\u{2028}', '\u{2029}', '\u{202F}',
    '\u{205F}', '\u{3000}',
];

fn all_controls_65() -> Vec<char> {
    (0x00u32..=0x1F)
        .chain(std::iter::once(0x7F))
        .chain(0x80u32..=0x9F)
        .map(|cp| char::from_u32(cp).expect("valid control scalar"))
        .collect()
}

#[test]
fn sanitize_strips_all_17_bidi_all_65_controls_and_handles_all_18_unicode_ws() {
    // Verify exact canonical set sizes.
    assert_eq!(BIDI_17.len(), 17);
    assert_eq!(UNICODE_WS_18.len(), 18);
    let controls = all_controls_65();
    assert_eq!(controls.len(), 65);

    // Every one of the 17 Bidi/invisible format codepoints is stripped in both sanitizers.
    for &ch in BIDI_17 {
        let s = format!("a{ch}b");
        assert_eq!(
            sanitize_display_text(&s, 16),
            "ab",
            "sanitize_display_text must strip U+{:04X}",
            ch as u32
        );
        assert_eq!(
            sanitize_preserving_spacing(&s),
            "ab",
            "sanitize_preserving_spacing must strip U+{:04X}",
            ch as u32
        );
    }

    // All 65 Unicode control chars: the 6 whitespace controls (`\t`, `\n`, `\x0B`, `\x0C`, `\r`,
    // NEL `U+0085`) normalize to `' '`; the other 59 are removed without inserting spaces.
    for &ch in &controls {
        assert!(ch.is_control());
        let s = format!("a{ch}b");
        let expected = if ch.is_whitespace() { "a b" } else { "ab" };
        assert_eq!(
            sanitize_display_text(&s, 16),
            expected,
            "sanitize_display_text mismatch for control U+{:04X}",
            ch as u32
        );
        assert_eq!(
            sanitize_preserving_spacing(&s),
            expected,
            "sanitize_preserving_spacing mismatch for control U+{:04X}",
            ch as u32
        );
    }

    // All 18 non-ASCII non-control Unicode whitespace codepoints collapse in display mode and
    // map 1:1 to ASCII `' '` in preserving-spacing mode.
    for &ws in UNICODE_WS_18 {
        assert!(ws.is_whitespace() && !ws.is_control());
        assert_eq!(
            sanitize_display_text(&format!("a{ws}{ws}b"), 16),
            "a b",
            "sanitize_display_text must collapse U+{:04X}",
            ws as u32
        );
        assert_eq!(
            sanitize_preserving_spacing(&format!("a{ws}{ws}b")),
            "a  b",
            "sanitize_preserving_spacing must convert U+{:04X} to space",
            ws as u32
        );
    }
}

#[test]
fn sanitize_display_text_collapses_whitespace_before_controls_and_handles_truncation_bounds() {
    let poisoned = "  alice\t\n\u{00A0}\u{202E}bob\x07carol\x1b\x00  dave  ";
    assert_eq!(sanitize_display_text(poisoned, 64), "alice bobcarol dave");
    assert_eq!(sanitize_display_text("foo  \x07  bar", 64), "foo bar");

    // Trailing space immediately before ellipsis is trimmed; trailing spaces past exact fit do
    // NOT trigger spurious truncation.
    assert_eq!(sanitize_display_text("hello world", 7), "hello…");
    assert_eq!(sanitize_display_text("hello\t  world", 7), "hello…");
    assert_eq!(sanitize_display_text("hello world", 6), "hello…");
    assert_eq!(sanitize_display_text("ab c", 3), "ab…");
    assert_eq!(sanitize_display_text("hello   ", 5), "hello");
    assert_eq!(sanitize_display_text("hello", 1), "…");
    assert_eq!(sanitize_display_text("hello", 0), "");
    assert_eq!(sanitize_display_text("   \t\u{202E}\x07  ", 8), "");

    // Character count (not UTF-8 byte count) drives truncation; `usize::MAX` does not overflow.
    assert_eq!(sanitize_display_text("你好世界和平", 4), "你好世…");
    assert_eq!(sanitize_display_text("你好", usize::MAX), "你好");
    assert_eq!(sanitize_display_text("", usize::MAX), "");

    // Preserving-spacing keeps multi-space separators and caps strictly at 512 chars.
    let static_copy = "⇪  大写\u{202E}\u{200B}\u{FEFF}\x07\n锁定   ·   Esc";
    assert_eq!(
        sanitize_preserving_spacing(static_copy),
        "⇪  大写 锁定   ·   Esc"
    );
    let huge = "x".repeat(2048);
    assert_eq!(sanitize_preserving_spacing(&huge).chars().count(), 512);
    assert_eq!(sanitize_display_text(&huge, 16).chars().count(), 16);
}

#[test]
fn numeric_guards_clamp_boundaries_non_finite_and_overflow_values() {
    assert_eq!(finite_or(f64::NAN, 7.0), 7.0);
    assert_eq!(finite_or(f64::INFINITY, 7.0), 7.0);
    assert_eq!(finite_or(f64::NEG_INFINITY, 7.0), 7.0);
    assert_eq!(finite_or(-0.0, 7.0), -0.0);
    assert_eq!(finite_or(3.5, 7.0), 3.5);

    assert_eq!(safe_scale(f64::NAN), 1.0);
    assert_eq!(safe_scale(f64::INFINITY), 1.0);
    assert_eq!(safe_scale(f64::NEG_INFINITY), 1.0);
    assert_eq!(safe_scale(0.0), 1.0);
    assert_eq!(safe_scale(-2.0), 1.0);
    assert_eq!(safe_scale(0.01), 0.25);
    assert_eq!(safe_scale(99.0), 8.0);
    assert_eq!(safe_scale(1.25), 1.25);

    assert_eq!(safe_positive(f64::NAN, 12.0), 12.0);
    assert_eq!(safe_positive(f64::INFINITY, 12.0), 12.0);
    assert_eq!(safe_positive(0.0, 12.0), 12.0);
    assert_eq!(safe_positive(-0.0, 12.0), 12.0);
    assert_eq!(safe_positive(-1.0, 12.0), 12.0);
    assert_eq!(safe_positive(f64::MIN_POSITIVE, 12.0), f64::MIN_POSITIVE);

    assert_eq!(safe_alpha(f64::NAN), 0.0);
    assert_eq!(safe_alpha(f64::INFINITY), 0.0);
    assert_eq!(safe_alpha(f64::NEG_INFINITY), 0.0);
    assert_eq!(safe_alpha(-0.5), 0.0);
    assert_eq!(safe_alpha(1.5), 1.0);
    assert_eq!(safe_alpha(0.42), 0.42);

    assert_eq!(safe_radius(f64::NAN, 40.0), 0.0);
    assert_eq!(safe_radius(-5.0, 40.0), 0.0);
    assert_eq!(safe_radius(10.0, -40.0), 0.0);
    assert_eq!(safe_radius(10.0, 0.0), 0.0);
    assert_eq!(safe_radius(10.0, f64::NAN), 0.0);
    assert_eq!(safe_radius(10.0, f64::INFINITY), 0.0);
    assert_eq!(safe_radius(999.0, 40.0), 20.0);
    assert_eq!(safe_radius(8.0, 40.0), 8.0);
    assert!(safe_radius(f64::MAX, f64::MAX).is_finite());

    let half_max = i32::MAX / 2;
    assert_eq!(safe_pango_i32(f64::NAN), 0);
    assert_eq!(safe_pango_i32(f64::INFINITY), 0);
    assert_eq!(safe_pango_i32(f64::MAX), 0);
    assert_eq!(safe_pango_i32(1e12), half_max);
    assert_eq!(safe_pango_i32(-1e12), -half_max);
    assert_eq!(safe_pango_i32(0.0), 0);

    assert_eq!(safe_pango_width_i32(f64::NAN), 1);
    assert_eq!(safe_pango_width_i32(f64::INFINITY), 1);
    assert_eq!(safe_pango_width_i32(f64::NEG_INFINITY), 1);
    assert_eq!(safe_pango_width_i32(0.0), 1);
    assert_eq!(safe_pango_width_i32(-50.0), 1);
    assert_eq!(safe_pango_width_i32(1e12), half_max);

    for bad in [
        HitRect { x: f64::NAN, y: 0.0, w: 100.0, h: 40.0 },
        HitRect { x: 0.0, y: f64::INFINITY, w: 100.0, h: 40.0 },
        HitRect { x: 0.0, y: 0.0, w: 0.0, h: 40.0 },
        HitRect { x: 0.0, y: 0.0, w: 100.0, h: -1.0 },
        HitRect { x: 0.0, y: 0.0, w: f64::INFINITY, h: 40.0 },
    ] {
        assert!(safe_hit_rect(bad).is_none());
    }
    let valid = HitRect { x: -10.0, y: 5.0, w: 120.0, h: 36.0 };
    assert_eq!(safe_hit_rect(valid), Some(valid));
}

#[test]
fn chrome_widgets_guard_non_finite_geometry_and_scale_without_poisoning_cairo() {
    let theme = default_preset().resolve(ColorMode::Dark, EyeCareMode::Comfort, false);
    let surf = ImageSurface::create(Format::ARgb32, 320, 180).unwrap();
    let cr = Context::new(&surf).unwrap();

    assert_eq!(
        draw_vertically_centered_text(
            &cr,
            f64::NAN,
            10.0,
            24.0,
            "ok",
            "sans-serif",
            f64::NAN,
            Weight::Normal,
            false,
            f64::INFINITY,
            Rgb::WHITE,
            f64::NAN,
            true,
        ),
        (0.0, 0.0)
    );
    draw_top_corner_captions(
        &cr,
        f64::NAN,
        f64::INFINITY,
        f64::NAN,
        &theme,
        UiLocale::EnUs,
        "sans-serif",
    );
    assert_eq!(
        draw_battery_badge(
            &cr,
            f64::INFINITY,
            f64::NAN,
            &theme,
            "sans-serif",
            BatteryStatus::from_percent(50, false),
        )
        .unwrap(),
        (0.0, 0.0)
    );
    draw_layout_short_pill(
        &cr,
        f64::NAN,
        Some(f64::NAN),
        f64::NAN,
        &theme,
        "sans-serif",
        "EN",
    )
    .unwrap();
    draw_status_overline_badge(
        &cr,
        f64::NAN,
        10.0,
        f64::NAN,
        &theme,
        UiLocale::EnUs,
        GreeterFocus::Password,
        &GreeterAuthVisualState::Idle { breath_phase: 0.0 },
        "sans-serif",
    );
    assert_eq!(
        draw_frosted_status_badge(
            &cr,
            f64::INFINITY,
            10.0,
            f64::NAN,
            &theme,
            "sans-serif",
            "warn\u{202E}\x07",
            f64::NAN,
            Weight::Bold,
            theme.roles.warning,
            f64::NAN,
            f64::INFINITY,
            f64::NAN,
        )
        .unwrap(),
        0.0
    );
    draw_selector_pill(
        &cr,
        HitRect {
            x: f64::NAN,
            y: 10.0,
            w: 180.0,
            h: 40.0,
        },
        f64::NAN,
        &theme,
        "sans-serif",
        "monospace",
        "@alice\u{202E}",
        Some("Tab"),
        true,
        false,
        true,
    )
    .unwrap();
    assert_eq!(
        draw_footer_hint_pill(
            &cr,
            f64::NAN,
            10.0,
            f64::NAN,
            f64::INFINITY,
            &theme,
            "sans-serif",
            "hint",
        )
        .unwrap(),
        0.0
    );
    assert_eq!(
        draw_power_action_pill(
            &cr,
            f64::INFINITY,
            10.0,
            f64::NAN,
            f64::NAN,
            &theme,
            "sans-serif",
            "Reboot",
            PowerAction::Reboot,
            false,
            true,
        )
        .unwrap(),
        HitRect::default()
    );
    assert!(
        draw_footer_hint_pill(
            &cr,
            160.0,
            40.0,
            f64::NAN,
            f64::INFINITY,
            &theme,
            "sans-serif",
            "hint",
        )
        .unwrap()
            > 0.0
    );
    assert!(cr.status().is_ok());
}

#[test]
fn chrome_widgets_render_all_states_modes_and_return_aligned_hit_rects() {
    let surf = ImageSurface::create(Format::ARgb32, 640, 360).unwrap();
    let cr = Context::new(&surf).unwrap();

    for mode in [ColorMode::Dark, ColorMode::Light] {
        let theme = default_preset().resolve(mode, EyeCareMode::Comfort, false);
        for locale in [UiLocale::EnUs, UiLocale::ZhCn] {
            draw_top_corner_captions(&cr, 640.0, 1.0, 1.0, &theme, locale, "sans-serif");

            let (bat_left, bat_cy) = draw_battery_badge(
                &cr,
                640.0,
                1.0,
                &theme,
                "sans-serif",
                BatteryStatus::from_percent(82, true),
            )
            .unwrap();
            assert!(bat_left.is_finite() && bat_left < 640.0 && bat_cy.is_finite());

            // Empty/Bidi-only layout tags safely no-op; valid and oversized tags render cleanly.
            draw_layout_short_pill(
                &cr,
                bat_left - 8.0,
                Some(bat_cy),
                1.0,
                &theme,
                "sans-serif",
                "\u{202E}\u{200B}\x07   ",
            )
            .unwrap();
            draw_layout_short_pill(
                &cr,
                bat_left - 8.0,
                None,
                1.0,
                &theme,
                "sans-serif",
                "US-EXTENDED-LAYOUT-NAME-OVERFLOW",
            )
            .unwrap();

            for state in [
                GreeterAuthVisualState::Idle { breath_phase: 0.5 },
                GreeterAuthVisualState::TypingVisible {
                    prompt: "OTP:\u{202E}",
                    text: "123456\x07",
                },
                GreeterAuthVisualState::TypingSecret { char_count: 8 },
                GreeterAuthVisualState::Verifying {
                    spinner_phase: 0.25,
                    char_count: 8,
                },
                GreeterAuthVisualState::StartingSession {
                    spinner_phase: 0.5,
                },
                GreeterAuthVisualState::Error {
                    failed_attempts: 2,
                    shake_offset_px: 4.0,
                    detail: Some("Auth failed\x07\nretry"),
                },
            ] {
                draw_status_overline_badge(
                    &cr,
                    320.0,
                    60.0,
                    1.0,
                    &theme,
                    locale,
                    GreeterFocus::Password,
                    &state,
                    "sans-serif",
                );
            }
        }

        let bh = draw_frosted_status_badge(
            &cr,
            320.0,
            100.0,
            1.0,
            &theme,
            "sans-serif",
            "Caps Lock\u{202E}\x07",
            12.0,
            Weight::Bold,
            theme.roles.warning,
            0.2,
            1.0,
            0.8,
        )
        .unwrap();
        assert!(bh > 0.0);

        let long_label = format!("user-{}\u{202E}\x07", "a".repeat(200));
        for (focused, hovered, is_user, kc) in [
            (true, false, true, Some("Tab")),
            (false, true, false, Some("F2")),
            (false, false, true, Some("\u{202E}\x07")),
            (true, true, false, None),
        ] {
            draw_selector_pill(
                &cr,
                HitRect {
                    x: 40.0,
                    y: 140.0,
                    w: 220.0,
                    h: 40.0,
                },
                1.0,
                &theme,
                "sans-serif",
                "monospace",
                &long_label,
                kc,
                focused,
                hovered,
                is_user,
            )
            .unwrap();
        }

        for action in [PowerAction::Reboot, PowerAction::PowerOff] {
            for (hovered, armed) in [(false, false), (true, false), (false, true)] {
                let right_edge = 600.0;
                let rect = draw_power_action_pill(
                    &cr,
                    right_edge,
                    220.0,
                    34.0,
                    1.0,
                    &theme,
                    "sans-serif",
                    "Action\u{202E}\x07",
                    action,
                    hovered,
                    armed,
                )
                .unwrap();
                assert!(rect.w > 0.0 && rect.h == 34.0);
                assert!((rect.x + rect.w - right_edge).abs() <= 1.0);
            }
        }
    }
    assert!(cr.status().is_ok());
}
