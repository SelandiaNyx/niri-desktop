//! Unit tests for `niridesk-greeter::renderer::chrome_widgets` sanitization and non-finite
//! Cairo/Pango guard paths.
//!
//! - **Owns**: Focused tests for Bidi/control stripping, whitespace collapsing order, ellipsis
//!   trimming, and non-finite geometry/scale handling.
//! - **Does NOT own**: Full-frame rendering tests (kept in sibling `renderer/tests.rs`).

use cairo::{Context, Format, ImageSurface};
use niridesk_design::{ColorMode, EyeCareMode, Rgb, default_preset};
use niridesk_ipc::UiLocale;
use pango::Weight;

use super::guards::{
    safe_alpha, safe_hit_rect, safe_pango_i32, safe_pango_width_i32, safe_positive, safe_radius,
    safe_scale, sanitize_display_text, sanitize_preserving_spacing,
};
use super::{
    draw_battery_badge, draw_footer_hint_pill, draw_frosted_status_badge, draw_layout_short_pill,
    draw_power_action_pill, draw_selector_pill, draw_status_overline_badge,
    draw_top_corner_captions, draw_vertically_centered_text,
};
use crate::power::PowerAction;
use crate::power_badge::BatteryStatus;
use crate::renderer::{GreeterAuthVisualState, GreeterFocus, HitRect};

#[test]
fn sanitize_display_text_collapses_whitespace_before_controls_strips_bidi_and_trims_before_ellipsis() {
    // Tabs/newlines/NBSP collapse to single space before control chars are stripped.
    let poisoned = "  alice\t\n\u{00A0}\u{202E}bob\x07carol\x1b\x00  dave  ";
    assert_eq!(sanitize_display_text(poisoned, 64), "alice bobcarol dave");

    // Non-whitespace controls between spaces never leave double spaces.
    assert_eq!(sanitize_display_text("foo  \x07  bar", 64), "foo bar");

    // All 17 canonical Bidi/invisible format codepoints are stripped.
    let bidi = "\u{061C}\u{200B}\u{200C}\u{200D}\u{200E}\u{200F}\u{202A}\u{202B}\u{202C}\u{202D}\u{202E}\u{2060}\u{2066}\u{2067}\u{2068}\u{2069}\u{FEFF}Niri";
    assert_eq!(sanitize_display_text(bidi, 32), "Niri");

    // Trailing whitespace immediately before the ellipsis is trimmed, and trailing whitespace
    // after exactly `max_chars` printable chars does NOT trigger spurious truncation.
    assert_eq!(sanitize_display_text("hello world", 7), "hello…");
    assert_eq!(sanitize_display_text("hello\t  world", 7), "hello…");
    assert_eq!(sanitize_display_text("hello world", 6), "hello…");
    assert_eq!(sanitize_display_text("hello   ", 5), "hello");
    assert_eq!(sanitize_display_text("hello", 1), "…");
    assert_eq!(sanitize_display_text("hello", 0), "");

    // Preserving-spacing sanitizer keeps intentional multi-space separators in static UI copy
    // while removing Bidi/control bytes, normalizing line breaks/tabs, and bounding length.
    let static_copy = "⇪  大写\u{202E}\u{200B}\u{FEFF}\x07\n锁定   ·   Esc";
    assert_eq!(sanitize_preserving_spacing(static_copy), "⇪  大写 锁定   ·   Esc");
    let huge = "x".repeat(2048);
    assert_eq!(sanitize_preserving_spacing(&huge).chars().count(), 512);
    assert_eq!(sanitize_display_text(&huge, 16).chars().count(), 16);
}

#[test]
fn chrome_widgets_guard_non_finite_geometry_and_scale_without_poisoning_cairo() {
    assert_eq!(safe_scale(f64::NAN), 1.0);
    assert_eq!(safe_scale(f64::INFINITY), 1.0);
    assert_eq!(safe_scale(-2.0), 1.0);
    assert_eq!(safe_scale(1.25), 1.25);
    assert_eq!(safe_positive(f64::NAN, 12.0), 12.0);
    assert_eq!(safe_positive(0.0, 12.0), 12.0);
    assert_eq!(safe_alpha(f64::NAN), 0.0);
    assert_eq!(safe_alpha(f64::INFINITY), 0.0);
    assert_eq!(safe_alpha(1.5), 1.0);
    assert_eq!(safe_radius(f64::NAN, 40.0), 0.0);
    assert_eq!(safe_radius(10.0, -40.0), 0.0);
    assert_eq!(safe_radius(10.0, f64::NAN), 0.0);
    assert_eq!(safe_radius(10.0, f64::INFINITY), 0.0);
    assert_eq!(safe_radius(999.0, 40.0), 20.0);
    assert_eq!(safe_pango_i32(f64::NAN), 0);
    assert!(safe_pango_width_i32(f64::INFINITY) >= 1);
    assert!(safe_pango_width_i32(f64::NEG_INFINITY) == 1);
    assert!(
        safe_hit_rect(HitRect {
            x: f64::NAN,
            y: 0.0,
            w: 100.0,
            h: 40.0
        })
        .is_none()
    );
    assert!(
        safe_hit_rect(HitRect {
            x: 0.0,
            y: 0.0,
            w: 0.0,
            h: 40.0
        })
        .is_none()
    );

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
    draw_top_corner_captions(&cr, f64::NAN, f64::INFINITY, f64::NAN, &theme, UiLocale::EnUs, "sans-serif");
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
    draw_layout_short_pill(&cr, f64::NAN, Some(f64::NAN), f64::NAN, &theme, "sans-serif", "EN").unwrap();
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
        draw_footer_hint_pill(&cr, f64::NAN, 10.0, f64::NAN, f64::INFINITY, &theme, "sans-serif", "hint")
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
    // Valid calls with NaN scale also degrade to scale=1.0 without poisoning Cairo.
    assert!(
        draw_footer_hint_pill(&cr, 160.0, 40.0, f64::NAN, f64::INFINITY, &theme, "sans-serif", "hint")
            .unwrap()
            > 0.0
    );
    assert!(cr.status().is_ok());
}
