//! Pure CPU unit tests for `gpu_pipeline::init_and_drop` validation and state guards.
//!
//! # Responsibilities
//! - Tests wallpaper dimension/buffer validation, edge luma permille quantization, and async PBO
//!   readback pending guards without requiring an EGL/GLES context.
//!
//! # Non-Responsibilities
//! - Does NOT create GL contexts or exercise shader compilation (covered by nested smoke tests).

use super::super::PBO_SLOTS;
use super::wallpaper_state::{
    edge_luma_p95_to_permille, pbo_readback_is_pending, validate_wallpaper_dims,
};

#[test]
fn validate_wallpaper_dims_accepts_exact_and_oversized_rgba_buffers() {
    assert_eq!(validate_wallpaper_dims(1, 1, 4), Ok((1, 1)));
    assert_eq!(
        validate_wallpaper_dims(1920, 1080, 1920 * 1080 * 4),
        Ok((1920, 1080))
    );
    assert_eq!(validate_wallpaper_dims(4, 2, 4 * 2 * 4 + 16), Ok((4, 2)));
}

#[test]
fn validate_wallpaper_dims_rejects_zero_and_short_buffers() {
    assert!(validate_wallpaper_dims(0, 10, 0).is_err());
    assert!(validate_wallpaper_dims(10, 0, 0).is_err());
    assert!(validate_wallpaper_dims(2, 2, 15).is_err());
}

#[test]
fn validate_wallpaper_dims_rejects_i32_and_byte_len_overflow() {
    assert!(validate_wallpaper_dims(u32::MAX, 1, usize::MAX).is_err());
    assert!(validate_wallpaper_dims(1, u32::MAX, usize::MAX).is_err());
    assert!(validate_wallpaper_dims((i32::MAX as u32) + 1, 1, 0).is_err());
    assert!(validate_wallpaper_dims(i32::MAX as u32, i32::MAX as u32, 0).is_err());
}

#[test]
fn edge_luma_p95_to_permille_clamps_and_rounds() {
    assert_eq!(
        edge_luma_p95_to_permille([-0.25, 0.0, 0.1234, 1.5]),
        [0, 0, 123, 1000]
    );
    assert_eq!(
        edge_luma_p95_to_permille([0.1236, 0.5, 0.9994, 0.9996]),
        [124, 500, 999, 1000]
    );
    assert_eq!(
        edge_luma_p95_to_permille([f32::NAN, f32::INFINITY, f32::NEG_INFINITY, 0.5]),
        [0, 0, 0, 500]
    );
}

#[test]
fn pbo_readback_is_pending_guards_dirty_blur_idle_spin() {
    let none = [false; PBO_SLOTS];
    let mut one = [false; PBO_SLOTS];
    one[0] = true;

    assert!(!pbo_readback_is_pending(&none, false, false));
    assert!(!pbo_readback_is_pending(&none, false, true));
    // Must stay false while blur pyramid is dirty so idle loops do not spin at 250 Hz.
    assert!(!pbo_readback_is_pending(&none, true, true));
    assert!(pbo_readback_is_pending(&none, true, false));
    // Any in-flight fence always remains pending regardless of `blur_dirty`.
    assert!(pbo_readback_is_pending(&one, false, true));
    assert!(pbo_readback_is_pending(&one, false, false));
}
