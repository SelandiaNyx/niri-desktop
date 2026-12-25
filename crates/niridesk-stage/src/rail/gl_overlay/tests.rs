//! Unit tests for `rail::gl_overlay` validation, sanitization, premultiplication, and LRU caps.
//!
//! # Responsibilities
//! - Verifies atlas upload rect overflow/bounds rejection and icon buffer validation.
//! - Verifies non-finite float rejection, viewport clamping, and bounded icon LRU eviction.
//!
//! # Non-Responsibilities
//! - Does NOT create EGL/GLES contexts (runs purely headless under `cargo test`).

use std::collections::HashMap;

use niridesk_ipc::stage::{MAX_STAGE_ICON_PIXELS, MAX_STAGE_TRAY_ICON_PX};

use crate::ffi::text_atlas::{ATLAS_HEIGHT, ATLAS_WIDTH};
use crate::rail::MAX_ICON_CACHE_SLOTS;

use super::IconGpuSlot;
use super::validate::{
    MAX_OVERLAY_VIEWPORT_DIM, checked_atlas_alloc_bytes, checked_viewport_dims,
    is_valid_atlas_upload_rect, is_valid_icon_rgba_buffer, premultiply_rgba8, sanitize_alpha,
    sanitize_fill_rect, sanitize_meter_fraction, sanitize_resolution, sanitize_scale_factor,
    sanitize_uv_rect, select_lru_eviction_hash,
};

#[test]
fn atlas_upload_rect_rejects_overflow_and_short_buffers() {
    assert!(is_valid_atlas_upload_rect(0, 0, 8, 4, 8 * 4 * 4));
    assert!(is_valid_atlas_upload_rect(
        ATLAS_WIDTH - 4,
        ATLAS_HEIGHT - 2,
        4,
        2,
        4 * 2 * 4
    ));
    assert!(!is_valid_atlas_upload_rect(0, 0, 0, 4, 16));
    assert!(!is_valid_atlas_upload_rect(0, 0, 4, 0, 16));
    assert!(!is_valid_atlas_upload_rect(u32::MAX, 0, 2, 1, 16));
    assert!(!is_valid_atlas_upload_rect(0, u32::MAX, 1, 2, 16));
    assert!(!is_valid_atlas_upload_rect(ATLAS_WIDTH, 0, 1, 1, 4));
    assert!(!is_valid_atlas_upload_rect(0, 0, 4, 4, 4 * 4 * 4 - 1));
}

#[test]
fn icon_rgba_buffer_rejects_zero_or_truncated_slices() {
    assert!(is_valid_icon_rgba_buffer(1, 1, 4));
    assert!(is_valid_icon_rgba_buffer(32, 32, 32 * 32 * 4));
    assert!(!is_valid_icon_rgba_buffer(0, 16, 0));
    assert!(!is_valid_icon_rgba_buffer(16, 0, 0));
    assert!(!is_valid_icon_rgba_buffer(16, 16, 16 * 16 * 4 - 1));
}

#[test]
fn float_and_rect_sanitizers_reject_non_finite_and_clamp_bounds() {
    // Fill rect rejects NaN/Inf/zero/transparent and clamps radius + RGBA channels.
    assert!(sanitize_fill_rect(f32::NAN, 0.0, 10.0, 10.0, 2.0, [1.0; 4]).is_none());
    assert!(sanitize_fill_rect(0.0, f32::INFINITY, 10.0, 10.0, 2.0, [1.0; 4]).is_none());
    assert!(sanitize_fill_rect(0.0, 0.0, 0.0, 10.0, 2.0, [1.0; 4]).is_none());
    assert!(sanitize_fill_rect(0.0, 0.0, 10.0, 10.0, f32::NAN, [1.0; 4]).is_none());
    assert!(sanitize_fill_rect(0.0, 0.0, 10.0, 10.0, 2.0, [1.0, 1.0, 1.0, 0.001]).is_none());
    assert!(sanitize_fill_rect(0.0, 0.0, 10.0, 10.0, 2.0, [f32::NAN, 0.0, 0.0, 1.0]).is_none());
    assert_eq!(
        sanitize_fill_rect(1.0, 2.0, 10.0, 6.0, 99.0, [-0.5, 0.5, 1.8, 1.2]),
        Some(([1.0, 2.0, 10.0, 6.0], 3.0, [0.0, 0.5, 1.0, 1.0]))
    );

    // UV sanitizer rejects non-finite or degenerate/inverted quads.
    assert!(sanitize_uv_rect(f32::NAN, 0.0, 1.0, 1.0).is_none());
    assert!(sanitize_uv_rect(0.5, 0.0, 0.5, 1.0).is_none());
    assert!(sanitize_uv_rect(0.8, 0.0, 0.2, 1.0).is_none());
    assert_eq!(
        sanitize_uv_rect(-0.2, 0.1, 1.5, 0.9),
        Some([0.0, 0.1, 1.0, 0.9])
    );

    // Scalar sanitizers clamp safely and collapse NaN/Inf.
    assert_eq!(sanitize_alpha(f32::NAN), 0.0);
    assert_eq!(sanitize_alpha(1.4), 1.0);
    assert_eq!(sanitize_meter_fraction(f32::NEG_INFINITY), 0.0);
    assert_eq!(sanitize_meter_fraction(1.8), 1.0);
    assert_eq!(sanitize_scale_factor(0), 0.5);
    assert_eq!(sanitize_scale_factor(9999), 4.0);
    assert_eq!(sanitize_resolution(0, 0), (1.0, 1.0));
    assert_eq!(checked_viewport_dims(0, 100), None);
    assert_eq!(checked_viewport_dims(100, -1), None);
    assert_eq!(
        checked_viewport_dims(i32::MAX, 48),
        Some((MAX_OVERLAY_VIEWPORT_DIM, 48))
    );
}

#[test]
fn icon_bounds_and_lru_eviction_enforce_slot_and_pixel_caps() {
    // Atlas byte size check matches 512x512 RGBA8.
    assert_eq!(
        checked_atlas_alloc_bytes(),
        Some((ATLAS_WIDTH as usize) * (ATLAS_HEIGHT as usize) * 4)
    );

    // Enforce MAX_STAGE_TRAY_ICON_PX and MAX_STAGE_ICON_PIXELS caps.
    let over_side = MAX_STAGE_TRAY_ICON_PX + 1;
    assert!(!is_valid_icon_rgba_buffer(
        over_side,
        1,
        usize::from(over_side) * 4
    ));
    let over_area_side = MAX_STAGE_TRAY_ICON_PX;
    assert!(
        usize::from(over_area_side) * usize::from(over_area_side) > MAX_STAGE_ICON_PIXELS
    );
    assert!(!is_valid_icon_rgba_buffer(
        over_area_side,
        over_area_side,
        usize::from(over_area_side) * usize::from(over_area_side) * 4
    ));

    // Straight -> premultiplied RGBA8 rounding.
    let mut px = [255_u8, 128, 0, 128, 200, 100, 50, 0];
    premultiply_rgba8(&mut px);
    assert_eq!(px, [128, 64, 0, 128, 0, 0, 0, 0]);

    // LRU eviction returns None below cap and picks oldest (tie-broken by hash) at cap.
    let mut slots = HashMap::new();
    for i in 0..MAX_ICON_CACHE_SLOTS {
        slots.insert(
            (i + 1) as u64,
            IconGpuSlot {
                tex: (i + 1) as u32,
                last_used: (i + 10) as u64,
            },
        );
    }
    assert_eq!(select_lru_eviction_hash(&slots, MAX_ICON_CACHE_SLOTS + 1), None);
    assert_eq!(select_lru_eviction_hash(&slots, MAX_ICON_CACHE_SLOTS), Some(1));
    slots.insert(
        99,
        IconGpuSlot {
            tex: 99,
            last_used: 5,
        },
    );
    assert_eq!(select_lru_eviction_hash(&slots, MAX_ICON_CACHE_SLOTS), Some(99));
}
