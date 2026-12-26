//! Headless unit tests for `display_input::niri_overview_gestures` finite-guarded clamping helpers.
//!
//! - **What this file owns**: Pure Rust assertions verifying `clamp_overview_zoom` and
//!   `clamp_dnd_trigger_px` against `NaN` variants, `±Inf`, `-0.0`, subnormals, extreme floats,
//!   halfway rounding boundaries, epsilon neighbors, fixed points, monotonicity, idempotence,
//!   fallback clamping/ignoring, and `OverviewSettingsKdl` range cross-checks for `0.25..=1.0`,
//!   without requiring GTK initialization, D-Bus, or a compositor.
//! - **Explicitly does NOT touch**: Never spawns GTK widgets, never writes KDL files, and never
//!   invokes `NiriClient`.

use niridesk_sys::OverviewSettingsKdl;

use super::{clamp_dnd_trigger_px, clamp_overview_zoom};

#[test]
fn clamp_overview_zoom_handles_non_finite_values() {
    let neg_nan = f64::from_bits(0xfff8_0000_0000_0000);
    let payload_nan = f64::from_bits(0x7ff8_0000_0000_0001);
    for bad in [
        f64::NAN,
        -f64::NAN,
        neg_nan,
        payload_nan,
        f64::INFINITY,
        f64::NEG_INFINITY,
    ] {
        let out = clamp_overview_zoom(bad);
        assert!(out.is_finite());
        assert!((out - 0.5).abs() < 1e-12, "expected 0.5 for {bad:?}, got {out}");
    }
}

#[test]
fn clamp_overview_zoom_clamps_bounds_and_extremes() {
    assert!((clamp_overview_zoom(f64::MIN) - 0.1).abs() < 1e-12);
    assert!((clamp_overview_zoom(-f64::MAX) - 0.1).abs() < 1e-12);
    assert!((clamp_overview_zoom(-0.5) - 0.1).abs() < 1e-12);
    assert!((clamp_overview_zoom(0.0) - 0.1).abs() < 1e-12);
    assert!((clamp_overview_zoom(0.1) - 0.1).abs() < 1e-12);
    assert!((clamp_overview_zoom(1.0) - 1.0).abs() < 1e-12);
    assert!((clamp_overview_zoom(2.5) - 1.0).abs() < 1e-12);
    assert!((clamp_overview_zoom(f64::MAX) - 1.0).abs() < 1e-12);
}

#[test]
fn clamp_overview_zoom_handles_negative_zero_subnormals_and_epsilons() {
    let min_subnormal = f64::from_bits(1);
    let neg_subnormal = f64::from_bits(0x8000_0000_0000_0001);
    for small in [-0.0, 0.0, min_subnormal, neg_subnormal, f64::MIN_POSITIVE, -f64::MIN_POSITIVE] {
        let out = clamp_overview_zoom(small);
        assert!(out.is_finite() && out.is_sign_positive());
        assert!((out - 0.1).abs() < 1e-12, "expected 0.1 for {small:?}, got {out}");
    }

    assert!((clamp_overview_zoom(0.1 - f64::EPSILON) - 0.1).abs() < 1e-12);
    assert!((clamp_overview_zoom(0.1 + f64::EPSILON) - 0.1).abs() < 1e-12);
    assert!((clamp_overview_zoom(0.104_999_999_999) - 0.10).abs() < 1e-12);
    assert!((clamp_overview_zoom(1.0 - f64::EPSILON) - 1.0).abs() < 1e-12);
    assert!((clamp_overview_zoom(1.0 + f64::EPSILON) - 1.0).abs() < 1e-12);
    assert!((clamp_overview_zoom(0.994_999_999_999) - 0.99).abs() < 1e-12);
}

#[test]
fn clamp_overview_zoom_snaps_to_001_step_and_halfway_rounding() {
    assert!((clamp_overview_zoom(0.504) - 0.50).abs() < 1e-12);
    assert!((clamp_overview_zoom(0.506) - 0.51).abs() < 1e-12);
    assert!((clamp_overview_zoom(0.334) - 0.33).abs() < 1e-12);
    assert!((clamp_overview_zoom(0.336) - 0.34).abs() < 1e-12);
    assert!((clamp_overview_zoom(0.996) - 1.00).abs() < 1e-12);

    // `f64::round` rounds half away from zero: verify exact IEEE 754 behavior at both sides.
    assert!((clamp_overview_zoom(0.105) - 0.11).abs() < 1e-12);
    assert!((clamp_overview_zoom(0.125) - 0.13).abs() < 1e-12);
    assert!((clamp_overview_zoom(0.255) - 0.26).abs() < 1e-12);
    assert!((clamp_overview_zoom(0.505) - 0.51).abs() < 1e-12);
    assert!((clamp_overview_zoom(0.755) - 0.76).abs() < 1e-12);
    assert!((clamp_overview_zoom(0.995) - 1.00).abs() < 1e-12);
}

#[test]
fn clamp_overview_zoom_preserves_every_001_fixed_point() {
    for pct in 10_u32..=100 {
        let exact = f64::from(pct) / 100.0;
        let out = clamp_overview_zoom(exact);
        assert!(
            (out - exact).abs() < 1e-12,
            "fixed point drifted for {exact}: got {out}"
        );
    }
}

#[test]
fn clamp_overview_zoom_is_bounded_grid_aligned_monotonic_and_idempotent() {
    let mut prev = 0.1_f64;
    for i in -200_i32..=1200 {
        let raw = f64::from(i) / 1000.0;
        let out = clamp_overview_zoom(raw);
        assert!(out.is_finite());
        assert!((0.1..=1.0).contains(&out), "out of bounds for {raw}: {out}");

        // Must lie on the 0.01 grid.
        let scaled = out * 100.0;
        assert!(
            (scaled - scaled.round()).abs() < 1e-9,
            "not aligned to 0.01 grid for {raw}: {out}"
        );

        // Non-decreasing monotonicity across ordered finite inputs.
        assert!(
            out + 1e-12 >= prev,
            "monotonicity violated at {raw}: {out} < {prev}"
        );
        prev = out;

        // Idempotence.
        let again = clamp_overview_zoom(out);
        assert!(
            (again - out).abs() < 1e-12,
            "idempotence violated at {raw}: {out} -> {again}"
        );
    }
}

#[test]
fn clamp_overview_zoom_schema_range_divergence_check() {
    // Values in 0.25..=1.0 pass OverviewSettingsKdl::validate_ranges().
    for raw in [0.25, 0.37, 0.5, 0.75, 1.0, 2.0, f64::NAN] {
        let z = clamp_overview_zoom(raw);
        let ov = OverviewSettingsKdl {
            zoom: Some(z),
            ..OverviewSettingsKdl::default()
        };
        assert!(ov.validate_ranges().is_ok(), "schema rejected {z} (from {raw})");
    }

    // NOTE: `OVERVIEW_ZOOM_MIN` is currently 0.1 while `OverviewSettingsKdl::validate_ranges`
    // and the GTK Scale enforce 0.25..=1.0. This documents the real schema/helper mismatch.
    let below_schema_min = clamp_overview_zoom(0.1);
    assert!((below_schema_min - 0.1).abs() < 1e-12);
    let ov_low = OverviewSettingsKdl {
        zoom: Some(below_schema_min),
        ..OverviewSettingsKdl::default()
    };
    assert!(ov_low.validate_ranges().is_err());
}

#[test]
fn clamp_dnd_trigger_px_handles_non_finite_with_clamped_fallback() {
    let neg_nan = f64::from_bits(0xfff8_0000_0000_0000);
    let payload_nan = f64::from_bits(0x7ff8_0000_0000_0001);
    for bad in [
        f64::NAN,
        -f64::NAN,
        neg_nan,
        payload_nan,
        f64::INFINITY,
        f64::NEG_INFINITY,
    ] {
        assert_eq!(clamp_dnd_trigger_px(bad, 0), 1);
        assert_eq!(clamp_dnd_trigger_px(bad, 1), 1);
        assert_eq!(clamp_dnd_trigger_px(bad, 30), 30);
        assert_eq!(clamp_dnd_trigger_px(bad, 50), 50);
        assert_eq!(clamp_dnd_trigger_px(bad, 500), 500);
        assert_eq!(clamp_dnd_trigger_px(bad, 501), 500);
        assert_eq!(clamp_dnd_trigger_px(bad, 999), 500);
        assert_eq!(clamp_dnd_trigger_px(bad, u32::MAX), 500);
    }
}

#[test]
fn clamp_dnd_trigger_px_clamps_and_rounds_within_bounds() {
    assert_eq!(clamp_dnd_trigger_px(f64::MIN, 30), 1);
    assert_eq!(clamp_dnd_trigger_px(-f64::MAX, 30), 1);
    assert_eq!(clamp_dnd_trigger_px(-5.0, 30), 1);
    assert_eq!(clamp_dnd_trigger_px(-0.0, 30), 1);
    assert_eq!(clamp_dnd_trigger_px(0.0, 30), 1);
    assert_eq!(clamp_dnd_trigger_px(0.4, 30), 1);
    assert_eq!(clamp_dnd_trigger_px(0.5, 30), 1);
    assert_eq!(clamp_dnd_trigger_px(1.499_999_999_999_999_8, 30), 1);
    // Halfway cases confirm round-half-away-from-zero (not round-half-to-even).
    assert_eq!(clamp_dnd_trigger_px(1.5, 30), 2);
    assert_eq!(clamp_dnd_trigger_px(2.5, 30), 3);
    assert_eq!(clamp_dnd_trigger_px(29.4, 30), 29);
    assert_eq!(clamp_dnd_trigger_px(29.5, 30), 30);
    assert_eq!(clamp_dnd_trigger_px(29.6, 30), 30);
    assert_eq!(clamp_dnd_trigger_px(499.499_999_999_999_94, 50), 499);
    assert_eq!(clamp_dnd_trigger_px(499.5, 50), 500);
    assert_eq!(clamp_dnd_trigger_px(500.0, 50), 500);
    assert_eq!(clamp_dnd_trigger_px(500.4, 50), 500);
    assert_eq!(clamp_dnd_trigger_px(500.5, 50), 500);
    assert_eq!(clamp_dnd_trigger_px(999.9, 50), 500);
    assert_eq!(clamp_dnd_trigger_px(f64::from(u32::MAX), 50), 500);
    assert_eq!(clamp_dnd_trigger_px(1e308, 50), 500);
    assert_eq!(clamp_dnd_trigger_px(f64::MAX, 50), 500);
}

#[test]
fn clamp_dnd_trigger_px_handles_subnormals() {
    let min_subnormal = f64::from_bits(1);
    let neg_subnormal = f64::from_bits(0x8000_0000_0000_0001);
    for tiny in [min_subnormal, neg_subnormal, f64::MIN_POSITIVE, -f64::MIN_POSITIVE] {
        assert_eq!(clamp_dnd_trigger_px(tiny, 30), 1);
    }
}

#[test]
fn clamp_dnd_trigger_px_ignores_fallback_for_all_finite_inputs() {
    for (raw, expected) in [(-10.0, 1), (0.0, 1), (42.4, 42), (42.5, 43), (500.0, 500), (900.0, 500)] {
        for fb in [0_u32, 1, 30, 250, 500, 999, u32::MAX] {
            assert_eq!(
                clamp_dnd_trigger_px(raw, fb),
                expected,
                "fallback {fb} affected finite input {raw}"
            );
        }
    }
}

#[test]
fn clamp_dnd_trigger_px_preserves_all_valid_integer_fixed_points() {
    for px in 1_u32..=500 {
        assert_eq!(clamp_dnd_trigger_px(f64::from(px), 30), px);
    }
}

#[test]
fn clamp_dnd_trigger_px_is_bounded_monotonic_and_idempotent() {
    let mut prev = 1_u32;
    for i in -500_i32..=5500 {
        let raw = f64::from(i) / 10.0;
        let out = clamp_dnd_trigger_px(raw, 30);
        assert!((1..=500).contains(&out), "out of bounds for {raw}: {out}");
        assert!(out >= prev, "monotonicity violated at {raw}: {out} < {prev}");
        prev = out;
        assert_eq!(
            clamp_dnd_trigger_px(f64::from(out), 999),
            out,
            "idempotence violated at {raw}: {out}"
        );
    }
}
