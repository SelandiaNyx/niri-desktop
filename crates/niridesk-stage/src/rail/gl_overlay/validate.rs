//! Pure safe validation, sanitization, premultiplication, and LRU helpers for `gl_overlay`.
//!
//! # Responsibilities
//! - Bounds-checks text atlas uploads, viewport dimensions, and HiDPI icon RGBA8 buffers against
//!   integer overflow and protocol pixel caps (`MAX_STAGE_TRAY_ICON_PX`, `MAX_STAGE_ICON_PIXELS`).
//! - Sanitizes all float uniforms (rects, UV, alpha, corner radius, meter fraction, scale,
//!   resolution) so `NaN`/`Inf`/negative/out-of-range inputs never reach GLES uniform calls.
//! - Premultiplies straight RGBA8 icon buffers and selects LRU eviction candidates deterministically.
//!
//! # Non-Responsibilities
//! - Contains zero `unsafe` code and zero GLES/EGL calls so all invariants stay unit-testable.

use std::collections::HashMap;

use niridesk_protocol::stage::{MAX_STAGE_ICON_PIXELS, MAX_STAGE_TRAY_ICON_PX};

use crate::ffi::text_atlas::{ATLAS_HEIGHT, ATLAS_WIDTH};

use super::IconGpuSlot;

/// Conservative upper bound on overlay physical viewport dimensions (prevents driver faults).
pub(super) const MAX_OVERLAY_VIEWPORT_DIM: i32 = 16_384;

/// Minimum visibility alpha threshold below which filled quads are culled.
const MIN_VISIBLE_ALPHA: f32 = 0.001;

/// Checked total byte allocation for the `ATLAS_WIDTH × ATLAS_HEIGHT` RGBA8 text atlas texture.
pub(super) fn checked_atlas_alloc_bytes() -> Option<usize> {
    usize::try_from(ATLAS_WIDTH)
        .ok()?
        .checked_mul(usize::try_from(ATLAS_HEIGHT).ok()?)?
        .checked_mul(4)
}

/// Validate that a text-atlas sub-rectangle fits within the atlas texture without integer overflow
/// and that `rgba_len` holds at least `width * height * 4` tightly packed bytes.
pub(super) fn is_valid_atlas_upload_rect(
    x: u32,
    y: u32,
    width: u32,
    height: u32,
    rgba_len: usize,
) -> bool {
    if width == 0 || height == 0 {
        return false;
    }
    let in_bounds = x.checked_add(width).is_some_and(|end| end <= ATLAS_WIDTH)
        && y.checked_add(height).is_some_and(|end| end <= ATLAS_HEIGHT);
    if !in_bounds {
        return false;
    }
    (width as usize)
        .checked_mul(height as usize)
        .and_then(|px| px.checked_mul(4))
        .is_some_and(|need| rgba_len >= need)
}

/// Validate that an icon texture upload has non-zero, bounded dimensions matching the stage IPC
/// pixel caps and enough tightly packed RGBA bytes.
pub(super) fn is_valid_icon_rgba_buffer(width: u16, height: u16, rgba_len: usize) -> bool {
    if width == 0
        || height == 0
        || width > MAX_STAGE_TRAY_ICON_PX
        || height > MAX_STAGE_TRAY_ICON_PX
    {
        return false;
    }
    usize::from(width)
        .checked_mul(usize::from(height))
        .filter(|&px| px <= MAX_STAGE_ICON_PIXELS)
        .and_then(|px| px.checked_mul(4))
        .is_some_and(|need| rgba_len >= need)
}

/// Validate physical viewport dimensions for `glViewport`, rejecting non-positive inputs and
/// clamping extreme sizes to [`MAX_OVERLAY_VIEWPORT_DIM`].
pub(super) fn checked_viewport_dims(phys_w: i32, phys_h: i32) -> Option<(i32, i32)> {
    if phys_w <= 0 || phys_h <= 0 {
        return None;
    }
    Some((
        phys_w.min(MAX_OVERLAY_VIEWPORT_DIM),
        phys_h.min(MAX_OVERLAY_VIEWPORT_DIM),
    ))
}

/// Convert logical surface dimensions to strictly positive finite floats (`>= 1.0`).
pub(super) fn sanitize_resolution(surface_w: i32, surface_h: i32) -> (f32, f32) {
    (
        surface_w.clamp(1, MAX_OVERLAY_VIEWPORT_DIM) as f32,
        surface_h.clamp(1, MAX_OVERLAY_VIEWPORT_DIM) as f32,
    )
}

/// Convert `wp_fractional_scale_v1` `scale_120` into a finite positive scale factor (`0.5..=4.0`).
pub(super) fn sanitize_scale_factor(scale_120: u32) -> f32 {
    let clamped = scale_120.clamp(60, 480) as f32 / 120.0;
    if clamped.is_finite() && clamped > 0.0 {
        clamped
    } else {
        1.0
    }
}

/// Validate and clamp a normalized sprite UV rectangle (`[u0, v0, u1, v1]`).
/// Returns `None` for non-finite or zero/inverted area coordinates.
pub(super) fn sanitize_uv_rect(u0: f32, v0: f32, u1: f32, v1: f32) -> Option<[f32; 4]> {
    if !u0.is_finite() || !v0.is_finite() || !u1.is_finite() || !v1.is_finite() {
        return None;
    }
    let cu0 = u0.clamp(0.0, 1.0);
    let cv0 = v0.clamp(0.0, 1.0);
    let cu1 = u1.clamp(0.0, 1.0);
    let cv1 = v1.clamp(0.0, 1.0);
    if cu1 <= cu0 || cv1 <= cv0 {
        return None;
    }
    Some([cu0, cv0, cu1, cv1])
}

/// Clamp alpha into `[0.0, 1.0]`, substituting `0.0` for non-finite values.
pub(super) fn sanitize_alpha(alpha: f32) -> f32 {
    if alpha.is_finite() {
        alpha.clamp(0.0, 1.0)
    } else {
        0.0
    }
}

/// Clamp meter fill fraction into `[0.0, 1.0]`, substituting `0.0` for non-finite values.
pub(super) fn sanitize_meter_fraction(fraction: f32) -> f32 {
    if fraction.is_finite() {
        fraction.clamp(0.0, 1.0)
    } else {
        0.0
    }
}

/// Validate and clamp rounded-rect draw parameters (`(rect, radius, rgba)`).
/// Returns `None` when geometry/radius/color contain non-finite floats, size is non-positive, or
/// alpha is at or below [`MIN_VISIBLE_ALPHA`].
pub(super) fn sanitize_fill_rect(
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    radius: f32,
    rgba: [f32; 4],
) -> Option<([f32; 4], f32, [f32; 4])> {
    if !x.is_finite()
        || !y.is_finite()
        || !w.is_finite()
        || !h.is_finite()
        || !radius.is_finite()
        || !rgba.iter().all(|c| c.is_finite())
    {
        return None;
    }
    if w <= 0.0 || h <= 0.0 {
        return None;
    }
    let a = rgba[3].clamp(0.0, 1.0);
    if a <= MIN_VISIBLE_ALPHA {
        return None;
    }
    let safe_rgba = [
        rgba[0].clamp(0.0, 1.0),
        rgba[1].clamp(0.0, 1.0),
        rgba[2].clamp(0.0, 1.0),
        a,
    ];
    let safe_radius = radius.clamp(0.0, w.min(h) * 0.5);
    Some(([x, y, w, h], safe_radius, safe_rgba))
}

/// Premultiply straight RGBA8 pixels in-place with rounded integer division (`+127 / 255`).
pub(super) fn premultiply_rgba8(rgba: &mut [u8]) {
    for px in rgba.as_chunks_mut::<4>().0 {
        let a = u16::from(px[3]);
        px[0] = ((u16::from(px[0]) * a + 127) / 255) as u8;
        px[1] = ((u16::from(px[1]) * a + 127) / 255) as u8;
        px[2] = ((u16::from(px[2]) * a + 127) / 255) as u8;
    }
}

/// Pick the least-recently-used icon hash to evict when `slots.len() >= max_slots`.
pub(super) fn select_lru_eviction_hash(
    slots: &HashMap<u64, IconGpuSlot>,
    max_slots: usize,
) -> Option<u64> {
    if slots.len() < max_slots {
        return None;
    }
    slots
        .iter()
        .min_by_key(|(hash, slot)| (slot.last_used, **hash))
        .map(|(&hash, _)| hash)
}
