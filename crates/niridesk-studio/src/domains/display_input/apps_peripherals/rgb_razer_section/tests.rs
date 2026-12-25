//! Focused unit tests for `rgb_razer_section::copy_and_math`.
//!
//! What this file owns:
//! - Pure unit tests verifying finite-guarded DPI clamping, 10-second idle sleep snapping,
//!   writability and udev hint predicates, tooltip matrices, and single-language copy compliance
//!   without initializing GTK.

use niridesk_design::validate_single_language_copy;
use niridesk_ipc::UiLocale;
use niridesk_rgb::{
    AccessStatus, RAZER_MAX_DPI, RAZER_MAX_IDLE_SECS, RAZER_MIN_DPI, RAZER_MIN_IDLE_SECS,
};

use super::copy_and_math::{
    DEFAULT_RAZER_DPI, DEFAULT_RAZER_IDLE_SECS, clamp_dpi_f64, clamp_dpi_i32, clamp_dpi_u16,
    clamp_idle_sleep_u16, format_razer_apply_success_copy, format_razer_read_success_copy,
    is_razer_writable, needs_udev_hint, razer_action_tooltips, snap_idle_sleep_f64,
};

fn design_locale(loc: UiLocale) -> niridesk_design::UiLocale {
    match loc {
        UiLocale::ZhCn => niridesk_design::UiLocale::ZhCn,
        UiLocale::EnUs => niridesk_design::UiLocale::EnUs,
    }
}

#[test]
fn writability_and_udev_hint_predicates_match_contract() {
    assert!(is_razer_writable(false, Some(AccessStatus::ReadWrite)));
    assert!(!is_razer_writable(true, Some(AccessStatus::ReadWrite)));
    assert!(!is_razer_writable(false, Some(AccessStatus::ReadOnly)));
    assert!(!is_razer_writable(
        false,
        Some(AccessStatus::RootOnlyNeedsUdev)
    ));
    assert!(!is_razer_writable(false, Some(AccessStatus::MissingNode)));
    assert!(!is_razer_writable(false, None));

    assert!(needs_udev_hint(Some(AccessStatus::RootOnlyNeedsUdev)));
    assert!(needs_udev_hint(Some(AccessStatus::ReadOnly)));
    assert!(!needs_udev_hint(Some(AccessStatus::ReadWrite)));
    assert!(!needs_udev_hint(Some(AccessStatus::MissingNode)));
    assert!(!needs_udev_hint(None));
}

#[test]
fn dpi_clamping_guards_bounds_and_non_finite_inputs() {
    assert_eq!(clamp_dpi_u16(0), RAZER_MIN_DPI);
    assert_eq!(clamp_dpi_u16(1600), 1600);
    assert_eq!(clamp_dpi_u16(u16::MAX), RAZER_MAX_DPI);

    assert_eq!(clamp_dpi_i32(-500), RAZER_MIN_DPI);
    assert_eq!(clamp_dpi_i32(3200), 3200);
    assert_eq!(clamp_dpi_i32(i32::MAX), RAZER_MAX_DPI);

    assert_eq!(clamp_dpi_f64(1599.6, DEFAULT_RAZER_DPI), 1600);
    assert_eq!(clamp_dpi_f64(-10.0, DEFAULT_RAZER_DPI), RAZER_MIN_DPI);
    assert_eq!(clamp_dpi_f64(999_999.0, DEFAULT_RAZER_DPI), RAZER_MAX_DPI);
    assert_eq!(clamp_dpi_f64(f64::NAN, 800), 800);
    assert_eq!(clamp_dpi_f64(f64::INFINITY, 50), RAZER_MIN_DPI);
    assert_eq!(clamp_dpi_f64(f64::NEG_INFINITY, u16::MAX), RAZER_MAX_DPI);
}

#[test]
fn idle_sleep_snapping_steps_by_ten_and_guards_non_finite_inputs() {
    assert_eq!(clamp_idle_sleep_u16(0), RAZER_MIN_IDLE_SECS);
    assert_eq!(clamp_idle_sleep_u16(300), 300);
    assert_eq!(clamp_idle_sleep_u16(u16::MAX), RAZER_MAX_IDLE_SECS);

    assert_eq!(snap_idle_sleep_f64(64.0, DEFAULT_RAZER_IDLE_SECS), 60);
    assert_eq!(snap_idle_sleep_f64(65.0, DEFAULT_RAZER_IDLE_SECS), 70);
    assert_eq!(snap_idle_sleep_f64(300.0, 60), 300);
    assert_eq!(snap_idle_sleep_f64(0.0, 300), RAZER_MIN_IDLE_SECS);
    assert_eq!(snap_idle_sleep_f64(1e12, 300), RAZER_MAX_IDLE_SECS);
    assert_eq!(snap_idle_sleep_f64(f64::NAN, 240), 240);
    assert_eq!(snap_idle_sleep_f64(f64::INFINITY, 10), RAZER_MIN_IDLE_SECS);
    assert_eq!(
        snap_idle_sleep_f64(f64::NEG_INFINITY, u16::MAX),
        RAZER_MAX_IDLE_SECS
    );
}

#[test]
fn razer_tooltips_and_feedback_copy_obey_single_language_rules() {
    for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
        let d_loc = design_locale(loc);

        for (ro, acc) in [
            (true, Some(AccessStatus::ReadWrite)),
            (false, Some(AccessStatus::RootOnlyNeedsUdev)),
            (false, Some(AccessStatus::ReadOnly)),
            (false, None),
            (false, Some(AccessStatus::ReadWrite)),
        ] {
            let (read_tip, apply_tip) = razer_action_tooltips(ro, acc, loc);
            assert_eq!(validate_single_language_copy(d_loc, read_tip), Ok(()));
            assert_eq!(validate_single_language_copy(d_loc, apply_tip), Ok(()));
            if ro || acc != Some(AccessStatus::ReadWrite) {
                assert_eq!(read_tip, apply_tip);
            } else {
                assert_ne!(read_tip, apply_tip);
            }
        }

        let read_msg = format_razer_read_success_copy(1600, 1000, 82, loc);
        assert!(read_msg.contains("1600"));
        assert!(read_msg.contains("1000"));
        assert!(read_msg.contains("82"));
        assert_eq!(validate_single_language_copy(d_loc, &read_msg), Ok(()));

        let apply_msg = format_razer_apply_success_copy(3200, 500, 300, loc);
        assert!(apply_msg.contains("3200"));
        assert!(apply_msg.contains("500"));
        assert!(apply_msg.contains("300"));
        assert_eq!(validate_single_language_copy(d_loc, &apply_msg), Ok(()));
    }
}
