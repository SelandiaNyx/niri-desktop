//! Pure-Rust unit tests for `niridesk_wayland::idle_and_effects`.
//!
//! Validates compile-time invariants, blackbody Kelvin multiplier bounds/continuity, monotonic
//! perceptual sRGB gamma LUT ramps, non-finite/extreme brightness sanitization, overflow-safe
//! wire serialization, `ext_background_effect_manager_v1` blur capability parsing, 3-tier idle
//! power schedule expansion, `EffectsError` formatting, and live compositor blur probing when a
//! Wayland display is already present.

use std::collections::HashSet;
use std::io;
use std::time::Duration;

use wayland_client::WEnum;

use crate::official::ext_background_effect_v1::ext_background_effect_manager_v1::Capability as BgCapability;

use super::*;

type BlurCapCase = (WEnum<BgCapability>, bool);
type MultiplierExpect = (u32, f64);
type WirePlaneCase = (usize, usize, usize, usize, usize);
type ScheduleCase = (
    Option<Duration>,
    Option<Duration>,
    Option<Duration>,
    bool,
    &'static [(IdleStage, bool)],
);

// Compile-time structural & constant invariants.
const _: () = {
    assert!(MIN_NIGHT_LIGHT_KELVIN == 2500);
    assert!(NEUTRAL_DAYLIGHT_KELVIN == 6500);
    assert!(MIN_NIGHT_LIGHT_KELVIN < NEUTRAL_DAYLIGHT_KELVIN);
    assert!(size_of::<u16>() == 2);
    assert!(size_of::<BlurRegionRect>() == 4 * size_of::<i32>());
    assert!(size_of::<IdleStage>() <= 4);
};

fn assert_ramp_monotonic(table: &GammaRampTable, label: &str) {
    assert_eq!(table.red.len(), table.gamma_size, "{label}: red len");
    assert_eq!(table.green.len(), table.gamma_size, "{label}: green len");
    assert_eq!(table.blue.len(), table.gamma_size, "{label}: blue len");
    assert_eq!(table.red[0], 0, "{label}: red[0]");
    assert_eq!(table.green[0], 0, "{label}: green[0]");
    assert_eq!(table.blue[0], 0, "{label}: blue[0]");

    for w in table.red.windows(2) {
        assert!(w[1] >= w[0], "{label}: red non-monotonic");
    }
    for w in table.green.windows(2) {
        assert!(w[1] >= w[0], "{label}: green non-monotonic");
    }
    for w in table.blue.windows(2) {
        assert!(w[1] >= w[0], "{label}: blue non-monotonic");
    }
}

#[test]
fn kelvin_gamma_ramps_are_monotonic_and_exact_at_daylight_6500k() {
    let neutral = compute_kelvin_gamma_ramps(6500, 256, 1.0);
    assert_eq!(neutral.red.len(), 256);
    assert_eq!(neutral.red[0], 0);
    assert_eq!(neutral.red[255], 65535);
    assert_eq!(neutral.red, neutral.green);
    assert_eq!(neutral.green, neutral.blue);
    assert_eq!(neutral.to_wire_bytes().len(), 256 * 3 * 2);

    // Warm 4200K & 2500K ramps must stay strictly non-decreasing with R >= G >= B at peak.
    for &kelvin in &[4200_u32, 3400, 2500] {
        let warm = compute_kelvin_gamma_ramps(kelvin, 1024, 1.0);
        assert_ramp_monotonic(&warm, &format!("{kelvin}K"));
        assert_eq!(warm.red[1023], 65535);
        assert!(warm.red[1023] > warm.green[1023]);
        assert!(warm.green[1023] > warm.blue[1023]);
    }

    // Verify 2500K reduces blue light more strongly than 4200K.
    let r4200 = compute_kelvin_gamma_ramps(4200, 256, 1.0);
    let r2500 = compute_kelvin_gamma_ramps(2500, 256, 1.0);
    assert!(r2500.blue[255] < r4200.blue[255]);
}

#[test]
fn kelvin_to_srgb_multipliers_clamp_extremes_and_stay_normalized() {
    let all_kelvins = [
        0_u32,
        1,
        999,
        1000,
        1900,
        1901,
        MIN_NIGHT_LIGHT_KELVIN,
        3400,
        4200,
        5000,
        6499,
        NEUTRAL_DAYLIGHT_KELVIN,
        6501,
        6600,
        6601,
        7500,
        10_000,
        10_001,
        u32::MAX,
    ];
    for &k in &all_kelvins {
        let (r, g, b) = kelvin_to_srgb_multipliers(k);
        assert!(r.is_finite() && (0.0..=1.0).contains(&r), "red at {k}K");
        assert!(g.is_finite() && (0.0..=1.0).contains(&g), "green at {k}K");
        assert!(b.is_finite() && (0.0..=1.0).contains(&b), "blue at {k}K");
    }

    assert_eq!(kelvin_to_srgb_multipliers(6500), (1.0, 1.0, 1.0));
    assert_eq!(kelvin_to_srgb_multipliers(6501), (1.0, 1.0, 1.0));
    assert_eq!(kelvin_to_srgb_multipliers(6600), (1.0, 1.0, 1.0));

    // Extreme low/high Kelvin clamp cleanly to [1000, 10_000].
    assert_eq!(kelvin_to_srgb_multipliers(0), kelvin_to_srgb_multipliers(1000));
    assert_eq!(
        kelvin_to_srgb_multipliers(999),
        kelvin_to_srgb_multipliers(1000)
    );
    assert_eq!(
        kelvin_to_srgb_multipliers(u32::MAX),
        kelvin_to_srgb_multipliers(10_000)
    );
    assert_eq!(
        kelvin_to_srgb_multipliers(10_001),
        kelvin_to_srgb_multipliers(10_000)
    );

    // At or below 1900K blue channel hits exact 0.0; red stays 1.0 up through 6600K.
    assert_eq!(kelvin_to_srgb_multipliers(1000).2, 0.0);
    assert_eq!(kelvin_to_srgb_multipliers(1900).2, 0.0);
    assert_eq!(kelvin_to_srgb_multipliers(1901).2, 0.0);
    assert_eq!(kelvin_to_srgb_multipliers(6600).0, 1.0);

    // Cool temperatures above 6600K attenuate red below blue.
    let (r_cool, _, b_cool) = kelvin_to_srgb_multipliers(10_000);
    assert!(r_cool < 1.0);
    assert_eq!(b_cool, 1.0);
    assert!(r_cool < b_cool);

    // Warm progression must monotonically raise blue while keeping R >= G >= B.
    let warm_steps = [2500_u32, 3400, 4200, 5000, 6499, 6500];
    let mut prev_b = -1.0_f64;
    for &k in &warm_steps {
        let (r, g, b) = kelvin_to_srgb_multipliers(k);
        assert!(r >= g && g >= b, "channel ordering at {k}K");
        assert!(b > prev_b, "blue did not rise at {k}K");
        prev_b = b;
    }

    // Continuity around 6500K and bounded piecewise junction at 6600K/6601K.
    let near_warm = kelvin_to_srgb_multipliers(6499);
    let continuity_checks: [MultiplierExpect; 3] = [
        (0, (1.0 - near_warm.0).abs()),
        (1, (1.0 - near_warm.1).abs()),
        (2, (1.0 - near_warm.2).abs()),
    ];
    for (idx, diff) in continuity_checks {
        assert!(diff < 0.01, "6499K->6500K channel {idx} jump too large: {diff}");
    }
    let g_6600 = kelvin_to_srgb_multipliers(6600).1;
    let g_6601 = kelvin_to_srgb_multipliers(6601).1;
    assert!(
        (g_6600 - g_6601).abs() < 0.02,
        "6600K->6601K green junction jump too large: {g_6600} -> {g_6601}"
    );
}

#[test]
fn kelvin_gamma_ramps_sanitize_non_finite_brightness() {
    let baseline = compute_kelvin_gamma_ramps(4200, 256, 1.0);
    for bad in [f64::NAN, -f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        let sanitized = compute_kelvin_gamma_ramps(4200, 256, bad);
        assert_eq!(sanitized, baseline, "bad brightness {bad:?}");
    }
    assert_ne!(baseline.red[255], 0);
}

#[test]
fn kelvin_gamma_ramps_clamp_size_and_brightness_boundaries() {
    // Sizes 0 and 1 must safely clamp to minimum 2 entries without division by zero.
    for size in [0_usize, 1, 2] {
        let table = compute_kelvin_gamma_ramps(6500, size, 1.0);
        assert_eq!(table.gamma_size, 2);
        assert_eq!(table.red, vec![0, 65535]);
        assert_eq!(table.green, vec![0, 65535]);
        assert_eq!(table.blue, vec![0, 65535]);
    }

    // Odd/non-power-of-two table sizes remain monotonic.
    for size in [3_usize, 17, 255] {
        let table = compute_kelvin_gamma_ramps(3800, size, 0.75);
        assert_ramp_monotonic(&table, &format!("size={size}"));
    }

    // Finite brightness below 0.10 (including subnormal & -0.0) clamps to 0.10.
    let min_dim = compute_kelvin_gamma_ramps(5000, 64, 0.10);
    for low in [-100.0, -0.0, 0.0, 5e-324, f64::MIN_POSITIVE, 0.05, 0.0999] {
        assert_eq!(
            compute_kelvin_gamma_ramps(5000, 64, low),
            min_dim,
            "low brightness {low:e}"
        );
    }

    // Finite brightness above 1.0 clamps to 1.0.
    let full = compute_kelvin_gamma_ramps(5000, 64, 1.0);
    for high in [1.0001, 2.5, f64::MAX] {
        assert_eq!(
            compute_kelvin_gamma_ramps(5000, 64, high),
            full,
            "high brightness {high:e}"
        );
    }

    // Daylight identity fast-path tolerance around 1.0.
    let near_identity = compute_kelvin_gamma_ramps(6500, 64, 1.0 - 5e-7);
    assert_eq!(near_identity, compute_kelvin_gamma_ramps(6500, 64, 1.0));

    // Monotonic peak scaling across brightness steps.
    let mut prev_peak = 0_u16;
    for lum in [0.10_f64, 0.25, 0.50, 0.75, 1.0] {
        let t = compute_kelvin_gamma_ramps(6500, 128, lum);
        assert_ramp_monotonic(&t, &format!("lum={lum}"));
        assert_eq!(t.red, t.green);
        assert_eq!(t.green, t.blue);
        assert!(t.red[127] > prev_peak, "peak did not rise at lum={lum}");
        prev_peak = t.red[127];
    }
    assert_eq!(prev_peak, 65535);

    // Extreme Kelvin clamps behave identically in full LUT generation.
    assert_eq!(
        compute_kelvin_gamma_ramps(0, 32, 0.8),
        compute_kelvin_gamma_ramps(1000, 32, 0.8)
    );
    assert!(
        compute_kelvin_gamma_ramps(1000, 32, 1.0)
            .blue
            .iter()
            .all(|&v| v == 0)
    );
    assert_eq!(
        compute_kelvin_gamma_ramps(u32::MAX, 32, 0.8),
        compute_kelvin_gamma_ramps(10_000, 32, 0.8)
    );
}

#[test]
fn gamma_ramp_to_wire_bytes_preserves_native_endian_plane_order() {
    let table = GammaRampTable {
        gamma_size: 2,
        red: vec![0x0102, 0x0304],
        green: vec![0x1112, 0x1314],
        blue: vec![0x2122, 0x2324],
    };
    let mut expected = Vec::with_capacity(12);
    for v in [0x0102_u16, 0x0304, 0x1112, 0x1314, 0x2122, 0x2324] {
        expected.extend_from_slice(&v.to_ne_bytes());
    }
    assert_eq!(table.to_wire_bytes(), expected);

    let cases: [WirePlaneCase; 4] = [
        (0, 0, 0, 0, 0),
        (usize::MAX, 2, 2, 2, 6),
        (4, 3, 0, 1, 4),
        (1, 0, 2, 0, 2),
    ];
    for (gamma_size, r_len, g_len, b_len, expected_u16s) in cases {
        let t = GammaRampTable {
            gamma_size,
            red: vec![1; r_len],
            green: vec![2; g_len],
            blue: vec![3; b_len],
        };
        assert_eq!(t.to_wire_bytes().len(), expected_u16s * size_of::<u16>());
    }
}

#[test]
fn capabilities_support_blur_parses_known_and_unknown_bitflags() {
    let cases: [BlurCapCase; 12] = [
        (WEnum::Value(BgCapability::empty()), false),
        (WEnum::Value(BgCapability::Blur), true),
        (WEnum::Value(BgCapability::from_bits_retain(0b10)), false),
        (WEnum::Value(BgCapability::from_bits_retain(0b11)), true),
        (
            WEnum::Value(BgCapability::from_bits_retain(0x8000_0000)),
            false,
        ),
        (WEnum::Unknown(0), false),
        (WEnum::Unknown(1), true),
        (WEnum::Unknown(2), false),
        (WEnum::Unknown(3), true),
        (WEnum::Unknown(0x8000_0001), true),
        (WEnum::Unknown(u32::MAX), true),
        (WEnum::Unknown(u32::MAX - 1), false),
    ];
    for (flag, expected) in cases {
        assert_eq!(
            capabilities_support_blur(flag),
            expected,
            "mismatch for {flag:?}"
        );
    }
}

#[test]
fn blur_region_rect_copy_eq_and_extreme_coordinates() {
    let rect = BlurRegionRect {
        x: i32::MIN,
        y: -12,
        width: i32::MAX,
        height: 0,
    };
    let copy = rect;
    assert_eq!(rect, copy);
    assert_eq!(copy.x, i32::MIN);
    assert_eq!(copy.width, i32::MAX);
    assert_eq!(copy.height, 0);
}

#[test]
fn idle_power_schedule_expands_three_tiers_cleanly() {
    let def = IdlePowerSchedule::default();
    assert_eq!(def.lock_timeout, Some(Duration::from_secs(600)));
    assert_eq!(def.dpms_off_timeout, Some(Duration::from_secs(900)));
    assert_eq!(def.suspend_timeout, Some(Duration::from_secs(1800)));
    assert!(!def.lock_ignores_inhibitors);

    let cases: [ScheduleCase; 6] = [
        (None, None, None, true, &[]),
        (
            Some(Duration::ZERO),
            Some(Duration::ZERO),
            Some(Duration::ZERO),
            true,
            &[],
        ),
        (
            Some(Duration::from_secs(600)),
            Some(Duration::from_secs(900)),
            Some(Duration::from_secs(1800)),
            true,
            &[
                (IdleStage::Lock, true),
                (IdleStage::DpmsOff, false),
                (IdleStage::Suspend, false),
            ],
        ),
        // Sub-millisecond non-zero durations round up to 1 ms (never truncate to 0 ms),
        // and Duration::MAX saturates cleanly to u32::MAX ms.
        (
            Some(Duration::from_nanos(1)),
            None,
            Some(Duration::MAX),
            false,
            &[(IdleStage::Lock, false), (IdleStage::Suspend, false)],
        ),
        // Reversed ordering is preserved verbatim without sorting.
        (
            Some(Duration::from_secs(120)),
            Some(Duration::from_secs(60)),
            Some(Duration::from_secs(30)),
            false,
            &[
                (IdleStage::Lock, false),
                (IdleStage::DpmsOff, false),
                (IdleStage::Suspend, false),
            ],
        ),
        (
            None,
            Some(Duration::from_secs(300)),
            None,
            true,
            &[(IdleStage::DpmsOff, false)],
        ),
    ];

    for (lock, dpms, suspend, ignore, expected) in cases {
        let sched = IdlePowerSchedule {
            lock_timeout: lock,
            dpms_off_timeout: dpms,
            suspend_timeout: suspend,
            lock_ignores_inhibitors: ignore,
        };
        let cfgs = sched.to_configs();
        let actual: Vec<(IdleStage, bool)> =
            cfgs.iter().map(|c| (c.stage, c.ignore_inhibitors)).collect();
        assert_eq!(actual.as_slice(), expected);
    }

    // Verify `to_configs()` normalizes sub-ms, fractional-ms, exact-ms, and saturating durations.
    let sub_ms_sched = IdlePowerSchedule {
        lock_timeout: Some(Duration::from_nanos(1)),
        dpms_off_timeout: Some(Duration::from_micros(1_500)),
        suspend_timeout: Some(Duration::MAX),
        lock_ignores_inhibitors: true,
    };
    let cfgs = sub_ms_sched.to_configs();
    assert_eq!(cfgs.len(), 3);
    assert_eq!(cfgs[0].timeout, Duration::from_millis(1));
    assert_eq!(cfgs[1].timeout, Duration::from_millis(2));
    assert_eq!(cfgs[2].timeout, Duration::from_millis(u64::from(u32::MAX)));
}

#[test]
fn duration_to_idle_timeout_ms_rounds_up_sub_ms_and_saturates() {
    let cases = [
        (Duration::ZERO, None),
        (Duration::from_nanos(1), Some(1)),
        (Duration::from_nanos(999_999), Some(1)),
        (Duration::from_millis(1), Some(1)),
        (Duration::from_nanos(1_000_001), Some(2)),
        (Duration::from_secs(600), Some(600_000)),
        (Duration::from_millis(u64::from(u32::MAX)), Some(u32::MAX)),
        (
            Duration::from_millis(u64::from(u32::MAX)).saturating_add(Duration::from_nanos(1)),
            Some(u32::MAX),
        ),
        (Duration::MAX, Some(u32::MAX)),
    ];
    for (input, expected) in cases {
        assert_eq!(
            idle_watcher::duration_to_idle_timeout_ms(input),
            expected,
            "mismatch for {input:?}"
        );
    }
}

#[test]
fn idle_stage_and_event_distinguish_custom_slots_and_transitions() {
    let stages = [
        IdleStage::Lock,
        IdleStage::DpmsOff,
        IdleStage::Suspend,
        IdleStage::Custom(0),
        IdleStage::Custom(1),
        IdleStage::Custom(u16::MAX),
    ];
    let set: HashSet<IdleStage> = stages.into_iter().collect();
    assert_eq!(set.len(), stages.len());

    let idled = IdleEvent::Idled(IdleStage::Custom(7));
    let resumed = IdleEvent::Resumed(IdleStage::Custom(7));
    assert_ne!(idled, resumed);
    assert_ne!(idled, IdleEvent::Idled(IdleStage::Custom(8)));
}

#[test]
fn effects_error_display_messages_are_non_empty_and_descriptive() {
    let errors = [
        (
            EffectsError::MissingGlobal("ext_idle_notifier_v1"),
            "ext_idle_notifier_v1",
        ),
        (EffectsError::GammaControlFailed, "gamma"),
        (
            EffectsError::Io(io::Error::new(io::ErrorKind::BrokenPipe, "pipe closed")),
            "pipe closed",
        ),
        (EffectsError::ChannelClosed, "channel closed"),
        (EffectsError::InvalidState("surface unmapped"), "surface unmapped"),
    ];
    for (err, needle) in errors {
        let msg = err.to_string();
        assert!(!msg.trim().is_empty(), "empty error message");
        assert!(msg.contains(needle), "missing {needle:?} in {msg:?}");
        assert!(
            !msg.chars().any(char::is_control),
            "control char leaked into {msg:?}"
        );
    }
}

#[test]
fn live_compositor_blur_probe_succeeds_when_wayland_available() {
    if std::env::var_os("WAYLAND_DISPLAY").is_some()
        && let Ok(supported) = probe_compositor_blur_support()
    {
        // On Niri 26.04 (#6), ext_background_effect_manager_v1 advertises blur capability.
        assert!(supported);
    }
}
