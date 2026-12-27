//! Clock Bidi/control sanitizer, finite Cairo geometry guards, and checked SHM buffer bounds
//! validation for `niridesk-greeter::renderer::frame`.
//!
//! - **Owns**: Numeric guards for frame scale, font scales, shake offset, and Cairo SHM surface
//!   buffer sizing, plus clock/date display sanitization prior to Pango/Cairo rendering.
//! - **Does NOT own**: Drawing primitives (`header_and_clock.rs`, `controls_and_footer.rs`) or
//!   lower-level widget/icon guards (`chrome_widgets/guards.rs`, `capsule_icons/guards.rs`).
//! - **Why this matters**: In Rust, `f64::NAN.clamp(lo, hi)` returns `NaN`, and feeding `NaN` or
//!   `±inf` into Cairo transforms, font sizes, or offsets permanently poisons the `Context`.
//!   Likewise, unchecked `stride * height` or negative dimensions before FFI surface creation
//!   risk buffer over-reads inside `cairo_image_surface_create_for_data`.

use cairo::Format;
use niridesk_lock::renderer::RenderError;

use super::super::chrome_widgets::sanitize_display_text;

pub(super) const MAX_CLOCK_TIME_CHARS: usize = 16;
pub(super) const MAX_DATE_SUBTITLE_CHARS: usize = 96;

/// Sanitize hero clock time and date subtitle strings using the greeter's whitespace-first
/// Bidi/control sanitizer before handing them to Pango/Cairo.
pub(super) fn sanitize_clock_display_fields(hh_mm: &str, date_subtitle: &str) -> (String, String) {
    (
        sanitize_display_text(hh_mm, MAX_CLOCK_TIME_CHARS),
        sanitize_display_text(date_subtitle, MAX_DATE_SUBTITLE_CHARS),
    )
}

/// Sanitize the frame HiDPI scale factor into `[0.75, 4.0]`, defaulting non-finite or
/// non-positive inputs to `1.0` (bare `.clamp` lets `NaN` pass through unchanged).
#[inline]
pub(super) fn safe_frame_scale(raw: f64) -> f64 {
    if raw.is_finite() && raw > 0.0 {
        raw.clamp(0.75, 4.0)
    } else {
        1.0
    }
}

/// Maximum font scale factor, matching `niridesk_backdrop::theme_font_scale` and
/// `capsule_icons::guards::safe_font_scale`.
pub(super) const MAX_FONT_SCALE: f64 = 1.35;

/// Pass through finite strictly-positive font scale factors capped at [`MAX_FONT_SCALE`],
/// defaulting invalid ones to `1.0`.
#[inline]
pub(super) fn safe_font_scale(raw: f64) -> f64 {
    if raw.is_finite() && raw > 0.0 {
        raw.min(MAX_FONT_SCALE)
    } else {
        1.0
    }
}

/// Compute a rounded physical-pixel shake displacement, collapsing non-finite inputs to `0.0`.
#[inline]
pub(super) fn safe_shake_offset_px(raw_offset_px: f64, scale: f64) -> f64 {
    if raw_offset_px.is_finite() && scale.is_finite() {
        finite_or((raw_offset_px * scale).round(), 0.0)
    } else {
        0.0
    }
}

/// Ensure a Cairo pixel dimension or computed coordinate is finite, falling back otherwise.
#[inline]
pub(super) fn finite_or(raw: f64, fallback: f64) -> f64 {
    if raw.is_finite() { raw } else { fallback }
}

/// Validate `pw`/`ph` and verify `shm_len` covers `stride_for_width(pw) * ph` without overflow.
///
/// Returns the validated positive Cairo byte stride on success, or
/// [`RenderError::InvalidDimensions`] when dimensions are non-positive, overflow `usize`, or
/// exceed `shm_len`.
pub(super) fn check_shm_buffer_len(pw: i32, ph: i32, shm_len: usize) -> Result<i32, RenderError> {
    if pw <= 0 || ph <= 0 {
        return Err(RenderError::InvalidDimensions {
            width: pw,
            height: ph,
        });
    }
    let stride = Format::ARgb32
        .stride_for_width(pw as u32)
        .map_err(RenderError::Cairo)?;
    let expected = usize::try_from(stride)
        .ok()
        .and_then(|st| usize::try_from(ph).ok().and_then(|h| st.checked_mul(h)))
        .ok_or(RenderError::InvalidDimensions {
            width: pw,
            height: ph,
        })?;
    if shm_len < expected {
        return Err(RenderError::InvalidDimensions {
            width: pw,
            height: ph,
        });
    }
    Ok(stride)
}
