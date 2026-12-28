//! Unit tests for `rail::gl_overlay` validation, sanitization, premultiplication, and LRU caps.
//!
//! # Responsibilities
//! - Verifies compile-time atlas, viewport, icon, and cache-slot invariants.
//! - Verifies atlas upload rect overflow/bounds rejection and HiDPI icon RGBA8 buffer caps.
//! - Verifies non-finite float rejection, viewport/resolution/scale/UV/fill-rect sanitization,
//!   straight-to-premultiplied RGBA8 rounding, and deterministic LRU eviction ordering.
//!
//! # Non-Responsibilities
//! - Does NOT create EGL/GLES contexts or touch any display/filesystem/env state (pure headless).

use std::collections::HashMap;
use std::mem::size_of;

use niridesk_protocol::stage::{MAX_STAGE_ICON_PIXELS, MAX_STAGE_TRAY_ICON_PX};

use crate::ffi::text_atlas::{ATLAS_HEIGHT, ATLAS_WIDTH};
use crate::rail::MAX_ICON_CACHE_SLOTS;

use super::IconGpuSlot;
use super::validate::{
    MAX_OVERLAY_VIEWPORT_DIM, checked_atlas_alloc_bytes, checked_viewport_dims,
    is_valid_atlas_upload_rect, is_valid_icon_rgba_buffer, premultiply_rgba8, sanitize_alpha,
    sanitize_fill_rect, sanitize_meter_fraction, sanitize_resolution, sanitize_scale_factor,
    sanitize_uv_rect, select_lru_eviction_hash,
};

type RgbaF = [f32; 4];
type RectF = [f32; 4];
type AtlasCase = (u32, u32, u32, u32, usize, bool);
type IconBufCase = (u16, u16, usize, bool);
type SlotMap = HashMap<u64, IconGpuSlot>;

const MIN_VISIBLE_ALPHA: f32 = 0.001;
const QUIET_NAN_PAYLOAD: u32 = 0x7fc0_0001;
const NON_FINITE_FLOATS: [f32; 4] = [
    f32::NAN,
    f32::INFINITY,
    f32::NEG_INFINITY,
    f32::from_bits(QUIET_NAN_PAYLOAD),
];

fn make_slot(tex: u32, last_used: u64) -> IconGpuSlot {
    IconGpuSlot { tex, last_used }
}

fn ref_premultiply_channel(c: u8, a: u8) -> u8 {
    ((u16::from(c) * u16::from(a) + 127) / 255) as u8
}

#[test]
fn const_overlay_geometry_and_cache_invariants() {
    const { assert!(ATLAS_WIDTH == 512 && ATLAS_HEIGHT == 512) };
    const { assert!(ATLAS_WIDTH.is_power_of_two() && ATLAS_HEIGHT.is_power_of_two()) };
    const { assert!(MAX_OVERLAY_VIEWPORT_DIM == 16_384 && MAX_OVERLAY_VIEWPORT_DIM > 0) };
    const { assert!(MAX_STAGE_TRAY_ICON_PX == 128 && MAX_STAGE_TRAY_ICON_PX > 0) };
    const { assert!(MAX_STAGE_ICON_PIXELS == 8_192 && MAX_STAGE_ICON_PIXELS > 0) };
    const {
        assert!(
            (MAX_STAGE_TRAY_ICON_PX as usize) * (MAX_STAGE_TRAY_ICON_PX as usize)
                > MAX_STAGE_ICON_PIXELS
        )
    };
    const { assert!(MAX_ICON_CACHE_SLOTS > 0 && MAX_ICON_CACHE_SLOTS <= 128) };
    const { assert!(size_of::<IconGpuSlot>() >= size_of::<u32>() + size_of::<u64>()) };

    assert_eq!(
        checked_atlas_alloc_bytes(),
        Some((ATLAS_WIDTH as usize) * (ATLAS_HEIGHT as usize) * 4)
    );
    assert_eq!(checked_atlas_alloc_bytes(), Some(1_048_576));
}

#[test]
fn atlas_upload_rect_matrix_guards_bounds_overflow_and_short_buffers() {
    let full_bytes = (ATLAS_WIDTH as usize) * (ATLAS_HEIGHT as usize) * 4;
    let cases: &[AtlasCase] = &[
        // Valid corners, sub-rects, full atlas, and over-provisioned buffers.
        (0, 0, 1, 1, 4, true),
        (0, 0, 8, 4, 8 * 4 * 4, true),
        (ATLAS_WIDTH - 1, ATLAS_HEIGHT - 1, 1, 1, 4, true),
        (ATLAS_WIDTH - 4, ATLAS_HEIGHT - 2, 4, 2, 4 * 2 * 4, true),
        (0, 0, ATLAS_WIDTH, ATLAS_HEIGHT, full_bytes, true),
        (10, 20, 4, 4, 4 * 4 * 4 + 1, true),
        (10, 20, 4, 4, usize::MAX, true),
        // Zero dimensions always rejected even with huge buffers.
        (0, 0, 0, 4, usize::MAX, false),
        (0, 0, 4, 0, usize::MAX, false),
        (0, 0, 0, 0, 0, false),
        (ATLAS_WIDTH, 0, 0, 1, 16, false),
        // Out-of-bounds edges.
        (ATLAS_WIDTH, 0, 1, 1, 4, false),
        (0, ATLAS_HEIGHT, 1, 1, 4, false),
        (ATLAS_WIDTH + 1, 0, 1, 1, 4, false),
        (0, ATLAS_HEIGHT + 1, 1, 1, 4, false),
        (ATLAS_WIDTH - 1, 0, 2, 1, 8, false),
        (0, ATLAS_HEIGHT - 1, 1, 2, 8, false),
        (0, 0, ATLAS_WIDTH + 1, 1, (ATLAS_WIDTH as usize + 1) * 4, false),
        (0, 0, 1, ATLAS_HEIGHT + 1, (ATLAS_HEIGHT as usize + 1) * 4, false),
        // Arithmetic overflow paths (`checked_add` and `checked_mul`).
        (u32::MAX, 0, 2, 1, usize::MAX, false),
        (0, u32::MAX, 1, 2, usize::MAX, false),
        (u32::MAX, u32::MAX, u32::MAX, u32::MAX, usize::MAX, false),
        (0, 0, u32::MAX, u32::MAX, usize::MAX, false),
        // Short / truncated RGBA8 slices.
        (0, 0, 1, 1, 0, false),
        (0, 0, 1, 1, 3, false),
        (0, 0, 4, 4, 4 * 4 * 4 - 1, false),
        (0, 0, ATLAS_WIDTH, ATLAS_HEIGHT, full_bytes - 1, false),
    ];

    for &(x, y, w, h, len, expected) in cases {
        assert_eq!(
            is_valid_atlas_upload_rect(x, y, w, h, len),
            expected,
            "atlas rect ({x}, {y}, {w}x{h}, len={len}) expected {expected}"
        );
    }
}

#[test]
fn icon_rgba_buffer_matrix_enforces_side_area_and_byte_caps() {
    let exact_area_bytes = MAX_STAGE_ICON_PIXELS * 4;
    let over_side = MAX_STAGE_TRAY_ICON_PX + 1;

    let cases: &[IconBufCase] = &[
        // Valid minimum, square, exact rectangular cap, and surplus buffer.
        (1, 1, 4, true),
        (1, 1, 5, true),
        (32, 32, 32 * 32 * 4, true),
        (90, 90, 90 * 90 * 4, true),
        (128, 64, exact_area_bytes, true),
        (64, 128, exact_area_bytes, true),
        (128, 64, exact_area_bytes + 4, true),
        // Zero dimensions.
        (0, 0, 0, false),
        (0, 16, 1024, false),
        (16, 0, 1024, false),
        // Truncated buffers.
        (1, 1, 0, false),
        (1, 1, 3, false),
        (16, 16, 16 * 16 * 4 - 1, false),
        (128, 64, exact_area_bytes - 1, false),
        // Exceeding MAX_STAGE_TRAY_ICON_PX even when area <= MAX_STAGE_ICON_PIXELS.
        (over_side, 1, usize::from(over_side) * 4, false),
        (1, over_side, usize::from(over_side) * 4, false),
        (u16::MAX, 1, usize::from(u16::MAX) * 4, false),
        (1, u16::MAX, usize::from(u16::MAX) * 4, false),
        // Exceeding MAX_STAGE_ICON_PIXELS while both sides <= MAX_STAGE_TRAY_ICON_PX.
        (91, 91, 91 * 91 * 4, false),
        (128, 65, 128 * 65 * 4, false),
        (65, 128, 65 * 128 * 4, false),
        (
            MAX_STAGE_TRAY_ICON_PX,
            MAX_STAGE_TRAY_ICON_PX,
            usize::from(MAX_STAGE_TRAY_ICON_PX) * usize::from(MAX_STAGE_TRAY_ICON_PX) * 4,
            false,
        ),
        (u16::MAX, u16::MAX, usize::MAX, false),
    ];

    for &(w, h, len, expected) in cases {
        assert_eq!(
            is_valid_icon_rgba_buffer(w, h, len),
            expected,
            "icon buffer ({w}x{h}, len={len}) expected {expected}"
        );
    }
}

#[test]
fn viewport_resolution_and_scale_sanitizers_enforce_strict_bounds() {
    let bad_viewports = [
        (0, 0),
        (0, 100),
        (100, 0),
        (-1, 100),
        (100, -1),
        (i32::MIN, 100),
        (100, i32::MIN),
        (i32::MIN, i32::MIN),
    ];
    for (w, h) in bad_viewports {
        assert_eq!(checked_viewport_dims(w, h), None, "({w}, {h})");
    }

    assert_eq!(checked_viewport_dims(1, 1), Some((1, 1)));
    assert_eq!(
        checked_viewport_dims(MAX_OVERLAY_VIEWPORT_DIM, MAX_OVERLAY_VIEWPORT_DIM),
        Some((MAX_OVERLAY_VIEWPORT_DIM, MAX_OVERLAY_VIEWPORT_DIM))
    );
    assert_eq!(
        checked_viewport_dims(MAX_OVERLAY_VIEWPORT_DIM + 1, 48),
        Some((MAX_OVERLAY_VIEWPORT_DIM, 48))
    );
    assert_eq!(
        checked_viewport_dims(48, i32::MAX),
        Some((48, MAX_OVERLAY_VIEWPORT_DIM))
    );
    assert_eq!(
        checked_viewport_dims(i32::MAX, i32::MAX),
        Some((MAX_OVERLAY_VIEWPORT_DIM, MAX_OVERLAY_VIEWPORT_DIM))
    );

    let max_f = MAX_OVERLAY_VIEWPORT_DIM as f32;
    for ((w, h), expected) in [
        ((0, 0), (1.0, 1.0)),
        ((-50, -1), (1.0, 1.0)),
        ((i32::MIN, i32::MIN), (1.0, 1.0)),
        ((1, 1), (1.0, 1.0)),
        ((1920, 44), (1920.0, 44.0)),
        ((MAX_OVERLAY_VIEWPORT_DIM, 36), (max_f, 36.0)),
        ((MAX_OVERLAY_VIEWPORT_DIM + 1, i32::MAX), (max_f, max_f)),
    ] {
        let out = sanitize_resolution(w, h);
        assert_eq!(out, expected, "sanitize_resolution({w}, {h})");
        assert!(out.0.is_finite() && out.0 >= 1.0);
        assert!(out.1.is_finite() && out.1 >= 1.0);
    }

    let scale_cases = [
        (0, 0.5_f32),
        (1, 0.5),
        (59, 0.5),
        (60, 0.5),
        (120, 1.0),
        (150, 1.25),
        (180, 1.5),
        (240, 2.0),
        (480, 4.0),
        (481, 4.0),
        (9_999, 4.0),
        (u32::MAX, 4.0),
    ];
    let mut prev = 0.0_f32;
    for (s120, expected) in scale_cases {
        let got = sanitize_scale_factor(s120);
        assert_eq!(got, expected, "sanitize_scale_factor({s120})");
        assert!(got.is_finite() && (0.5..=4.0).contains(&got));
        assert!(got >= prev);
        prev = got;
    }
}

#[test]
fn scalar_and_uv_sanitizers_handle_non_finite_edges_and_clamping() {
    for bad in NON_FINITE_FLOATS {
        assert_eq!(sanitize_alpha(bad), 0.0);
        assert_eq!(sanitize_meter_fraction(bad), 0.0);
        assert_eq!(sanitize_uv_rect(bad, 0.0, 1.0, 1.0), None);
        assert_eq!(sanitize_uv_rect(0.0, bad, 1.0, 1.0), None);
        assert_eq!(sanitize_uv_rect(0.0, 0.0, bad, 1.0), None);
        assert_eq!(sanitize_uv_rect(0.0, 0.0, 1.0, bad), None);
    }

    for (val, expected) in [
        (f32::MIN, 0.0_f32),
        (-1.0, 0.0),
        (-0.0001, 0.0),
        (-0.0, 0.0),
        (0.0, 0.0),
        (f32::MIN_POSITIVE, f32::MIN_POSITIVE),
        (0.25, 0.25),
        (1.0, 1.0),
        (1.0001, 1.0),
        (1.8, 1.0),
        (f32::MAX, 1.0),
    ] {
        assert_eq!(sanitize_alpha(val), expected, "alpha({val:?})");
        assert_eq!(sanitize_meter_fraction(val), expected, "meter({val:?})");
    }

    // Degenerate, inverted, and out-of-range-collapsed UV rects are rejected.
    let bad_uvs: &[RectF] = &[
        [0.5, 0.0, 0.5, 1.0],
        [0.0, 0.5, 1.0, 0.5],
        [0.8, 0.0, 0.2, 1.0],
        [0.0, 0.8, 1.0, 0.2],
        [-2.0, 0.0, -0.5, 1.0],
        [1.5, 0.0, 2.5, 1.0],
        [0.0, -1.0, 1.0, 0.0],
        [0.0, 1.0, 1.0, 2.0],
    ];
    for &uv in bad_uvs {
        assert_eq!(sanitize_uv_rect(uv[0], uv[1], uv[2], uv[3]), None, "{uv:?}");
    }

    assert_eq!(
        sanitize_uv_rect(0.0, 0.0, 1.0, 1.0),
        Some([0.0, 0.0, 1.0, 1.0])
    );
    assert_eq!(
        sanitize_uv_rect(-0.2, -0.3, 1.5, 1.9),
        Some([0.0, 0.0, 1.0, 1.0])
    );
    assert_eq!(
        sanitize_uv_rect(-0.0, 0.1, 0.9, 1.2),
        Some([0.0, 0.1, 0.9, 1.0])
    );
    assert_eq!(
        sanitize_uv_rect(0.0, 0.0, f32::MIN_POSITIVE, f32::MIN_POSITIVE),
        Some([0.0, 0.0, f32::MIN_POSITIVE, f32::MIN_POSITIVE])
    );
}

#[test]
fn sanitize_fill_rect_rejects_malformed_params_and_clamps_radius_and_rgba() {
    let white: RgbaF = [1.0; 4];

    for bad in NON_FINITE_FLOATS {
        assert_eq!(sanitize_fill_rect(bad, 0.0, 10.0, 10.0, 2.0, white), None);
        assert_eq!(sanitize_fill_rect(0.0, bad, 10.0, 10.0, 2.0, white), None);
        assert_eq!(sanitize_fill_rect(0.0, 0.0, bad, 10.0, 2.0, white), None);
        assert_eq!(sanitize_fill_rect(0.0, 0.0, 10.0, bad, 2.0, white), None);
        assert_eq!(sanitize_fill_rect(0.0, 0.0, 10.0, 10.0, bad, white), None);
        for ch in 0..4 {
            let mut color = white;
            color[ch] = bad;
            assert_eq!(sanitize_fill_rect(0.0, 0.0, 10.0, 10.0, 2.0, color), None);
        }
    }

    // Non-positive geometry.
    for size in [0.0_f32, -0.0, -f32::MIN_POSITIVE, -10.0] {
        assert_eq!(sanitize_fill_rect(0.0, 0.0, size, 10.0, 2.0, white), None);
        assert_eq!(sanitize_fill_rect(0.0, 0.0, 10.0, size, 2.0, white), None);
    }

    // Alpha visibility cutoff is strictly `> MIN_VISIBLE_ALPHA` (`0.001`).
    for alpha in [-0.5_f32, 0.0, 0.0009, MIN_VISIBLE_ALPHA] {
        assert_eq!(
            sanitize_fill_rect(0.0, 0.0, 10.0, 10.0, 2.0, [1.0, 1.0, 1.0, alpha]),
            None,
            "alpha={alpha}"
        );
    }
    assert!(sanitize_fill_rect(0.0, 0.0, 10.0, 10.0, 2.0, [1.0, 1.0, 1.0, 0.0011]).is_some());

    // Negative x/y stay valid; radius clamps to [0, min(w, h) * 0.5]; RGBA clamps to [0, 1].
    assert_eq!(
        sanitize_fill_rect(-12.5, -3.0, 10.0, 6.0, 99.0, [-0.5, 0.5, 1.8, 1.2]),
        Some(([-12.5, -3.0, 10.0, 6.0], 3.0, [0.0, 0.5, 1.0, 1.0]))
    );
    assert_eq!(
        sanitize_fill_rect(1.0, 2.0, 6.0, 10.0, 99.0, white),
        Some(([1.0, 2.0, 6.0, 10.0], 3.0, white))
    );
    assert_eq!(
        sanitize_fill_rect(1.0, 2.0, 10.0, 6.0, -5.0, white),
        Some(([1.0, 2.0, 10.0, 6.0], 0.0, white))
    );
    assert_eq!(
        sanitize_fill_rect(1.0, 2.0, 10.0, 6.0, 2.0, white),
        Some(([1.0, 2.0, 10.0, 6.0], 2.0, white))
    );
    // Tiny subnormal geometry underflowing `w.min(h) * 0.5` to `0.0` remains finite and safe.
    let sub = f32::from_bits(1);
    assert_eq!(
        sanitize_fill_rect(0.0, 0.0, sub, 1.0, 1.0, white),
        Some(([0.0, 0.0, sub, 1.0], 0.0, white))
    );
}

#[test]
fn premultiply_rgba8_matches_exact_rounding_and_leaves_trailing_bytes() {
    let mut empty: [u8; 0] = [];
    premultiply_rgba8(&mut empty);

    // NOTE: `premultiply_rgba8` uses `as_chunks_mut::<4>().0`, so trailing non-multiple-of-4
    // bytes are silently left untouched (callers validate full length via `is_valid_icon_rgba_buffer`).
    let mut partial = [255_u8, 128, 0, 128, 0xAA, 0xBB, 0xCC];
    premultiply_rgba8(&mut partial);
    assert_eq!(partial, [128, 64, 0, 128, 0xAA, 0xBB, 0xCC]);

    // Exhaustive verification of rounded integer premultiplication across all `(c, a)` in u8 × u8.
    let mut buf = vec![0_u8; 256 * 256 * 4];
    for a in 0..=255_u8 {
        for c in 0..=255_u8 {
            let off = ((usize::from(a) << 8) | usize::from(c)) * 4;
            buf[off] = c;
            buf[off + 1] = 255 - c;
            buf[off + 2] = c.wrapping_mul(3);
            buf[off + 3] = a;
        }
    }
    premultiply_rgba8(&mut buf);
    for a in 0..=255_u8 {
        for c in 0..=255_u8 {
            let off = ((usize::from(a) << 8) | usize::from(c)) * 4;
            let (r, g, b, out_a) = (buf[off], buf[off + 1], buf[off + 2], buf[off + 3]);
            assert_eq!(out_a, a);
            assert_eq!(r, ref_premultiply_channel(c, a));
            assert_eq!(g, ref_premultiply_channel(255 - c, a));
            assert_eq!(b, ref_premultiply_channel(c.wrapping_mul(3), a));
            assert!(r <= a && g <= a && b <= a);
        }
    }

    // Opaque and transparent pixels are fixed points; semi-transparent pixels darken if repeated.
    let mut opaque = [1_u8, 127, 254, 255, 200, 100, 50, 0];
    premultiply_rgba8(&mut opaque);
    assert_eq!(opaque, [1, 127, 254, 255, 0, 0, 0, 0]);
}

#[test]
fn select_lru_eviction_hash_enforces_capacity_and_deterministic_tie_breaking() {
    let mut slots = SlotMap::new();
    assert_eq!(select_lru_eviction_hash(&slots, 0), None);
    assert_eq!(select_lru_eviction_hash(&slots, 1), None);

    // Single entry edge cases with max_slots = 0, 1, 2.
    slots.insert(42, make_slot(7, 10));
    assert_eq!(select_lru_eviction_hash(&slots, 0), Some(42));
    assert_eq!(select_lru_eviction_hash(&slots, 1), Some(42));
    assert_eq!(select_lru_eviction_hash(&slots, 2), None);

    // Tie-break strictly on smallest hash even across u64::MAX / 0 boundaries.
    slots.clear();
    slots.insert(u64::MAX, make_slot(1, u64::MAX));
    slots.insert(u64::MAX - 1, make_slot(2, u64::MAX));
    slots.insert(10, make_slot(3, 0));
    slots.insert(0, make_slot(4, 0));
    assert_eq!(select_lru_eviction_hash(&slots, 4), Some(0));
    slots.remove(&0);
    assert_eq!(select_lru_eviction_hash(&slots, 3), Some(10));
    slots.remove(&10);
    assert_eq!(select_lru_eviction_hash(&slots, 2), Some(u64::MAX - 1));
    slots.remove(&(u64::MAX - 1));
    assert_eq!(select_lru_eviction_hash(&slots, 1), Some(u64::MAX));

    // Repeated eviction at MAX_ICON_CACHE_SLOTS drains in exact `(last_used, hash)` order.
    slots.clear();
    for i in 0..MAX_ICON_CACHE_SLOTS {
        let hash = (i + 1) as u64;
        slots.insert(hash, make_slot((i + 1) as u32, (i + 10) as u64));
    }
    assert_eq!(
        select_lru_eviction_hash(&slots, MAX_ICON_CACHE_SLOTS + 1),
        None
    );
    assert_eq!(
        select_lru_eviction_hash(&slots, MAX_ICON_CACHE_SLOTS),
        Some(1)
    );
    slots.insert(99, make_slot(99, 5));
    slots.insert(100, make_slot(100, 5));
    let mut evicted = Vec::new();
    while let Some(h) = select_lru_eviction_hash(&slots, MAX_ICON_CACHE_SLOTS) {
        evicted.push(h);
        slots.remove(&h);
    }
    assert_eq!(evicted, vec![99, 100, 1]);
    assert_eq!(slots.len(), MAX_ICON_CACHE_SLOTS - 1);
}

#[test]
fn sanitize_fill_rect_handles_extreme_finite_and_negative_zero_params() {
    let white: RgbaF = [1.0; 4];
    // Extreme finite coordinates and dimensions remain finite and clamp radius to half min side.
    let (rect, radius, color) =
        sanitize_fill_rect(-f32::MAX, f32::MAX, f32::MAX, f32::MAX, f32::MAX, white)
            .expect("extreme finite fill rect stays valid");
    assert_eq!(rect, [-f32::MAX, f32::MAX, f32::MAX, f32::MAX]);
    assert!(radius.is_finite() && radius > 0.0 && radius <= f32::MAX * 0.5);
    assert_eq!(color, white);

    // Negative zero radius and RGB channels clamp safely to non-negative `[0, 1]`.
    let (rect_nz, radius_nz, color_nz) =
        sanitize_fill_rect(-0.0, -0.0, 12.0, 12.0, -0.0, [-0.0, -0.0, -0.0, 0.5])
            .expect("negative zero inputs stay valid");
    assert_eq!(rect_nz, [0.0, 0.0, 12.0, 12.0]);
    assert_eq!(radius_nz, 0.0);
    assert_eq!(color_nz, [0.0, 0.0, 0.0, 0.5]);

    // Square rect clamps radius to exactly half the side length.
    assert_eq!(
        sanitize_fill_rect(0.0, 0.0, 8.0, 8.0, 10.0, white),
        Some(([0.0, 0.0, 8.0, 8.0], 4.0, white))
    );
}

#[test]
fn premultiply_rgba8_preserves_all_short_tail_lengths_and_idempotency() {
    for tail_len in 1..=3_usize {
        let mut buf = vec![255_u8, 128, 64, 128];
        buf.extend((0..tail_len).map(|i| 0xE0 + i as u8));
        premultiply_rgba8(&mut buf);
        assert_eq!(&buf[..4], &[128, 64, 32, 128]);
        for (i, &byte) in buf[4..].iter().enumerate() {
            assert_eq!(byte, 0xE0 + i as u8, "tail_len={tail_len}, idx={i}");
        }
    }

    // Opaque and transparent pixels are strictly idempotent across repeated passes.
    let mut fixed = [12_u8, 34, 56, 255, 255, 200, 150, 0];
    premultiply_rgba8(&mut fixed);
    let after_first = fixed;
    premultiply_rgba8(&mut fixed);
    assert_eq!(fixed, after_first);
}

#[test]
fn select_lru_eviction_hash_handles_usize_max_and_reverse_tie_insertions() {
    let mut slots = SlotMap::new();
    for hash in [50_u64, 10, 40, 20, 30] {
        slots.insert(hash, make_slot(hash as u32, 77));
    }
    assert_eq!(select_lru_eviction_hash(&slots, usize::MAX), None);
    assert_eq!(select_lru_eviction_hash(&slots, 5), Some(10));
    slots.remove(&10);
    assert_eq!(select_lru_eviction_hash(&slots, 4), Some(20));
    slots.remove(&20);
    assert_eq!(select_lru_eviction_hash(&slots, 3), Some(30));
}
