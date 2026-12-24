//! Unit tests for `overlay::pointer_kbd` non-finite coordinate and callout radius guards.

use super::{clamp_text_box_origin, compute_callout_radius};

#[test]
fn clamp_text_box_origin_handles_non_finite_and_tiny_viewports() {
    assert_eq!(clamp_text_box_origin(f64::NAN, f64::INFINITY, 1920.0, 1080.0), (12, 12));
    assert_eq!(clamp_text_box_origin(5000.0, 5000.0, 100.0, 40.0), (12, 12));
    assert_eq!(clamp_text_box_origin(500.0, 400.0, 1920.0, 1080.0), (500, 400));
}

#[test]
fn callout_radius_guards_non_finite_stroke_width_and_bounds() {
    assert!((compute_callout_radius(f64::NAN) - 15.6).abs() < 1e-6);
    assert!((compute_callout_radius(f64::NEG_INFINITY) - 15.6).abs() < 1e-6);
    assert_eq!(compute_callout_radius(0.0), 13.0);
    assert_eq!(compute_callout_radius(100.0), 24.0);
}
