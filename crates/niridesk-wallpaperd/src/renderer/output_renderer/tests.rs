//! Unit tests for `output_renderer` dimension guards and finite-float sanitization helpers.
//!
//! Runs purely on CPU without requiring an active Wayland display or EGL/GLES context.

use super::validation::{
    checked_sample_rgba_len, clamp_viewport_size, is_valid_rgba_image, sanitize_fade_mix,
    sanitize_rgb, sanitize_uv_rect,
};

#[test]
fn validates_rgba_upload_dimensions_and_byte_length() {
    assert!(is_valid_rgba_image(1, 1, 4));
    assert!(is_valid_rgba_image(3840, 2160, 3840 * 2160 * 4));
    assert!(!is_valid_rgba_image(0, 10, 0));
    assert!(!is_valid_rgba_image(10, 0, 0));
    assert!(!is_valid_rgba_image(16_385, 1, 16_385 * 4));
    assert!(!is_valid_rgba_image(16_384, 16_384, 16_384 * 16_384 * 4));
    assert!(!is_valid_rgba_image(2, 2, 15));
}

#[test]
fn validates_sample_readback_dimensions() {
    assert_eq!(checked_sample_rgba_len(64, 36), Some(64 * 36 * 4));
    assert_eq!(checked_sample_rgba_len(1024, 1024), Some(1024 * 1024 * 4));
    assert_eq!(checked_sample_rgba_len(0, 36), None);
    assert_eq!(checked_sample_rgba_len(64, -1), None);
    assert_eq!(checked_sample_rgba_len(1025, 36), None);
}

#[test]
fn clamps_viewport_dimensions_preventing_zero_and_overflow() {
    assert_eq!(clamp_viewport_size(0, 0), (1, 1));
    assert_eq!(clamp_viewport_size(-64, 1080), (1, 1080));
    assert_eq!(clamp_viewport_size(3840, 2160), (3840, 2160));
    assert_eq!(clamp_viewport_size(i32::MAX, 16_385), (16_384, 16_384));
}

#[test]
fn sanitizes_non_finite_fade_rgb_and_uv_rect() {
    assert_eq!(sanitize_fade_mix(f32::NAN), 1.0);
    assert_eq!(sanitize_fade_mix(f32::INFINITY), 1.0);
    assert_eq!(sanitize_fade_mix(f32::NEG_INFINITY), 0.0);
    assert_eq!(sanitize_fade_mix(-0.5), 0.0);
    assert_eq!(sanitize_fade_mix(0.42), 0.42);
    assert_eq!(sanitize_fade_mix(1.5), 1.0);

    assert_eq!(
        sanitize_rgb((f32::NAN, -0.2, 2.5)),
        (0.0, 0.0, 1.0)
    );
    assert_eq!(
        sanitize_rgb((0.25, f32::INFINITY, 0.75)),
        (0.25, 0.0, 0.75)
    );

    assert_eq!(
        sanitize_uv_rect([f32::NAN, -250.0, 0.0, f32::INFINITY]),
        [0.0, -100.0, 1.0, 1.0]
    );
    assert_eq!(
        sanitize_uv_rect([f32::INFINITY, 250.0, -2.0, 1e-12]),
        [0.0, 100.0, 1.0, 1e-6]
    );
    assert_eq!(
        sanitize_uv_rect([-0.1, 0.25, 1.2, 0.8]),
        [-0.1, 0.25, 1.2, 0.8]
    );
}
