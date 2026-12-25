//! Pure unit tests for `scene_engine_card` finite clamping, snapping, and layer mapping helpers.
//!
//! - **What this file owns**: Verifying edge cases (`NaN`, `±inf`, out-of-range bounds, rounding)
//!   without requiring a GTK display server or live daemon IPC socket.

use super::persistence::{
    SPEED_DEFAULT, SPEED_MAX, SPEED_MIN, clamp_audio_volume, clamp_playback_speed,
    layer_name_from_bottom, snap_playback_speed,
};

#[test]
fn playback_speed_clamps_and_snaps_finite_values() {
    assert_eq!(clamp_playback_speed(f64::NAN), SPEED_DEFAULT);
    assert_eq!(clamp_playback_speed(f64::INFINITY), SPEED_DEFAULT);
    assert_eq!(clamp_playback_speed(f64::NEG_INFINITY), SPEED_DEFAULT);
    assert_eq!(clamp_playback_speed(0.05), SPEED_MIN);
    assert_eq!(clamp_playback_speed(9.5), SPEED_MAX);
    assert_eq!(clamp_playback_speed(1.25), 1.25);

    assert_eq!(snap_playback_speed(f64::NAN), SPEED_DEFAULT);
    assert_eq!(snap_playback_speed(1.22), 1.2);
    assert_eq!(snap_playback_speed(1.23), 1.25);
    assert_eq!(snap_playback_speed(5.0), SPEED_MAX);
}

#[test]
fn audio_volume_clamps_and_rejects_non_finite_values() {
    assert_eq!(clamp_audio_volume(f64::NAN), 0);
    assert_eq!(clamp_audio_volume(f64::INFINITY), 0);
    assert_eq!(clamp_audio_volume(f64::NEG_INFINITY), 0);
    assert_eq!(clamp_audio_volume(-12.4), 0);
    assert_eq!(clamp_audio_volume(142.8), 100);
    assert_eq!(clamp_audio_volume(47.6), 48);
}

#[test]
fn layer_name_maps_bottom_toggle_to_expected_strings() {
    assert_eq!(layer_name_from_bottom(true), "bottom");
    assert_eq!(layer_name_from_bottom(false), "background");
}
