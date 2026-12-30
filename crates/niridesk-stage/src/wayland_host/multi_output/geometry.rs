//! Pure geometry clamping, scale guards, output-label Bidi sanitization, and `wl_output`
//! lifecycle guards for [`super::SecondaryOutputHost`].
//!
//! # Responsibilities
//! - Bounds secondary output surface counts ([`MAX_SECONDARY_OUTPUTS`]) so malformed or
//!   adversarial registries cannot trigger unbounded EGL surface allocation.
//! - Clamps logical dimensions, fractional/integer scales, rail thicknesses, and exclusive zones
//!   with saturating arithmetic and non-finite float guards.
//! - Sanitizes untrusted connector/output names for logs and diagnostics using whitespace-first
//!   Unicode Bidi/control stripping.
//! - Guards `wl_output::release` behind protocol version `>= 3`.
//!
//! # Non-Responsibilities
//! - Does NOT create or destroy Wayland/EGL handles (handled by `slots` and `mod`).
//! - Does NOT hardcode monitor connector names, refresh rates, or output counts.

use std::collections::HashMap;

use crate::cli::StageEdge;
use crate::output_manager::OutputDescriptor;
use crate::sanitize::is_bidi_or_invisible_format;

use super::super::dispatch::StageWaylandState;

/// Upper bound on secondary surfaces per kind (background or rail) to prevent unbounded EGL use.
pub(super) const MAX_SECONDARY_OUTPUTS: usize = 16;
/// Minimum supported `wp_fractional_scale_v1` denominator value (`0.5x`).
pub(super) const MIN_SCALE_120: u32 = 60;
/// Maximum supported `wp_fractional_scale_v1` denominator value (`4.0x`).
pub(super) const MAX_SCALE_120: u32 = 480;
/// Minimum integer buffer scale factor.
pub(super) const MIN_INT_SCALE: i32 = 1;
/// Maximum integer buffer scale factor.
pub(super) const MAX_INT_SCALE: i32 = 4;
/// Minimum logical surface dimension in compositor coordinates.
pub(super) const MIN_LOGICAL_DIM: i32 = 1;
/// Maximum logical surface dimension accepted from compositor/state.
pub(super) const MAX_LOGICAL_DIM: i32 = 16_384;
/// Minimum logical width for secondary rail layouts.
pub(super) const MIN_RAIL_LOGICAL_W: i32 = 320;
/// Minimum logical height for secondary rail layouts.
pub(super) const MIN_RAIL_LOGICAL_H: i32 = 240;
/// Minimum cross-axis rail surface thickness (matches primary setup floor).
pub(super) const MIN_RAIL_THICKNESS: i32 = 16;
/// Maximum cross-axis rail surface thickness / exclusive zone.
pub(super) const MAX_RAIL_THICKNESS: i32 = 4_096;
/// Maximum physical framebuffer dimension passed to EGL resize / creation.
pub(super) const MAX_PHYS_DIM: i32 = 16_384;
/// Maximum character count (including `'…'`) for sanitized connector/output log labels.
pub(super) const OUTPUT_LABEL_MAX_CHARS: usize = 96;
/// Protocol version in which `wl_output::release` was introduced.
pub(super) const WL_OUTPUT_RELEASE_MIN_VERSION: u32 = 3;

/// Return `true` when the secondary surface for `reg` has completed its initial configure.
pub(in crate::wayland_host) fn should_render_secondary_surface(
    configured_map: &HashMap<u32, bool>,
    reg: u32,
) -> bool {
    configured_map.get(&reg).copied().unwrap_or(false)
}

/// Return how many additional secondary slots may still be created under `cap`.
pub(super) fn cap_target_additions(current_len: usize, cap: usize) -> usize {
    cap.saturating_sub(current_len)
}

/// Return `true` only when `wl_output::release` is valid for the bound protocol `version`.
pub(super) const fn should_release_wl_output(version: u32) -> bool {
    version >= WL_OUTPUT_RELEASE_MIN_VERSION
}

/// Clamp a `wp_fractional_scale_v1` numerator (`scale * 120`) to `[0.5x, 4.0x]`.
pub(in crate::wayland_host) fn clamp_scale_120(raw: u32) -> u32 {
    raw.clamp(MIN_SCALE_120, MAX_SCALE_120)
}

/// Clamp an integer `wl_output::scale` factor to `[1, 4]`.
pub(super) fn clamp_int_scale(raw: i32) -> i32 {
    raw.clamp(MIN_INT_SCALE, MAX_INT_SCALE)
}

/// Clamp logical surface dimensions into `[MIN_LOGICAL_DIM, MAX_LOGICAL_DIM]`.
pub(super) fn clamp_logical_size(logical_w: i32, logical_h: i32) -> (i32, i32) {
    (
        logical_w.clamp(MIN_LOGICAL_DIM, MAX_LOGICAL_DIM),
        logical_h.clamp(MIN_LOGICAL_DIM, MAX_LOGICAL_DIM),
    )
}

/// Compute a saturating, clamped physical buffer size from logical dimensions and `scale_120`.
///
/// Guards against non-finite floats, zero/negative dimensions, and `i32` overflow.
pub(in crate::wayland_host) fn safe_phys_size(
    logical_w: i32,
    logical_h: i32,
    scale_120: u32,
) -> (i32, i32) {
    let (lw, lh) = clamp_logical_size(logical_w, logical_h);
    let scale = f64::from(clamp_scale_120(scale_120)) / 120.0;
    if !scale.is_finite() || scale <= 0.0 {
        return (lw, lh);
    }
    let scale_dim = |d: i32| -> i32 {
        let scaled = (f64::from(d) * scale).round();
        if scaled.is_finite() {
            scaled.clamp(1.0, f64::from(MAX_PHYS_DIM)) as i32
        } else {
            d
        }
    };
    (scale_dim(lw), scale_dim(lh))
}

/// Compute bounded initial physical pixel dimensions for a secondary rail surface.
pub(in crate::wayland_host) fn initial_secondary_rail_phys_size(
    desc: Option<&OutputDescriptor>,
    edge: StageEdge,
    thickness: i32,
) -> (i32, i32) {
    let t = thickness.clamp(MIN_RAIL_THICKNESS, MAX_RAIL_THICKNESS);
    match desc {
        Some(o) if edge.is_vertical() => safe_phys_size(
            t,
            o.logical_h.max(MIN_RAIL_LOGICAL_H),
            o.fractional_scale_120,
        ),
        Some(o) => safe_phys_size(
            o.logical_w.max(MIN_RAIL_LOGICAL_W),
            t,
            o.fractional_scale_120,
        ),
        None if edge.is_vertical() => (t, MIN_RAIL_LOGICAL_H),
        None => (MIN_RAIL_LOGICAL_W, t),
    }
}

/// Compute bounded cross-axis thickness for a secondary rail surface without integer overflow.
pub(super) fn clamp_rail_thickness(rail_width_px: i32, margin_px: i32, shadow_pad_px: i32) -> i32 {
    rail_width_px
        .max(0)
        .saturating_add(margin_px.max(0))
        .saturating_add(shadow_pad_px.max(0))
        .clamp(MIN_RAIL_THICKNESS, MAX_RAIL_THICKNESS)
}

/// Compute bounded non-negative exclusive zone for a secondary rail surface.
pub(super) fn clamp_rail_exclusive_zone(rail_width_px: i32, margin_px: i32) -> i32 {
    rail_width_px
        .max(0)
        .saturating_add(margin_px.max(0))
        .min(MAX_RAIL_THICKNESS)
}

/// Resolve clamped logical background dimensions for secondary output `reg`.
pub(super) fn resolve_bg_logical_size(state: &StageWaylandState, reg: u32) -> (i32, i32) {
    let (lw, lh) = state
        .secondary_bg_sizes
        .get(&reg)
        .copied()
        .or_else(|| {
            state
                .output_manager
                .get(reg)
                .map(|o| (o.logical_w, o.logical_h))
        })
        .unwrap_or((MIN_LOGICAL_DIM, MIN_LOGICAL_DIM));
    clamp_logical_size(lw, lh)
}

/// Respect the configured long axis for any mapped rail. Even without a
/// wallpaper, its view tracks changes to the effective logical span.
pub(in crate::wayland_host) fn resolve_rail_logical_size(
    state: &StageWaylandState,
    reg: u32,
    edge: StageEdge,
) -> (i32, i32) {
    let (out_w, out_h) =
        state
            .output_manager
            .get(reg)
            .map_or((MIN_RAIL_LOGICAL_W, MIN_RAIL_LOGICAL_H), |o| {
                (
                    o.logical_w.clamp(MIN_RAIL_LOGICAL_W, MAX_LOGICAL_DIM),
                    o.logical_h.clamp(MIN_RAIL_LOGICAL_H, MAX_LOGICAL_DIM),
                )
            });
    match state.rail_views.get(&reg).and_then(|view| view.configured) {
        Some((_, rh)) if edge.is_vertical() && rh > 0 => {
            (out_w, rh.clamp(MIN_RAIL_LOGICAL_H, MAX_LOGICAL_DIM))
        }
        Some((rw, _)) if !edge.is_vertical() && rw > 0 => {
            (rw.clamp(MIN_RAIL_LOGICAL_W, MAX_LOGICAL_DIM), out_h)
        }
        _ => (out_w, out_h),
    }
}

/// Guard a float fade factor against `NaN`/`Inf`, clamp into `[0.0, 1.0]`, and normalize `-0.0` to `+0.0`.
pub(super) fn sanitize_fade_factor(value: f32) -> f32 {
    if value.is_finite() {
        let clamped = value.clamp(0.0, 1.0);
        if clamped == 0.0 { 0.0 } else { clamped }
    } else {
        0.0
    }
}

/// Guard all 32 audio FFT bins against `NaN`/`Inf` and clamp each into `[0.0, 1.0]`.
pub(super) fn sanitize_fft_bins(raw: &[f32; 32]) -> [f32; 32] {
    let mut clean = [0.0_f32; 32];
    for (dst, &src) in clean.iter_mut().zip(raw.iter()) {
        *dst = sanitize_fade_factor(src);
    }
    clean
}

/// Convert a signed dimension into a non-negative clamped `u32` suitable for `set_size`.
pub(in crate::wayland_host) fn safe_u32_size(value: i32) -> u32 {
    value.clamp(0, MAX_PHYS_DIM) as u32
}

/// Sanitize untrusted Wayland connector/output strings for structured logs and diagnostics.
///
/// Collapses `\r`, `\n`, `\t`, `\u{000B}`, `\u{000C}`, `\u{0085}`, and non-control whitespace
/// runs to a single ASCII space **before** filtering `is_control()` so tokens across line breaks
/// do not fuse together, then strips Unicode Bidi controls and remaining C0/C1 control chars,
/// trims outer spaces, and truncates inside the loop to `max_chars` Unicode scalar values ending
/// with `'…'`.
pub(super) fn sanitize_output_label(raw: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }
    let mut cleaned = String::with_capacity(raw.len().min(max_chars.saturating_mul(4)));
    let mut pending_space = false;
    let mut has_content = false;
    let mut count = 0_usize;
    let mut truncated = false;

    for c in raw.chars() {
        if matches!(c, '\r' | '\n' | '\t' | '\u{000B}' | '\u{000C}' | '\u{0085}')
            || (!c.is_control() && c.is_whitespace())
        {
            if has_content {
                pending_space = true;
            }
            continue;
        }
        if is_bidi_or_invisible_format(c) || c.is_control() {
            continue;
        }
        let needed = if pending_space { 2 } else { 1 };
        if count.saturating_add(needed) > max_chars {
            truncated = true;
            break;
        }
        if pending_space {
            cleaned.push(' ');
            count += 1;
            pending_space = false;
        }
        cleaned.push(c);
        count += 1;
        has_content = true;
    }

    if truncated {
        let keep = max_chars.saturating_sub(1);
        while count > keep && cleaned.pop().is_some() {
            count -= 1;
        }
        while cleaned.ends_with(' ') {
            cleaned.pop();
        }
        cleaned.push('…');
    }
    cleaned
}

/// Return a sanitized human-readable output label for logging (falling back to `"unknown"`).
pub(super) fn format_output_log_label(state: &StageWaylandState, reg: u32) -> String {
    let raw = state
        .output_manager
        .get(reg)
        .and_then(|o| o.connector_name.as_deref().or(o.description.as_deref()));
    match raw {
        Some(name) => {
            let clean = sanitize_output_label(name, OUTPUT_LABEL_MAX_CHARS);
            if clean.is_empty() {
                "unknown".to_string()
            } else {
                clean
            }
        }
        None => "unknown".to_string(),
    }
}
