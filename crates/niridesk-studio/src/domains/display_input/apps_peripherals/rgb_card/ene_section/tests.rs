//! Focused unit tests for `rgb_card::ene_section::copy_and_math`.
//!
//! What this file owns:
//! - Pure unit tests verifying finite guards, writability/mode/color logic, whitespace-first Bidi
//!   sanitization, truncation bounds, and single-language copy compliance without initializing GTK.

use std::path::PathBuf;

use niridesk_design::validate_single_language_copy;
use niridesk_ipc::UiLocale;
use niridesk_rgb::{AccessStatus, RgbColor, RgbError, RgbMode};

use crate::domains::display_input::apps_peripherals::rgb_helpers::ArgbColorSource;

use super::copy_and_math::{
    DEFAULT_ENE_BRIGHTNESS, WARM_WHITE_COLOR, brightness_scale_opacity, clamp_brightness_pct,
    color_for_source, effective_sync_mode, ene_action_tooltips, format_apply_success_copy,
    format_sanitized_rgb_error, format_sync_success_copy, is_ene_writable, rgb_channel_unit,
    sanitize_ene_display_text, swatch_border_extent, swatch_inner_extent, theme_color_for_source,
};

fn design_locale(loc: UiLocale) -> niridesk_design::UiLocale {
    match loc {
        UiLocale::ZhCn => niridesk_design::UiLocale::ZhCn,
        UiLocale::EnUs => niridesk_design::UiLocale::EnUs,
    }
}

#[test]
fn clamp_brightness_pct_guards_non_finite_and_bounds() {
    assert_eq!(clamp_brightness_pct(0.0, 50), 0);
    assert_eq!(clamp_brightness_pct(100.0, 50), 100);
    assert_eq!(clamp_brightness_pct(42.6, 10), 43);
    assert_eq!(clamp_brightness_pct(-15.0, 50), 0);
    assert_eq!(clamp_brightness_pct(250.0, 50), 100);
    assert_eq!(clamp_brightness_pct(f64::NAN, 67), 67);
    assert_eq!(clamp_brightness_pct(f64::INFINITY, 67), 67);
    assert_eq!(clamp_brightness_pct(f64::NEG_INFINITY, 180), 100);
    assert_eq!(clamp_brightness_pct(f64::NAN, DEFAULT_ENE_BRIGHTNESS), 80);
}

#[test]
fn swatch_and_color_math_stay_finite_and_clamped() {
    assert_eq!(rgb_channel_unit(0), 0.0);
    assert_eq!(rgb_channel_unit(255), 1.0);
    assert!((rgb_channel_unit(128) - (128.0 / 255.0)).abs() < 1e-9);
    assert_eq!(swatch_inner_extent(0), 2.0);
    assert_eq!(swatch_inner_extent(-10), 2.0);
    assert_eq!(swatch_inner_extent(20), 18.0);
    assert_eq!(swatch_border_extent(0), 2.0);
    assert_eq!(swatch_border_extent(20), 19.0);
    assert_eq!(brightness_scale_opacity(RgbMode::Off), 0.5);
    assert_eq!(brightness_scale_opacity(RgbMode::Static), 1.0);
    assert_eq!(brightness_scale_opacity(RgbMode::Breath), 1.0);
}

#[test]
fn writability_mode_and_color_sources_match_contract() {
    assert!(is_ene_writable(false, Some(AccessStatus::ReadWrite)));
    assert!(!is_ene_writable(true, Some(AccessStatus::ReadWrite)));
    assert!(!is_ene_writable(false, Some(AccessStatus::ReadOnly)));
    assert!(!is_ene_writable(
        false,
        Some(AccessStatus::RootOnlyNeedsUdev)
    ));
    assert!(!is_ene_writable(false, Some(AccessStatus::MissingNode)));
    assert!(!is_ene_writable(false, None));

    assert_eq!(effective_sync_mode(RgbMode::Off), RgbMode::Static);
    assert_eq!(effective_sync_mode(RgbMode::Static), RgbMode::Static);
    assert_eq!(effective_sync_mode(RgbMode::Breath), RgbMode::Breath);
    assert_eq!(effective_sync_mode(RgbMode::Direct), RgbMode::Direct);

    let accent = RgbColor::new(0x11, 0x22, 0x33);
    let secondary = RgbColor::new(0x44, 0x55, 0x66);
    assert_eq!(
        color_for_source(ArgbColorSource::ThemeAccent, accent, secondary),
        accent
    );
    assert_eq!(
        color_for_source(ArgbColorSource::ThemeSecondary, accent, secondary),
        secondary
    );
    assert_eq!(
        color_for_source(ArgbColorSource::WarmWhite, accent, secondary),
        WARM_WHITE_COLOR
    );
    assert_eq!(
        theme_color_for_source(ArgbColorSource::ThemeAccent, accent, secondary),
        Some(accent)
    );
    assert_eq!(
        theme_color_for_source(ArgbColorSource::ThemeSecondary, accent, secondary),
        Some(secondary)
    );
    assert_eq!(
        theme_color_for_source(ArgbColorSource::WarmWhite, accent, secondary),
        None
    );
}

#[test]
fn sanitize_ene_display_text_collapses_whitespace_before_controls_and_strips_bidi() {
    let raw = "  \u{202E}hidraw5\r\n\t\u{2066}ENE\u{0007}\u{200F}\u{061C}  ARGB\u{0085}\u{2069}  ";
    assert_eq!(sanitize_ene_display_text(raw, 64), "hidraw5 ENE ARGB");

    assert_eq!(sanitize_ene_display_text("Alpha Beta", 6), "Alpha…");
    assert_eq!(sanitize_ene_display_text("Alpha   Beta", 7), "Alpha…");
    assert_eq!(sanitize_ene_display_text("anything", 0), "");
    assert_eq!(
        sanitize_ene_display_text("\u{202E}\u{2066}\r\n\t\u{0000}", 32),
        ""
    );
}

#[test]
fn localized_ene_copy_and_sanitized_errors_pass_single_language_validation() {
    let errors = [
        RgbError::PermissionDenied {
            path: PathBuf::from("/dev/\u{202E}hidraw5\nspoof"),
        },
        RgbError::DeviceNotFound("missing".into()),
        RgbError::RazerBusy { attempts: 3 },
        RgbError::Timeout { timeout_ms: 500 },
        RgbError::UnsupportedPollingRate(250),
        RgbError::Cli("\u{202A}bad\r\nerr\u{202C}".into()),
    ];

    for loc in UiLocale::ALL {
        let d_loc = design_locale(loc);

        for ro in [false, true] {
            for acc in [
                None,
                Some(AccessStatus::ReadOnly),
                Some(AccessStatus::RootOnlyNeedsUdev),
                Some(AccessStatus::ReadWrite),
            ] {
                let (sync_tip, apply_tip) = ene_action_tooltips(ro, acc, loc);
                assert_eq!(validate_single_language_copy(d_loc, sync_tip), Ok(()));
                assert_eq!(validate_single_language_copy(d_loc, apply_tip), Ok(()));
            }
        }

        for mode in [RgbMode::Static, RgbMode::Breath, RgbMode::Off] {
            let sync_msg = format_sync_success_copy("#11AAFF", mode, 120, loc);
            assert_eq!(validate_single_language_copy(d_loc, &sync_msg), Ok(()));
            assert!(sync_msg.contains("100%"));

            let apply_msg = format_apply_success_copy(mode, "#11AAFF", 75, loc);
            assert_eq!(validate_single_language_copy(d_loc, &apply_msg), Ok(()));
        }

        for err in &errors {
            let msg = format_sanitized_rgb_error(err, loc);
            assert!(!msg.is_empty());
            assert!(!msg.contains('\n'));
            assert!(!msg.contains('\r'));
            assert!(!msg.contains('\u{202E}'));
            assert!(!msg.contains('\u{202A}'));
            // Skip strict zh_CN token check only for variants embedding arbitrary untrusted ASCII payloads.
            if !matches!(err, RgbError::PermissionDenied { .. } | RgbError::Cli(_)) {
                assert_eq!(validate_single_language_copy(d_loc, &msg), Ok(()));
            }
        }
        let clean_perm = format_sanitized_rgb_error(
            &RgbError::PermissionDenied {
                path: PathBuf::from("/dev/hidraw5"),
            },
            loc,
        );
        assert_eq!(validate_single_language_copy(d_loc, &clean_perm), Ok(()));
    }
}
