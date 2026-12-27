//! Headless unit tests for `display_input::niri_overview_gestures` finite-guarded clamping helpers.
//!
//! - **What this file owns**: Pure Rust assertions verifying `clamp_overview_zoom`,
//!   `clamp_dnd_trigger_px`, and `prepare_overview_gestures_pair` against `NaN` variants, `±Inf`,
//!   `-0.0`, subnormals, extreme floats, halfway rounding boundaries, epsilon neighbors, fixed
//!   points, monotonicity, idempotence, fallback clamping/ignoring, `OverviewSettingsKdl` range
//!   alignment for `0.25..=1.0`, and pre-write dual-file validation without requiring GTK
//!   initialization, D-Bus, or a compositor.
//! - **Explicitly does NOT touch**: Never spawns GTK widgets, never writes KDL files, and never
//!   invokes `NiriClient`.

use niridesk_design::{tr, validate_single_language_copy};
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    DesktopSettingsKdl, GesturesSettingsKdl, InputSettingsKdl, OverviewSettingsKdl,
};

use super::{clamp_dnd_trigger_px, clamp_overview_zoom, prepare_overview_gestures_pair};

/// Canonical 17 Unicode Bidi override/isolate/mark and invisible format scalars (ascending).
const ALL_17_BIDI_CHARS: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}',
    '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
    '\u{FEFF}',
];

/// All 18 non-control Unicode `White_Space` scalars (U+0085 belongs to C1 controls).
const NON_CONTROL_UNICODE_WS_18: [char; 18] = [
    '\u{00A0}', '\u{1680}', '\u{2000}', '\u{2001}', '\u{2002}', '\u{2003}', '\u{2004}', '\u{2005}',
    '\u{2006}', '\u{2007}', '\u{2008}', '\u{2009}', '\u{200A}', '\u{2028}', '\u{2029}', '\u{202F}',
    '\u{205F}', '\u{3000}',
];

fn all_65_controls() -> Vec<char> {
    (0x00_u32..=0x1F)
        .chain(std::iter::once(0x7F))
        .chain(0x80_u32..=0x9F)
        .filter_map(char::from_u32)
        .collect()
}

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
    assert!((clamp_overview_zoom(f64::MIN) - 0.25).abs() < 1e-12);
    assert!((clamp_overview_zoom(-f64::MAX) - 0.25).abs() < 1e-12);
    assert!((clamp_overview_zoom(-0.5) - 0.25).abs() < 1e-12);
    assert!((clamp_overview_zoom(0.0) - 0.25).abs() < 1e-12);
    assert!((clamp_overview_zoom(0.1) - 0.25).abs() < 1e-12);
    assert!((clamp_overview_zoom(0.249) - 0.25).abs() < 1e-12);
    assert!((clamp_overview_zoom(0.25) - 0.25).abs() < 1e-12);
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
        assert!((out - 0.25).abs() < 1e-12, "expected 0.25 for {small:?}, got {out}");
    }

    assert!((clamp_overview_zoom(0.25 - f64::EPSILON) - 0.25).abs() < 1e-12);
    assert!((clamp_overview_zoom(0.25 + f64::EPSILON) - 0.25).abs() < 1e-12);
    assert!((clamp_overview_zoom(0.254_999_999_999) - 0.25).abs() < 1e-12);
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
    assert!((clamp_overview_zoom(0.245) - 0.25).abs() < 1e-12);
    assert!((clamp_overview_zoom(0.255) - 0.26).abs() < 1e-12);
    assert!((clamp_overview_zoom(0.275) - 0.28).abs() < 1e-12);
    assert!((clamp_overview_zoom(0.505) - 0.51).abs() < 1e-12);
    assert!((clamp_overview_zoom(0.755) - 0.76).abs() < 1e-12);
    assert!((clamp_overview_zoom(0.995) - 1.00).abs() < 1e-12);
}

#[test]
fn clamp_overview_zoom_preserves_every_001_fixed_point() {
    for pct in 25_u32..=100 {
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
    let mut prev = 0.25_f64;
    for i in -200_i32..=1200 {
        let raw = f64::from(i) / 1000.0;
        let out = clamp_overview_zoom(raw);
        assert!(out.is_finite());
        assert!((0.25..=1.0).contains(&out), "out of bounds for {raw}: {out}");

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
fn clamp_overview_zoom_matches_schema_range() {
    // Every clamped output passes OverviewSettingsKdl::validate_ranges(), including inputs below 0.25.
    for raw in [
        -1.0,
        0.0,
        0.1,
        0.249,
        0.25,
        0.37,
        0.5,
        0.75,
        1.0,
        2.0,
        f64::NAN,
        f64::NEG_INFINITY,
        f64::INFINITY,
    ] {
        let z = clamp_overview_zoom(raw);
        let ov = OverviewSettingsKdl {
            zoom: Some(z),
            ..OverviewSettingsKdl::default()
        };
        assert!(ov.validate_ranges().is_ok(), "schema rejected {z} (from {raw})");
    }

    // Confirm raw schema lower bound remains 0.25 while clamping lifts 0.1 up to 0.25.
    assert!((clamp_overview_zoom(0.1) - 0.25).abs() < 1e-12);
    let ov_low = OverviewSettingsKdl {
        zoom: Some(0.1),
        ..OverviewSettingsKdl::default()
    };
    assert!(ov_low.validate_ranges().is_err());
}

#[test]
fn prepare_overview_gestures_pair_validates_both_before_write() {
    let orig_desk = DesktopSettingsKdl {
        gaps: 12,
        ..DesktopSettingsKdl::default()
    };
    let orig_input = InputSettingsKdl {
        repeat_rate: 45,
        ..InputSettingsKdl::default()
    };

    let valid_ov = OverviewSettingsKdl {
        zoom: Some(0.5),
        backdrop_color: Some("#1e1e2e".to_string()),
        workspace_shadow_enabled: Some(true),
    };
    let valid_gest = GesturesSettingsKdl {
        hot_corners_top_left: true,
        dnd_edge_view_scroll_trigger_width: 40,
        ..GesturesSettingsKdl::default()
    };

    let (desk, input) =
        prepare_overview_gestures_pair(&orig_desk, &orig_input, valid_ov.clone(), valid_gest.clone())
            .expect("valid pair must succeed");
    assert_eq!(desk.gaps, 12);
    assert_eq!(desk.overview, valid_ov);
    assert_eq!(input.repeat_rate, 45);
    assert_eq!(input.gestures, valid_gest);

    // Invalid overview zoom rejects the pair.
    let bad_ov = OverviewSettingsKdl {
        zoom: Some(0.1),
        ..OverviewSettingsKdl::default()
    };
    assert!(prepare_overview_gestures_pair(&orig_desk, &orig_input, bad_ov, valid_gest.clone()).is_err());

    // Invalid overview color rejects the pair.
    let bad_color_ov = OverviewSettingsKdl {
        backdrop_color: Some("not-a-color".to_string()),
        ..OverviewSettingsKdl::default()
    };
    assert!(prepare_overview_gestures_pair(&orig_desk, &orig_input, bad_color_ov, valid_gest).is_err());

    // Invalid gesture range rejects the pair even when overview is valid.
    let bad_gest = GesturesSettingsKdl {
        dnd_edge_view_scroll_trigger_width: 0,
        ..GesturesSettingsKdl::default()
    };
    assert!(prepare_overview_gestures_pair(&orig_desk, &orig_input, valid_ov, bad_gest).is_err());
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

#[test]
fn prepare_overview_gestures_pair_backdrop_color_hex_and_empty_boundaries() {
    let orig_desk = DesktopSettingsKdl {
        gaps: 16,
        ..DesktopSettingsKdl::default()
    };
    let orig_input = InputSettingsKdl {
        repeat_rate: 50,
        ..InputSettingsKdl::default()
    };
    let desk_before = orig_desk.clone();
    let input_before = orig_input.clone();

    for ok_color in [
        None,
        Some(""),
        Some("   "),
        Some("#1e1e2e"),
        Some("#1E1E2E"),
        Some("#1e1e2eff"),
        Some("#00000000"),
        Some("#FFFFFFFF"),
        Some("  #1e1e2e  "),
    ] {
        let ov = OverviewSettingsKdl {
            backdrop_color: ok_color.map(str::to_string),
            ..OverviewSettingsKdl::default()
        };
        let (desk, input) = prepare_overview_gestures_pair(
            &orig_desk,
            &orig_input,
            ov.clone(),
            GesturesSettingsKdl::default(),
        )
        .unwrap_or_else(|e| panic!("expected valid backdrop_color {ok_color:?}, got {e}"));
        assert_eq!(desk.gaps, 16);
        assert_eq!(input.repeat_rate, 50);
        assert_eq!(desk.overview, ov);
    }

    for bad_color in [
        "#",
        "#123",
        "#1234",
        "#12345",
        "#1234567",
        "#123456789",
        "1e1e2e",
        "#1e1e2g",
        "red",
        "##1e1e2e",
        "#1e 1e2e",
    ] {
        let ov = OverviewSettingsKdl {
            backdrop_color: Some(bad_color.to_string()),
            ..OverviewSettingsKdl::default()
        };
        assert!(
            prepare_overview_gestures_pair(
                &orig_desk,
                &orig_input,
                ov,
                GesturesSettingsKdl::default(),
            )
            .is_err(),
            "expected invalid backdrop_color {bad_color:?} to be rejected"
        );
    }

    // Inputs remain unmodified across both Ok and Err paths.
    assert_eq!(orig_desk, desk_before);
    assert_eq!(orig_input, input_before);
}

#[test]
fn prepare_overview_gestures_pair_backdrop_color_bidi_controls_and_unicode_ws() {
    let controls = all_65_controls();
    assert_eq!(ALL_17_BIDI_CHARS.len(), 17);
    assert_eq!(NON_CONTROL_UNICODE_WS_18.len(), 18);
    assert_eq!(controls.len(), 65);
    assert!(NON_CONTROL_UNICODE_WS_18.iter().all(|c| c.is_whitespace() && !c.is_control()));

    let orig_desk = DesktopSettingsKdl::default();
    let orig_input = InputSettingsKdl::default();
    let check = |color: String| {
        prepare_overview_gestures_pair(
            &orig_desk,
            &orig_input,
            OverviewSettingsKdl {
                backdrop_color: Some(color),
                ..OverviewSettingsKdl::default()
            },
            GesturesSettingsKdl::default(),
        )
    };

    for ch in ALL_17_BIDI_CHARS {
        assert!(check(ch.to_string()).is_err(), "bidi U+{:04X} alone", ch as u32);
        assert!(check(format!("{ch}#1e1e2e")).is_err(), "bidi U+{:04X} prefix", ch as u32);
        assert!(check(format!("#1e1{ch}e2e")).is_err(), "bidi U+{:04X} infix", ch as u32);
        assert!(check(format!("#1e1e2e{ch}")).is_err(), "bidi U+{:04X} suffix", ch as u32);
    }

    for ch in controls {
        assert!(check(format!("#1e1{ch}e2e")).is_err(), "ctrl U+{:04X} infix", ch as u32);
        if ch.is_whitespace() {
            // NOTE: `OverviewSettingsKdl::validate_ranges()` uses `str::trim()`, which strips
            // C0/C1 whitespace controls (\t, \n, \x0B, \x0C, \r, U+0085), so leading/trailing or
            // sole whitespace controls pass validation while remaining raw in `backdrop_color`.
            assert!(check(ch.to_string()).is_ok(), "ws-ctrl U+{:04X} alone", ch as u32);
            assert!(check(format!("{ch}#1e1e2e")).is_ok(), "ws-ctrl U+{:04X} prefix", ch as u32);
            assert!(check(format!("#1e1e2e{ch}")).is_ok(), "ws-ctrl U+{:04X} suffix", ch as u32);
        } else {
            assert!(check(ch.to_string()).is_err(), "ctrl U+{:04X} alone", ch as u32);
            assert!(check(format!("{ch}#1e1e2e")).is_err(), "ctrl U+{:04X} prefix", ch as u32);
            assert!(check(format!("#1e1e2e{ch}")).is_err(), "ctrl U+{:04X} suffix", ch as u32);
        }
    }

    for ch in NON_CONTROL_UNICODE_WS_18 {
        assert!(check(format!("#1e1{ch}e2e")).is_err(), "unicode-ws U+{:04X} infix", ch as u32);
        // NOTE: Same `str::trim()` behavior strips all 18 non-control Unicode White_Space chars.
        assert!(check(ch.to_string()).is_ok(), "unicode-ws U+{:04X} alone", ch as u32);
        assert!(check(format!("{ch}#1e1e2e{ch}")).is_ok(), "unicode-ws U+{:04X} wrap", ch as u32);
    }
}

#[test]
fn prepare_overview_gestures_pair_zoom_and_gesture_exact_boundaries() {
    let orig_desk = DesktopSettingsKdl::default();
    let orig_input = InputSettingsKdl::default();

    for z in [0.25, 0.5, 1.0] {
        let ov = OverviewSettingsKdl {
            zoom: Some(z),
            ..OverviewSettingsKdl::default()
        };
        assert!(prepare_overview_gestures_pair(&orig_desk, &orig_input, ov, GesturesSettingsKdl::default()).is_ok());
    }
    for bad_z in [
        0.25 - f64::EPSILON,
        1.0 + f64::EPSILON,
        0.0,
        -0.25,
        f64::NAN,
        f64::INFINITY,
        f64::NEG_INFINITY,
    ] {
        let ov = OverviewSettingsKdl {
            zoom: Some(bad_z),
            ..OverviewSettingsKdl::default()
        };
        assert!(
            prepare_overview_gestures_pair(&orig_desk, &orig_input, ov, GesturesSettingsKdl::default()).is_err(),
            "zoom {bad_z:?} should be rejected"
        );
    }

    let check_gest = |mutate: fn(&mut GesturesSettingsKdl)| {
        let mut g = GesturesSettingsKdl::default();
        mutate(&mut g);
        prepare_overview_gestures_pair(&orig_desk, &orig_input, OverviewSettingsKdl::default(), g)
    };
    assert!(check_gest(|g| g.dnd_edge_view_scroll_trigger_width = 0).is_err());
    assert!(check_gest(|g| g.dnd_edge_view_scroll_trigger_width = 1).is_ok());
    assert!(check_gest(|g| g.dnd_edge_view_scroll_trigger_width = 500).is_ok());
    assert!(check_gest(|g| g.dnd_edge_view_scroll_trigger_width = 501).is_err());
    assert!(check_gest(|g| g.dnd_edge_view_scroll_trigger_width = u32::MAX).is_err());

    assert!(check_gest(|g| g.dnd_edge_workspace_switch_trigger_height = 0).is_err());
    assert!(check_gest(|g| g.dnd_edge_workspace_switch_trigger_height = 1).is_ok());
    assert!(check_gest(|g| g.dnd_edge_workspace_switch_trigger_height = 500).is_ok());
    assert!(check_gest(|g| g.dnd_edge_workspace_switch_trigger_height = 501).is_err());
    assert!(check_gest(|g| g.dnd_edge_workspace_switch_trigger_height = u32::MAX).is_err());

    assert!(check_gest(|g| g.dnd_edge_view_scroll_delay_ms = 0).is_ok());
    assert!(check_gest(|g| g.dnd_edge_view_scroll_delay_ms = 5000).is_ok());
    assert!(check_gest(|g| g.dnd_edge_view_scroll_delay_ms = 5001).is_err());
    assert!(check_gest(|g| g.dnd_edge_view_scroll_delay_ms = u32::MAX).is_err());

    assert!(check_gest(|g| g.dnd_edge_workspace_switch_delay_ms = 0).is_ok());
    assert!(check_gest(|g| g.dnd_edge_workspace_switch_delay_ms = 5000).is_ok());
    assert!(check_gest(|g| g.dnd_edge_workspace_switch_delay_ms = 5001).is_err());
    assert!(check_gest(|g| g.dnd_edge_workspace_switch_delay_ms = u32::MAX).is_err());

    assert!(check_gest(|g| g.dnd_edge_view_scroll_max_speed = 0).is_err());
    assert!(check_gest(|g| g.dnd_edge_view_scroll_max_speed = 1).is_ok());
    assert!(check_gest(|g| g.dnd_edge_view_scroll_max_speed = 10_000).is_ok());
    assert!(check_gest(|g| g.dnd_edge_view_scroll_max_speed = 10_001).is_err());
    assert!(check_gest(|g| g.dnd_edge_view_scroll_max_speed = u32::MAX).is_err());

    assert!(check_gest(|g| g.dnd_edge_workspace_switch_max_speed = 0).is_err());
    assert!(check_gest(|g| g.dnd_edge_workspace_switch_max_speed = 1).is_ok());
    assert!(check_gest(|g| g.dnd_edge_workspace_switch_max_speed = 10_000).is_ok());
    assert!(check_gest(|g| g.dnd_edge_workspace_switch_max_speed = 10_001).is_err());
    assert!(check_gest(|g| g.dnd_edge_workspace_switch_max_speed = u32::MAX).is_err());

    // Both invalid simultaneously still rejects cleanly.
    let bad_ov = OverviewSettingsKdl {
        zoom: Some(2.0),
        ..OverviewSettingsKdl::default()
    };
    let bad_gest = GesturesSettingsKdl {
        dnd_edge_view_scroll_max_speed: 0,
        ..GesturesSettingsKdl::default()
    };
    assert!(prepare_overview_gestures_pair(&orig_desk, &orig_input, bad_ov, bad_gest).is_err());
}

#[test]
fn clamp_helpers_handle_ulp_neighbors_signaling_nans_and_overflow() {
    let snan_pos = f64::from_bits(0x7ff0_0000_0000_0001);
    let snan_neg = f64::from_bits(0xfff0_0000_0000_0001);
    for snan in [snan_pos, snan_neg] {
        assert!((clamp_overview_zoom(snan) - 0.5).abs() < 1e-12);
        assert!(clamp_overview_zoom(snan).is_sign_positive());
        assert_eq!(clamp_dnd_trigger_px(snan, 0), 1);
        assert_eq!(clamp_dnd_trigger_px(snan, u32::MAX), 500);
    }

    let below_min = f64::from_bits(0.25_f64.to_bits() - 1);
    let above_max = f64::from_bits(1.0_f64.to_bits() + 1);
    assert!((clamp_overview_zoom(below_min) - 0.25).abs() < 1e-12);
    assert!((clamp_overview_zoom(above_max) - 1.0).abs() < 1e-12);

    assert_eq!(clamp_dnd_trigger_px(0.499_999_999_999_999_94, 30), 1);
    assert_eq!(clamp_dnd_trigger_px(f64::from(u32::MAX) + 1.0, 30), 500);
    assert_eq!(clamp_dnd_trigger_px(1e20, 30), 500);
    assert_eq!(clamp_dnd_trigger_px(-1e20, 30), 1);
}

#[test]
fn overview_gestures_static_ui_copy_is_pure_single_language() {
    for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
        let labels = [
            tr(loc, "总览视图与边缘手势", "Overview & Edge Gestures"),
            tr(
                loc,
                "配置工作区总览缩放、背景色与阴影，以及四角热角和拖拽边缘滚动手势；保存前自动执行语法校验。",
                "Configure workspace overview zoom, backdrop color, and shadows plus hot corners and drag edge gestures with pre-save validation.",
            ),
            tr(loc, "预览总览", "Toggle Overview"),
            tr(loc, "保存总览与手势", "Save Settings"),
            tr(loc, "总览缩放比例", "Overview Zoom"),
            tr(loc, "总览背景色", "Overview Backdrop Color"),
            tr(loc, "总览工作区阴影", "Overview Workspace Shadow"),
            tr(loc, "默认", "Default"),
            tr(loc, "开启", "On"),
            tr(loc, "关闭", "Off"),
            tr(loc, "屏幕热角触发", "Hot Corners"),
            tr(loc, "左上", "TL"),
            tr(loc, "右上", "TR"),
            tr(loc, "左下", "BL"),
            tr(loc, "右下", "BR"),
            tr(loc, "拖拽窗口至左右边缘自动滚动", "DnD Edge View Scroll"),
            tr(loc, "触发宽度（像素）", "Trigger width (px)"),
            tr(loc, "拖拽窗口至上下边缘切换工作区", "DnD Edge Workspace Switch"),
            tr(loc, "触发高度（像素）", "Trigger height (px)"),
            tr(loc, "高级拖拽边缘手势参数", "Advanced Drag Edge Gestures"),
            tr(loc, "已校验并生效", "Validated & Applied"),
            tr(loc, "保存失败", "Save Failed"),
        ];
        for copy in labels {
            assert_eq!(
                validate_single_language_copy(loc, copy),
                Ok(()),
                "invalid copy ({loc:?}): {copy:?}"
            );
            assert!(!copy.chars().any(|c| c.is_control() || ALL_17_BIDI_CHARS.contains(&c) || NON_CONTROL_UNICODE_WS_18.contains(&c)));
        }
    }
}
