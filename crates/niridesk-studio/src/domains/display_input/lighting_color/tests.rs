//! Headless unit tests for `display_input::lighting_color` pure math helpers, backend badge
//! formatting, preset selection, and timer-slot cancellation invariants.
//!
//! - **What this file owns**: Pure Rust assertions runnable without GTK initialization, display
//!   servers, D-Bus, or `/dev/i2c-*` access.
//! - **Explicitly does NOT touch**: Never spawns GTK widgets, never writes `night-light.json`, and
//!   never calls `BrightnessController::set_percent` on real hardware.

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;

use niridesk_design::validate_single_language_copy;
use niridesk_ipc::UiLocale;
use niridesk_sys::BrightnessBackend;

use super::cancel_timer_slot;
use super::helpers::{
    BRIGHTNESS_FALLBACK_PCT, BRIGHTNESS_MAX_PCT, BRIGHTNESS_MIN_PCT, KELVIN_FALLBACK, KELVIN_MAX,
    KELVIN_MIN, KELVIN_PRESET_VALUES, KELVIN_STEP, clamp_brightness_pct,
    format_brightness_backend_badge, is_kelvin_preset, kelvin_presets, nearest_kelvin_preset,
    snap_kelvin_k,
};
use crate::domains::BadgeKind;

#[test]
fn brightness_unavailable_badge_passes_single_language_copy() {
    for loc in UiLocale::ALL {
        let (kind, txt) = format_brightness_backend_badge(&BrightnessBackend::Unavailable, loc);
        assert_eq!(kind, BadgeKind::Warn);
        assert_eq!(validate_single_language_copy(loc, &txt), Ok(()));
    }
}

#[test]
fn brightness_backend_badges_report_ok_with_hardware_name() {
    let ddc = BrightnessBackend::DdcCi {
        output_name: "DP-1".into(),
        i2c_bus: Some(4),
    };
    let sysfs = BrightnessBackend::SysfsBacklight {
        device_name: "intel_backlight".into(),
        sysfs_dir: PathBuf::from("/sys/class/backlight/intel_backlight"),
        max_raw: 1200,
    };
    for loc in UiLocale::ALL {
        let (ddc_kind, ddc_txt) = format_brightness_backend_badge(&ddc, loc);
        assert_eq!(ddc_kind, BadgeKind::Ok);
        assert!(ddc_txt.contains("DP-1"));

        let (sysfs_kind, sysfs_txt) = format_brightness_backend_badge(&sysfs, loc);
        assert_eq!(sysfs_kind, BadgeKind::Ok);
        assert!(sysfs_txt.contains("intel_backlight"));
    }
}

#[test]
fn clamp_brightness_pct_guards_non_finite_and_bounds() {
    for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        assert_eq!(clamp_brightness_pct(bad), BRIGHTNESS_FALLBACK_PCT);
    }
    assert_eq!(clamp_brightness_pct(-f64::MAX), BRIGHTNESS_MIN_PCT);
    assert_eq!(clamp_brightness_pct(-10.0), BRIGHTNESS_MIN_PCT);
    assert_eq!(clamp_brightness_pct(0.0), BRIGHTNESS_MIN_PCT);
    assert_eq!(clamp_brightness_pct(4.4), BRIGHTNESS_MIN_PCT);
    assert_eq!(clamp_brightness_pct(4.5), 5);
    assert_eq!(clamp_brightness_pct(50.4), 50);
    assert_eq!(clamp_brightness_pct(50.6), 51);
    assert_eq!(clamp_brightness_pct(100.0), BRIGHTNESS_MAX_PCT);
    assert_eq!(clamp_brightness_pct(150.0), BRIGHTNESS_MAX_PCT);
    assert_eq!(clamp_brightness_pct(f64::MAX), BRIGHTNESS_MAX_PCT);
}

#[test]
fn snap_kelvin_k_guards_non_finite_and_snaps_to_50k() {
    for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        assert_eq!(snap_kelvin_k(bad), KELVIN_FALLBACK);
    }
    assert_eq!(snap_kelvin_k(-f64::MAX), KELVIN_MIN);
    assert_eq!(snap_kelvin_k(-1000.0), KELVIN_MIN);
    assert_eq!(snap_kelvin_k(2476.0), KELVIN_MIN);
    assert_eq!(snap_kelvin_k(3224.0), 3200);
    assert_eq!(snap_kelvin_k(3225.0), 3250);
    assert_eq!(snap_kelvin_k(4200.0), 4200);
    assert_eq!(snap_kelvin_k(6475.0), KELVIN_MAX);
    assert_eq!(snap_kelvin_k(7000.0), KELVIN_MAX);
    assert_eq!(snap_kelvin_k(f64::MAX), KELVIN_MAX);
}

#[test]
fn nearest_kelvin_preset_and_membership_match_expected_steps() {
    assert_eq!(nearest_kelvin_preset(2500), 3200);
    assert_eq!(nearest_kelvin_preset(3700), 3200);
    assert_eq!(nearest_kelvin_preset(3701), 4200);
    assert_eq!(nearest_kelvin_preset(4700), 4200);
    assert_eq!(nearest_kelvin_preset(4701), 5200);
    assert_eq!(nearest_kelvin_preset(5850), 5200);
    assert_eq!(nearest_kelvin_preset(5851), 6500);
    assert_eq!(nearest_kelvin_preset(6500), 6500);

    for preset in KELVIN_PRESET_VALUES {
        assert!(is_kelvin_preset(preset));
        assert!((KELVIN_MIN..=KELVIN_MAX).contains(&preset));
        assert_eq!(preset % KELVIN_STEP, 0);
    }
    for non_preset in [2500, 3250, 4500, 6000] {
        assert!(!is_kelvin_preset(non_preset));
    }
}

#[test]
fn brightness_and_kelvin_helpers_are_idempotent_across_domain() {
    for raw in -20..=140 {
        let clamped = clamp_brightness_pct(f64::from(raw));
        assert!((BRIGHTNESS_MIN_PCT..=BRIGHTNESS_MAX_PCT).contains(&clamped));
        assert_eq!(clamp_brightness_pct(f64::from(clamped)), clamped);
    }
    for raw in (2000..=7000).step_by(25) {
        let snapped = snap_kelvin_k(f64::from(raw));
        assert!((KELVIN_MIN..=KELVIN_MAX).contains(&snapped));
        assert_eq!(snapped % KELVIN_STEP, 0);
        assert_eq!(snap_kelvin_k(f64::from(snapped)), snapped);
    }
}

#[test]
fn constants_and_empty_timer_cancel_are_safe() {
    assert!((BRIGHTNESS_MIN_PCT..=BRIGHTNESS_MAX_PCT).contains(&BRIGHTNESS_FALLBACK_PCT));
    assert!((KELVIN_MIN..=KELVIN_MAX).contains(&KELVIN_FALLBACK));
    assert_eq!(KELVIN_FALLBACK % KELVIN_STEP, 0);
    assert_eq!(KELVIN_MIN % KELVIN_STEP, 0);
    assert_eq!(KELVIN_MAX % KELVIN_STEP, 0);

    let slot = Rc::new(RefCell::new(None));
    cancel_timer_slot(&slot);
    assert!(slot.borrow().is_none());

    for loc in UiLocale::ALL {
        let presets = kelvin_presets(loc);
        let values: Vec<u16> = presets.iter().map(|(k, _, _)| *k).collect();
        assert_eq!(values, KELVIN_PRESET_VALUES);
        assert!(presets.iter().all(|(_, lbl, tip)| !lbl.is_empty() && !tip.is_empty()));
    }
}
