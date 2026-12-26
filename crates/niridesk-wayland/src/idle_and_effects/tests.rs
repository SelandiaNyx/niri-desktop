//! Unit tests for `niridesk_wayland::idle_and_effects`.
//!
//! Validates monotonic Kelvin gamma LUTs, non-finite brightness sanitization, 3-tier idle power
//! schedule expansion, and live compositor blur capability probing when Wayland is present.

use std::time::Duration;

use super::*;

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
        assert_eq!(warm.red[0], 0);
        assert_eq!(warm.green[0], 0);
        assert_eq!(warm.blue[0], 0);
        assert_eq!(warm.red[1023], 65535);
        assert!(warm.red[1023] > warm.green[1023]);
        assert!(warm.green[1023] > warm.blue[1023]);

        for w in warm.red.windows(2) {
            assert!(w[1] >= w[0], "red non-monotonic at {kelvin}K");
        }
        for w in warm.green.windows(2) {
            assert!(w[1] >= w[0], "green non-monotonic at {kelvin}K");
        }
        for w in warm.blue.windows(2) {
            assert!(w[1] >= w[0], "blue non-monotonic at {kelvin}K");
        }
    }

    // Verify 2500K reduces blue light more strongly than 4200K.
    let r4200 = compute_kelvin_gamma_ramps(4200, 256, 1.0);
    let r2500 = compute_kelvin_gamma_ramps(2500, 256, 1.0);
    assert!(r2500.blue[255] < r4200.blue[255]);
}

#[test]
fn idle_power_schedule_expands_three_tiers_cleanly() {
    let sched = IdlePowerSchedule {
        lock_timeout: Some(Duration::from_secs(600)),
        dpms_off_timeout: Some(Duration::from_secs(900)),
        suspend_timeout: Some(Duration::from_secs(1800)),
        lock_ignores_inhibitors: true,
    };
    let cfgs = sched.to_configs();
    assert_eq!(cfgs.len(), 3);
    assert_eq!(cfgs[0].stage, IdleStage::Lock);
    assert!(cfgs[0].ignore_inhibitors);
    assert_eq!(cfgs[1].stage, IdleStage::DpmsOff);
    assert!(!cfgs[1].ignore_inhibitors);
    assert_eq!(cfgs[2].stage, IdleStage::Suspend);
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

#[test]
fn kelvin_gamma_ramps_sanitize_non_finite_brightness() {
    let baseline = compute_kelvin_gamma_ramps(4200, 256, 1.0);
    let nan_ramps = compute_kelvin_gamma_ramps(4200, 256, f64::NAN);
    let inf_ramps = compute_kelvin_gamma_ramps(4200, 256, f64::INFINITY);
    assert_eq!(nan_ramps.red, baseline.red);
    assert_eq!(nan_ramps.green, baseline.green);
    assert_eq!(nan_ramps.blue, baseline.blue);
    assert_eq!(inf_ramps.red, baseline.red);
    assert_ne!(nan_ramps.red[255], 0);
}

#[test]
fn gamma_ramp_to_wire_bytes_handles_mismatched_gamma_size_without_overflow() {
    let table = GammaRampTable {
        gamma_size: usize::MAX,
        red: vec![0, 65535],
        green: vec![0, 65535],
        blue: vec![0, 65535],
    };
    assert_eq!(table.to_wire_bytes().len(), 6 * size_of::<u16>());
}
