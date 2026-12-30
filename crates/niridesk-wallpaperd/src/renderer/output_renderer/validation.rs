//! Pure dimension guards and finite-float sanitization helpers for `OutputSurfaceRenderer`.
//!
//! Responsible for:
//! - Validating static RGBA8 upload buffers and downsampled readback dimensions against zero and
//!   arithmetic overflow before crossing into GLES FFI.
//! - Clamping per-output viewport dimensions to safe non-zero hardware bounds.
//! - Sanitizing UV rectangles, crossfade mix factors, and clear colors against `NaN`/`Inf` and
//!   division-by-zero inside GLSL 300 es fragment shaders.
//!
//! Does not perform any EGL/GLES calls and has zero GTK/GDK/Adw dependencies.

/// Maximum edge length supported for a static wallpaper RGBA8 GPU upload.
const MAX_UPLOAD_DIMENSION: u32 = 16_384;
/// Maximum total pixel count supported for a static wallpaper RGBA8 GPU upload (~256 MiB RGBA8).
const MAX_UPLOAD_PIXELS: usize = 64 * 1024 * 1024;
/// Maximum edge length accepted by `sample_curr_target_rgba`.
const MAX_SAMPLE_DIMENSION: i32 = 1024;
/// Maximum per-output viewport / offscreen FBO edge length (matches `MAX_UPLOAD_DIMENSION`).
const MAX_RENDER_DIMENSION: i32 = 16_384;
/// Minimum strictly positive normalized UV scale preventing division-by-zero in GLSL.
const MIN_UV_SCALE: f32 = 1e-6;
/// Maximum absolute normalized UV offset or scale sent to the image-fit fragment shader.
const MAX_UV_EXTENT: f32 = 100.0;

/// Validate that `(width, height)` and `byte_len` describe a non-empty, bounded, tightly-packed
/// `RGBA8` buffer before calling `glTexImage2D`.
pub(crate) fn is_valid_rgba_image(width: u32, height: u32, byte_len: usize) -> bool {
    if width == 0
        || height == 0
        || width > MAX_UPLOAD_DIMENSION
        || height > MAX_UPLOAD_DIMENSION
    {
        return false;
    }
    let (Ok(w), Ok(h)) = (usize::try_from(width), usize::try_from(height)) else {
        return false;
    };
    w.checked_mul(h)
        .filter(|&px| px <= MAX_UPLOAD_PIXELS)
        .and_then(|px| px.checked_mul(4))
        == Some(byte_len)
}

/// Compute the bounded byte length (`dst_w * dst_h * 4`) for `glReadPixels` color sampling.
pub(crate) fn checked_sample_rgba_len(dst_w: i32, dst_h: i32) -> Option<usize> {
    if dst_w <= 0 || dst_h <= 0 || dst_w > MAX_SAMPLE_DIMENSION || dst_h > MAX_SAMPLE_DIMENSION {
        return None;
    }
    let (Ok(w), Ok(h)) = (usize::try_from(dst_w), usize::try_from(dst_h)) else {
        return None;
    };
    w.checked_mul(h)?.checked_mul(4)
}

/// Clamp physical viewport / FBO dimensions to `1..=MAX_RENDER_DIMENSION`, preventing zero,
/// negative, or overflowing `wl_egl_window` and `glTexImage2D` allocations.
pub(super) fn clamp_viewport_size(width: i32, height: i32) -> (i32, i32) {
    (
        width.clamp(1, MAX_RENDER_DIMENSION),
        height.clamp(1, MAX_RENDER_DIMENSION),
    )
}

/// Clamp crossfade blend factor to `[0.0, 1.0]`.
///
/// Rust's `f32::clamp` propagates `NaN` untouched, which produces undefined GLSL `mix()` output;
/// non-finite values snap to `1.0` (show the current frame cleanly) or `0.0` for `-inf`.
pub(super) fn sanitize_fade_mix(mix: f32) -> f32 {
    if mix.is_finite() {
        mix.clamp(0.0, 1.0)
    } else if mix == f32::NEG_INFINITY {
        0.0
    } else {
        1.0
    }
}

/// Clamp RGB color channels to finite `[0.0, 1.0]`, replacing non-finite values with `0.0`.
pub(super) fn sanitize_rgb(rgb: (f32, f32, f32)) -> (f32, f32, f32) {
    let channel = |c: f32| if c.is_finite() { c.clamp(0.0, 1.0) } else { 0.0 };
    (channel(rgb.0), channel(rgb.1), channel(rgb.2))
}

/// Sanitize normalized `(offset_x, offset_y, scale_x, scale_y)` before uploading `u_rect`.
///
/// `IMAGE_FIT_FRAGMENT_SHADER` computes `(screen_tl - u_rect.xy) / u_rect.zw`, so non-finite
/// offsets or non-positive/non-finite scales would trigger division-by-zero or `NaN` pixels.
pub(super) fn sanitize_uv_rect(uv_rect: [f32; 4]) -> [f32; 4] {
    let offset = |v: f32| {
        if v.is_finite() {
            v.clamp(-MAX_UV_EXTENT, MAX_UV_EXTENT)
        } else {
            0.0
        }
    };
    let scale = |v: f32| {
        if v.is_finite() && v > 0.0 {
            v.clamp(MIN_UV_SCALE, MAX_UV_EXTENT)
        } else {
            1.0
        }
    };
    [
        offset(uv_rect[0]),
        offset(uv_rect[1]),
        scale(uv_rect[2]),
        scale(uv_rect[3]),
    ]
}

/// Contain the already composed frame, including the user's previous crop
/// and margins. Reapplying the media's fit options would crop it twice.
/// Work in physical pixels and round once to avoid repeated resize drift.
pub(super) fn frozen_viewport(frame: (i32, i32), window: (i32, i32)) -> Option<[i32; 4]> {
    let (fw, fh) = frame;
    let (w, h) = window;
    if fw <= 0 || fh <= 0 || w <= 0 || h <= 0 {
        return None;
    }
    // i64 covers two positive i32 dimensions plus half a divisor.
    let scaled = |length: i32, numerator: i32, denominator: i32, limit: i32| {
        ((i64::from(length) * i64::from(numerator) + i64::from(denominator) / 2)
            / i64::from(denominator))
        .clamp(1, i64::from(limit)) as i32
    };
    let width = scaled(h, fw, fh, w);
    let height = scaled(w, fh, fw, h);
    (width != w || height != h).then_some([(w - width) / 2, (h - height) / 2, width, height])
}

#[cfg(test)]
mod frozen_tests {
    use super::frozen_viewport;

    #[test]
    fn rotation_preserves_the_complete_last_texture() {
        let frame = (640, 480);
        assert_eq!(frozen_viewport(frame, (480, 640)), Some([0, 140, 480, 360]));
        assert_eq!(
            frozen_viewport(frame, (1200, 450)),
            Some([300, 0, 600, 450])
        );
        assert_eq!(frozen_viewport(frame, (801, 533)), Some([45, 0, 711, 533]));
        assert_eq!(frozen_viewport(frame, (1280, 960)), None);
        assert_eq!(frozen_viewport(frame, frame), None);
    }

    #[test]
    fn extreme_ratios_never_overflow_or_hide_the_frame() {
        assert_eq!(frozen_viewport((1, i32::MAX), (5, 2)), Some([2, 0, 1, 2]));
        assert_eq!(frozen_viewport((i32::MAX, 1), (2, 5)), Some([0, 2, 2, 1]));
        assert_eq!(
            frozen_viewport((i32::MAX, i32::MAX), (i32::MAX, i32::MAX)),
            None
        );
        assert_eq!(frozen_viewport((1, 0), (1, 1)), None);
        assert_eq!(frozen_viewport((1, 1), (-1, 1)), None);
    }
}
