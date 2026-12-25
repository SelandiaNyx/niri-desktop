//! Headless unit tests for `display_input::niri_overview_gestures` finite-guarded clamping helpers.
//!
//! - **What this file owns**: Pure Rust assertions verifying `clamp_overview_zoom` and
//!   `clamp_dnd_trigger_px` against `NaN`, `±Inf`, extreme floats, rounding boundaries, and fallback
//!   clamping without requiring GTK initialization, D-Bus, or a compositor.
//! - **Explicitly does NOT touch**: Never spawns GTK widgets, never writes KDL files, and never
//!   invokes `NiriClient`.

use super::{clamp_dnd_trigger_px, clamp_overview_zoom};

#[test]
fn clamp_overview_zoom_handles_non_finite_values() {
    for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        assert!((clamp_overview_zoom(bad) - 0.5).abs() < 1e-12);
    }
}

#[test]
fn clamp_overview_zoom_clamps_bounds_and_extremes() {
    assert!((clamp_overview_zoom(-f64::MAX) - 0.1).abs() < 1e-12);
    assert!((clamp_overview_zoom(-0.5) - 0.1).abs() < 1e-12);
    assert!((clamp_overview_zoom(0.0) - 0.1).abs() < 1e-12);
    assert!((clamp_overview_zoom(0.1) - 0.1).abs() < 1e-12);
    assert!((clamp_overview_zoom(1.0) - 1.0).abs() < 1e-12);
    assert!((clamp_overview_zoom(2.5) - 1.0).abs() < 1e-12);
    assert!((clamp_overview_zoom(f64::MAX) - 1.0).abs() < 1e-12);
}

#[test]
fn clamp_overview_zoom_snaps_to_001_step() {
    assert!((clamp_overview_zoom(0.504) - 0.50).abs() < 1e-12);
    assert!((clamp_overview_zoom(0.506) - 0.51).abs() < 1e-12);
    assert!((clamp_overview_zoom(0.334) - 0.33).abs() < 1e-12);
    assert!((clamp_overview_zoom(0.336) - 0.34).abs() < 1e-12);
    assert!((clamp_overview_zoom(0.996) - 1.00).abs() < 1e-12);
}

#[test]
fn clamp_dnd_trigger_px_handles_non_finite_with_clamped_fallback() {
    for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        assert_eq!(clamp_dnd_trigger_px(bad, 30), 30);
        assert_eq!(clamp_dnd_trigger_px(bad, 50), 50);
        assert_eq!(clamp_dnd_trigger_px(bad, 0), 1);
        assert_eq!(clamp_dnd_trigger_px(bad, 999), 500);
    }
}

#[test]
fn clamp_dnd_trigger_px_clamps_and_rounds_within_bounds() {
    assert_eq!(clamp_dnd_trigger_px(-f64::MAX, 30), 1);
    assert_eq!(clamp_dnd_trigger_px(-5.0, 30), 1);
    assert_eq!(clamp_dnd_trigger_px(0.0, 30), 1);
    assert_eq!(clamp_dnd_trigger_px(0.4, 30), 1);
    assert_eq!(clamp_dnd_trigger_px(29.4, 30), 29);
    assert_eq!(clamp_dnd_trigger_px(29.6, 30), 30);
    assert_eq!(clamp_dnd_trigger_px(500.0, 50), 500);
    assert_eq!(clamp_dnd_trigger_px(999.9, 50), 500);
    assert_eq!(clamp_dnd_trigger_px(f64::MAX, 50), 500);
}
