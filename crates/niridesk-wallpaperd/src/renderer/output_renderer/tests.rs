//! Unit tests for `output_renderer` dimension guards, finite-float sanitization helpers, and
//! pure-CPU `OutputSurfaceRenderer` snapshot/rollback/resize/upload/present guard paths.
//!
//! Runs purely on CPU without requiring an active Wayland display or EGL/GLES context.

use std::ffi::c_void;
use std::ptr;

use super::OutputSurfaceRenderer;
use super::validation::{
    checked_sample_rgba_len, clamp_viewport_size, is_valid_rgba_image, sanitize_fade_mix,
    sanitize_rgb, sanitize_uv_rect,
};
use crate::ffi::egl;
use crate::fit::FitDisplayOptions;
use crate::image_decode::DecodedImage;
use crate::renderer::egl_state::EglState;
use crate::renderer::gl_programs::RenderError;
use crate::renderer::render_target::{RenderTarget, StaticTexture};

fn dummy_renderer(
    width: i32,
    height: i32,
    prev_target: Option<RenderTarget>,
    curr_target: Option<RenderTarget>,
    has_prev_frame: bool,
    has_curr_frame: bool,
) -> OutputSurfaceRenderer {
    OutputSurfaceRenderer {
        wl_egl_window: ptr::null_mut(),
        egl_surface: egl::EGL_NO_SURFACE,
        width,
        height,
        prev_target,
        curr_target,
        has_prev_frame,
        has_curr_frame,
        static_texture: None,
        held_texture: None,
    }
}

fn synthetic_target(fbo: u32, tex: u32) -> RenderTarget {
    RenderTarget {
        fbo,
        tex,
        width: 1920,
        height: 1080,
    }
}

fn synthetic_egl() -> EglState {
    EglState {
        display: egl::EGL_NO_DISPLAY,
        config: ptr::null_mut(),
        context: egl::EGL_NO_CONTEXT,
        wl_display_ptr: ptr::null_mut(),
        gles_dl_handle: ptr::null_mut(),
        programs: None,
        egl_major: 0,
        egl_minor: 0,
    }
}

#[test]
fn release_and_clear_retain_gl_handles_when_surface_missing_or_make_current_fails() {
    let mut egl = synthetic_egl();

    // Missing EGLSurface: handles must stay stored so a valid context can destroy them later.
    let mut no_surface = dummy_renderer(1920, 1080, Some(synthetic_target(11, 101)), None, true, false);
    no_surface.static_texture = Some(StaticTexture {
        tex: 202,
        width: 64,
        height: 64,
    });
    no_surface.release_previous_target(&mut egl);
    assert!(!no_surface.has_prev_frame());
    assert!(no_surface.has_prev_target());
    assert_eq!(no_surface.prev_target.as_ref().map(|t| (t.fbo, t.tex)), Some((11, 101)));

    no_surface.clear_static_texture(&mut egl);
    assert_eq!(no_surface.static_texture.as_ref().map(|s| s.tex), Some(202));

    // Non-null surface with EGL_NO_DISPLAY forces `egl.make_current` to fail with `EGL_BAD_DISPLAY`.
    let mut bad_ctx = dummy_renderer(1920, 1080, Some(synthetic_target(33, 303)), None, true, false);
    bad_ctx.egl_surface = ptr::dangling_mut::<c_void>();
    bad_ctx.static_texture = Some(StaticTexture {
        tex: 404,
        width: 32,
        height: 32,
    });
    bad_ctx.release_previous_target(&mut egl);
    assert!(!bad_ctx.has_prev_frame());
    assert!(bad_ctx.has_prev_target());
    assert_eq!(bad_ctx.prev_target.as_ref().map(|t| (t.fbo, t.tex)), Some((33, 303)));

    bad_ctx.clear_static_texture(&mut egl);
    assert_eq!(bad_ctx.static_texture.as_ref().map(|s| s.tex), Some(404));

    // Zero texture handle owns no GL resource and may be cleared without a live context.
    bad_ctx.static_texture = Some(StaticTexture {
        tex: 0,
        width: 32,
        height: 32,
    });
    bad_ctx.clear_static_texture(&mut egl);
    assert!(bad_ctx.static_texture.is_none());

    // Calling `clear_static_texture` or `release_previous_target` when empty must not call `make_current`.
    bad_ctx.has_prev_frame = true;
    bad_ctx.prev_target = None;
    bad_ctx.release_previous_target(&mut egl);
    assert!(!bad_ctx.has_prev_frame());
    bad_ctx.clear_static_texture(&mut egl);
    assert!(bad_ctx.static_texture.is_none());

    // `destroy` with `EGL_NO_SURFACE` and null `wl_egl_window` is a safe no-op without GL calls.
    no_surface.destroy(&mut egl);
    assert_eq!(no_surface.egl_surface(), egl::EGL_NO_SURFACE);
    assert!(no_surface.wl_egl_window.is_null());
}

#[test]
fn resize_guards_noop_and_keeps_previous_dimensions_on_error() {
    let mut egl = synthetic_egl();

    // Missing `wl_egl_window` is a safe no-op even if `egl_surface` is non-null.
    let mut no_win = dummy_renderer(1920, 1080, None, Some(synthetic_target(22, 202)), false, true);
    no_win.egl_surface = ptr::dangling_mut::<c_void>();
    assert!(no_win.resize(&mut egl, 3840, 2160).is_ok());
    assert_eq!(no_win.physical_size(), (1920, 1080));

    // Missing `egl_surface` is a safe no-op even if `wl_egl_window` is non-null.
    let mut no_surf = dummy_renderer(1920, 1080, None, Some(synthetic_target(22, 202)), false, true);
    no_surf.wl_egl_window = ptr::dangling_mut::<egl::wl_egl_window>();
    assert!(no_surf.resize(&mut egl, 3840, 2160).is_ok());
    assert_eq!(no_surf.physical_size(), (1920, 1080));

    // Same physical size (including after clamping) short-circuits before `egl.make_current`.
    let mut same_min = dummy_renderer(1, 1, None, None, false, false);
    same_min.wl_egl_window = ptr::dangling_mut::<egl::wl_egl_window>();
    same_min.egl_surface = ptr::dangling_mut::<c_void>();
    assert!(same_min.resize(&mut egl, 0, -42).is_ok());
    assert!(same_min.resize(&mut egl, i32::MIN, 1).is_ok());
    assert_eq!(same_min.physical_size(), (1, 1));

    let mut same_max = dummy_renderer(16_384, 16_384, None, None, false, false);
    same_max.wl_egl_window = ptr::dangling_mut::<egl::wl_egl_window>();
    same_max.egl_surface = ptr::dangling_mut::<c_void>();
    assert!(same_max.resize(&mut egl, 16_385, i32::MAX).is_ok());
    assert_eq!(same_max.physical_size(), (16_384, 16_384));

    // Actual size change enters resize body; `egl.make_current` fails before `wl_egl_window_resize`.
    let mut r = dummy_renderer(
        1920,
        1080,
        Some(synthetic_target(11, 101)),
        Some(synthetic_target(22, 202)),
        false,
        true,
    );
    r.wl_egl_window = ptr::dangling_mut::<egl::wl_egl_window>();
    r.egl_surface = ptr::dangling_mut::<c_void>();

    let err = r.resize(&mut egl, 3840, 2160);
    assert!(matches!(err, Err(RenderError::Egl { op: "eglMakeCurrent", .. })));
    assert_eq!(r.physical_size(), (1920, 1080));
    assert_eq!(r.curr_target.as_ref().map(|t| (t.width, t.height)), Some((1920, 1080)));
    assert_eq!(r.prev_target.as_ref().map(|t| (t.width, t.height)), Some((1920, 1080)));
}

#[test]
fn validates_rgba_upload_dimensions_and_byte_length() {
    assert!(is_valid_rgba_image(1, 1, 4));
    assert!(is_valid_rgba_image(16_384, 1, 16_384 * 4));
    assert!(is_valid_rgba_image(1, 16_384, 16_384 * 4));
    assert!(is_valid_rgba_image(3840, 2160, 3840 * 2160 * 4));

    // Exact MAX_UPLOAD_PIXELS (64 Mi pixels = 256 MiB RGBA8) boundaries in both orientations.
    assert!(is_valid_rgba_image(8_192, 8_192, 8_192 * 8_192 * 4));
    assert!(is_valid_rgba_image(16_384, 4_096, 16_384 * 4_096 * 4));
    assert!(is_valid_rgba_image(4_096, 16_384, 4_096 * 16_384 * 4));
    assert!(!is_valid_rgba_image(8_193, 8_192, 8_193 * 8_192 * 4));
    assert!(!is_valid_rgba_image(8_192, 8_193, 8_192 * 8_193 * 4));
    assert!(!is_valid_rgba_image(16_384, 4_097, 16_384 * 4_097 * 4));
    assert!(!is_valid_rgba_image(4_097, 16_384, 4_097 * 16_384 * 4));
    // Exact 64 Mi pixels with one edge exceeding MAX_UPLOAD_DIMENSION (16_384) must still fail.
    assert!(!is_valid_rgba_image(32_768, 2_048, 32_768 * 2_048 * 4));
    assert!(!is_valid_rgba_image(2_048, 32_768, 2_048 * 32_768 * 4));
    // Byte-length off-by-one at max boundary.
    assert!(!is_valid_rgba_image(8_192, 8_192, 8_192 * 8_192 * 4 - 1));
    assert!(!is_valid_rgba_image(8_192, 8_192, 8_192 * 8_192 * 4 + 1));

    // Zero, over-edge, overflow, and byte-length mismatches.
    assert!(!is_valid_rgba_image(0, 0, 0));
    assert!(!is_valid_rgba_image(0, 10, 0));
    assert!(!is_valid_rgba_image(10, 0, 0));
    assert!(!is_valid_rgba_image(16_385, 0, 0));
    assert!(!is_valid_rgba_image(0, 16_385, 0));
    assert!(!is_valid_rgba_image(16_385, 1, 16_385 * 4));
    assert!(!is_valid_rgba_image(1, 16_385, 16_385 * 4));
    assert!(!is_valid_rgba_image(16_384, 16_384, 16_384 * 16_384 * 4));
    assert!(!is_valid_rgba_image(u32::MAX, 1, 0));
    assert!(!is_valid_rgba_image(1, u32::MAX, 0));
    assert!(!is_valid_rgba_image(u32::MAX, 2, 0));
    assert!(!is_valid_rgba_image(u32::MAX, 16_384, usize::MAX));
    assert!(!is_valid_rgba_image(u32::MAX, u32::MAX, usize::MAX));
    assert!(!is_valid_rgba_image(1, 1, usize::MAX));
    assert!(!is_valid_rgba_image(1, 1, usize::MAX - 3));
    assert!(!is_valid_rgba_image(2, 2, 0));
    assert!(!is_valid_rgba_image(2, 2, 15));
    assert!(!is_valid_rgba_image(2, 2, 17));
    assert!(!is_valid_rgba_image(2, 2, 20));
}

#[test]
fn validates_sample_readback_dimensions() {
    assert_eq!(checked_sample_rgba_len(1, 1), Some(4));
    assert_eq!(checked_sample_rgba_len(3, 7), Some(84));
    assert_eq!(checked_sample_rgba_len(64, 36), Some(64 * 36 * 4));
    assert_eq!(checked_sample_rgba_len(1024, 1), Some(1024 * 4));
    assert_eq!(checked_sample_rgba_len(1, 1024), Some(1024 * 4));
    assert_eq!(checked_sample_rgba_len(1023, 1024), Some(1023 * 1024 * 4));
    assert_eq!(checked_sample_rgba_len(1024, 1024), Some(1024 * 1024 * 4));

    for (w, h) in [
        (0, 0),
        (0, 36),
        (64, 0),
        (0, -1),
        (-1, 0),
        (-1, -1),
        (-1, 36),
        (64, -1),
        (i32::MIN, 36),
        (64, i32::MIN),
        (i32::MIN, i32::MIN),
        (1025, 0),
        (0, 1025),
        (1025, 36),
        (36, 1025),
        (1024, 1025),
        (1025, 1024),
        (1025, 1025),
        (i32::MAX, 1),
        (1, i32::MAX),
        (i32::MAX, i32::MAX),
    ] {
        assert_eq!(checked_sample_rgba_len(w, h), None, "expected None for ({w}, {h})");
    }
}

#[test]
fn clamps_viewport_dimensions_preventing_zero_and_overflow() {
    assert_eq!(clamp_viewport_size(0, 0), (1, 1));
    assert_eq!(clamp_viewport_size(0, 1), (1, 1));
    assert_eq!(clamp_viewport_size(1, 0), (1, 1));
    assert_eq!(clamp_viewport_size(1, 1), (1, 1));
    assert_eq!(clamp_viewport_size(-64, 1080), (1, 1080));
    assert_eq!(clamp_viewport_size(1920, -1), (1920, 1));
    assert_eq!(clamp_viewport_size(i32::MIN, i32::MIN), (1, 1));
    assert_eq!(clamp_viewport_size(3840, 2160), (3840, 2160));
    assert_eq!(clamp_viewport_size(16_383, 16_384), (16_383, 16_384));
    assert_eq!(clamp_viewport_size(16_384, 16_384), (16_384, 16_384));
    assert_eq!(clamp_viewport_size(16_385, 16_384), (16_384, 16_384));
    assert_eq!(clamp_viewport_size(16_384, 16_385), (16_384, 16_384));
    assert_eq!(clamp_viewport_size(16_385, 0), (16_384, 1));
    assert_eq!(clamp_viewport_size(0, 16_385), (1, 16_384));
    assert_eq!(clamp_viewport_size(-1, 16_385), (1, 16_384));
    assert_eq!(clamp_viewport_size(i32::MAX, i32::MIN), (16_384, 1));
    assert_eq!(clamp_viewport_size(i32::MAX, i32::MAX), (16_384, 16_384));
    assert_eq!(clamp_viewport_size(i32::MIN, i32::MAX), (1, 16_384));

    // Clamping must be idempotent across all boundary extremes.
    for &(w, h) in &[
        (i32::MIN, i32::MAX),
        (0, 16_385),
        (1920, 1080),
        (16_385, 16_385),
    ] {
        let once = clamp_viewport_size(w, h);
        assert_eq!(clamp_viewport_size(once.0, once.1), once);
    }
}

#[test]
fn sanitizes_fade_mix_across_non_finite_subnormals_and_bounds() {
    let qnan_neg = f32::from_bits(0xFFC0_0001);
    let snan_pos = f32::from_bits(0x7F80_0001);
    let snan_neg = f32::from_bits(0xFF80_0001);
    let pos_subnormal = f32::from_bits(1);
    let max_subnormal = f32::from_bits(0x007F_FFFF);
    let neg_subnormal = -f32::from_bits(1);

    assert_eq!(sanitize_fade_mix(f32::NAN), 1.0);
    assert_eq!(sanitize_fade_mix(-f32::NAN), 1.0);
    assert_eq!(sanitize_fade_mix(qnan_neg), 1.0);
    assert_eq!(sanitize_fade_mix(snan_pos), 1.0);
    assert_eq!(sanitize_fade_mix(snan_neg), 1.0);
    assert_eq!(sanitize_fade_mix(f32::INFINITY), 1.0);
    assert_eq!(sanitize_fade_mix(f32::NEG_INFINITY), 0.0);
    assert_eq!(sanitize_fade_mix(f32::MIN), 0.0);
    assert_eq!(sanitize_fade_mix(-0.5), 0.0);
    assert_eq!(sanitize_fade_mix(-f32::MIN_POSITIVE), 0.0);
    assert_eq!(sanitize_fade_mix(neg_subnormal), 0.0);
    assert_eq!(sanitize_fade_mix(-0.0), 0.0);
    assert_eq!(sanitize_fade_mix(0.0), 0.0);
    assert_eq!(sanitize_fade_mix(pos_subnormal), pos_subnormal);
    assert_eq!(sanitize_fade_mix(max_subnormal), max_subnormal);
    assert_eq!(sanitize_fade_mix(f32::MIN_POSITIVE), f32::MIN_POSITIVE);
    assert_eq!(sanitize_fade_mix(0.42), 0.42);
    assert_eq!(sanitize_fade_mix(1.0 - f32::EPSILON), 1.0 - f32::EPSILON);
    assert_eq!(sanitize_fade_mix(1.0), 1.0);
    assert_eq!(sanitize_fade_mix(1.0 + f32::EPSILON), 1.0);
    assert_eq!(sanitize_fade_mix(1.5), 1.0);
    assert_eq!(sanitize_fade_mix(f32::MAX), 1.0);

    for v in [
        f32::NAN,
        snan_pos,
        snan_neg,
        f32::INFINITY,
        f32::NEG_INFINITY,
        f32::MIN,
        neg_subnormal,
        pos_subnormal,
        f32::MAX,
    ] {
        let out = sanitize_fade_mix(v);
        assert!(out.is_finite() && (0.0..=1.0).contains(&out));
    }
}

#[test]
fn sanitizes_rgb_channels_independently_against_non_finite_and_out_of_range() {
    let qnan_neg = f32::from_bits(0xFFC0_0001);
    let snan_pos = f32::from_bits(0x7F80_0001);
    let neg_subnormal = -f32::from_bits(1);
    let max_subnormal = f32::from_bits(0x007F_FFFF);

    // Note intentional contract difference vs `sanitize_fade_mix`: non-finite RGB channels
    // (including `+INFINITY`) map to `0.0`, while fade mix maps `NaN`/`+INFINITY` to `1.0`.
    assert_eq!(sanitize_rgb((f32::NAN, -0.2, 2.5)), (0.0, 0.0, 1.0));
    assert_eq!(sanitize_rgb((0.25, f32::INFINITY, 0.75)), (0.25, 0.0, 0.75));
    assert_eq!(sanitize_rgb((f32::NEG_INFINITY, qnan_neg, f32::MAX)), (0.0, 0.0, 1.0));
    assert_eq!(sanitize_rgb((snan_pos, neg_subnormal, max_subnormal)), (0.0, 0.0, max_subnormal));
    assert_eq!(sanitize_rgb((f32::MIN, -1e-7, 1.0 + f32::EPSILON)), (0.0, 0.0, 1.0));
    assert_eq!(sanitize_rgb((0.0, 0.5, 1.0)), (0.0, 0.5, 1.0));
    assert_eq!(sanitize_rgb((-0.0, -f32::MIN_POSITIVE, f32::INFINITY)), (0.0, 0.0, 0.0));
    assert_eq!(
        sanitize_rgb((f32::MIN_POSITIVE, 0.125, 1.0 - f32::EPSILON)),
        (f32::MIN_POSITIVE, 0.125, 1.0 - f32::EPSILON)
    );
    assert_eq!(
        sanitize_rgb((f32::NAN, f32::INFINITY, f32::NEG_INFINITY)),
        (0.0, 0.0, 0.0)
    );
}

#[test]
fn sanitizes_uv_rect_offsets_and_strictly_positive_scales() {
    let qnan_neg = f32::from_bits(0xFFC0_0001);
    let snan_pos = f32::from_bits(0x7F80_0001);
    let tiny_subnormal = f32::from_bits(1);
    let max_subnormal = f32::from_bits(0x007F_FFFF);
    let neg_subnormal = -f32::from_bits(1);

    assert_eq!(
        sanitize_uv_rect([f32::NAN, -250.0, 0.0, f32::INFINITY]),
        [0.0, -100.0, 1.0, 1.0]
    );
    assert_eq!(
        sanitize_uv_rect([f32::INFINITY, 250.0, -2.0, 1e-12]),
        [0.0, 100.0, 1.0, 1e-6]
    );
    assert_eq!(
        sanitize_uv_rect([f32::NEG_INFINITY, qnan_neg, f32::NAN, f32::NEG_INFINITY]),
        [0.0, 0.0, 1.0, 1.0]
    );
    assert_eq!(
        sanitize_uv_rect([snan_pos, neg_subnormal, snan_pos, neg_subnormal]),
        [0.0, neg_subnormal, 1.0, 1.0]
    );
    assert_eq!(
        sanitize_uv_rect([f32::MIN, f32::MAX, -0.0, qnan_neg]),
        [-100.0, 100.0, 1.0, 1.0]
    );
    assert_eq!(
        sanitize_uv_rect([-100.0 - 1e-4, 100.0 + 1e-4, tiny_subnormal, max_subnormal]),
        [-100.0, 100.0, 1e-6, 1e-6]
    );
    assert_eq!(
        sanitize_uv_rect([-100.0, 100.0, f32::MIN_POSITIVE, 9.999e-7]),
        [-100.0, 100.0, 1e-6, 1e-6]
    );
    assert_eq!(
        sanitize_uv_rect([-0.1, 0.25, 1e-6, 100.0]),
        [-0.1, 0.25, 1e-6, 100.0]
    );
    assert_eq!(
        sanitize_uv_rect([-0.1, 0.25, 100.0 + 1e-4, f32::MAX]),
        [-0.1, 0.25, 100.0, 100.0]
    );
    assert_eq!(
        sanitize_uv_rect([0.0, max_subnormal, 1.2, 0.8]),
        [0.0, max_subnormal, 1.2, 0.8]
    );
    assert_eq!(
        sanitize_uv_rect([0.0, 0.0, f32::MIN, -1e-6]),
        [0.0, 0.0, 1.0, 1.0]
    );

    // Every sanitized UV rect must keep finite offsets in [-100, 100] and positive scales in [1e-6, 100].
    for rect in [
        [f32::NAN, f32::INFINITY, f32::NEG_INFINITY, 0.0],
        [snan_pos, qnan_neg, -f32::MIN_POSITIVE, tiny_subnormal],
        [f32::MIN, f32::MAX, f32::MIN, f32::MAX],
    ] {
        let out = sanitize_uv_rect(rect);
        assert!(out[0].is_finite() && (-100.0..=100.0).contains(&out[0]));
        assert!(out[1].is_finite() && (-100.0..=100.0).contains(&out[1]));
        assert!(out[2].is_finite() && (1e-6..=100.0).contains(&out[2]));
        assert!(out[3].is_finite() && (1e-6..=100.0).contains(&out[3]));
    }
}

#[test]
fn output_surface_renderer_accessors_snapshot_and_rollback_state_machine() {
    let mut egl = synthetic_egl();
    let mut r = dummy_renderer(
        2560,
        1440,
        Some(synthetic_target(11, 101)),
        Some(synthetic_target(22, 202)),
        true,
        false,
    );
    assert_eq!(r.egl_surface(), egl::EGL_NO_SURFACE);
    assert_eq!(r.physical_size(), (2560, 1440));
    assert!(r.has_prev_frame());
    assert!(!r.has_curr_frame());
    assert!(r.has_prev_target());

    // Snapshot returns Ok(false) when `has_curr_frame` is false or surface is absent.
    assert_eq!(r.snapshot_current_to_previous(&mut egl).ok(), Some(false));
    r.egl_surface = ptr::dangling_mut::<c_void>();
    assert_eq!(r.snapshot_current_to_previous(&mut egl).ok(), Some(false));

    // When `has_curr_frame` is true and surface is absent, snapshot returns Ok(false) without mutating.
    let mut no_surf_snap = dummy_renderer(
        1920,
        1080,
        Some(synthetic_target(1, 10)),
        Some(synthetic_target(2, 20)),
        false,
        true,
    );
    assert_eq!(no_surf_snap.snapshot_current_to_previous(&mut egl).ok(), Some(false));
    assert!(!no_surf_snap.has_prev_frame());
    assert!(no_surf_snap.has_curr_frame());

    // When `has_curr_frame` is true and `make_current` fails, snapshot returns Err and keeps state intact.
    no_surf_snap.egl_surface = ptr::dangling_mut::<c_void>();
    assert!(matches!(
        no_surf_snap.snapshot_current_to_previous(&mut egl),
        Err(RenderError::Egl { op: "eglMakeCurrent", .. })
    ));
    assert!(!no_surf_snap.has_prev_frame());
    assert!(no_surf_snap.has_curr_frame());
    assert_eq!(no_surf_snap.prev_target.as_ref().map(|t| t.fbo), Some(1));
    assert_eq!(no_surf_snap.curr_target.as_ref().map(|t| t.fbo), Some(2));

    // Rollback swaps prev_target <-> curr_target and flips frame flags atomically.
    r.rollback_snapshot_on_error();
    assert!(!r.has_prev_frame());
    assert!(r.has_curr_frame());
    assert!(r.has_prev_target());
    assert_eq!(r.curr_target.as_ref().map(|t| (t.fbo, t.tex)), Some((11, 101)));
    assert_eq!(r.prev_target.as_ref().map(|t| (t.fbo, t.tex)), Some((22, 202)));

    // Calling rollback a second time is a no-op because has_curr_frame is already true.
    r.rollback_snapshot_on_error();
    assert!(!r.has_prev_frame());
    assert!(r.has_curr_frame());
    assert_eq!(r.curr_target.as_ref().map(|t| (t.fbo, t.tex)), Some((11, 101)));
    assert_eq!(r.prev_target.as_ref().map(|t| (t.fbo, t.tex)), Some((22, 202)));

    // Rollback when prev_target is Some and curr_target is None restores curr_target cleanly.
    let mut only_prev = dummy_renderer(1920, 1080, Some(synthetic_target(7, 70)), None, true, false);
    only_prev.rollback_snapshot_on_error();
    assert!(!only_prev.has_prev_frame());
    assert!(only_prev.has_curr_frame());
    assert!(!only_prev.has_prev_target());
    assert_eq!(only_prev.curr_target.as_ref().map(|t| (t.fbo, t.tex)), Some((7, 70)));

    // Inconsistent synthetic state (`has_prev_frame = true`, `prev_target = None`):
    // `rollback_snapshot_on_error` clears `has_prev_frame` and never sets `has_curr_frame = true`.
    let mut inconsistent = dummy_renderer(1920, 1080, None, None, true, false);
    inconsistent.rollback_snapshot_on_error();
    assert!(!inconsistent.has_prev_frame());
    assert!(!inconsistent.has_curr_frame());
    assert!(inconsistent.curr_target.is_none());

    let mut only_curr = dummy_renderer(1920, 1080, None, Some(synthetic_target(9, 90)), true, false);
    only_curr.rollback_snapshot_on_error();
    assert!(!only_curr.has_prev_frame());
    assert!(!only_curr.has_curr_frame());
    assert_eq!(only_curr.curr_target.as_ref().map(|t| t.fbo), Some(9));
    assert!(only_curr.prev_target.is_none());

    // Both frames present: rollback must NOT clobber the active transition.
    let mut both = dummy_renderer(
        1920,
        1080,
        Some(synthetic_target(3, 30)),
        Some(synthetic_target(4, 40)),
        true,
        true,
    );
    both.rollback_snapshot_on_error();
    assert!(both.has_prev_frame());
    assert!(both.has_curr_frame());
    assert_eq!(both.prev_target.as_ref().map(|t| t.fbo), Some(3));
    assert_eq!(both.curr_target.as_ref().map(|t| t.fbo), Some(4));

    // Neither frame present: rollback is a no-op.
    let mut empty = dummy_renderer(1920, 1080, None, None, false, false);
    assert!(!empty.has_prev_target());
    empty.rollback_snapshot_on_error();
    assert!(!empty.has_prev_frame());
    assert!(!empty.has_curr_frame());
    assert!(!empty.has_prev_target());
}

#[test]
fn passes_guard_invalid_images_missing_surfaces_and_failed_make_current() {
    let mut egl = synthetic_egl();
    let display = FitDisplayOptions::default();

    // Invalid image buffers fail with `InvalidImageBuffer` before EGL surface checks.
    let mut r = dummy_renderer(1920, 1080, None, Some(synthetic_target(1, 10)), false, false);
    for bad in [
        DecodedImage { width: 0, height: 0, rgba: vec![] },
        DecodedImage { width: 2, height: 2, rgba: vec![0; 15] },
        DecodedImage { width: 2, height: 2, rgba: vec![0; 17] },
        DecodedImage { width: 16_385, height: 1, rgba: vec![] },
        DecodedImage { width: 8_193, height: 8_192, rgba: vec![] },
    ] {
        let err = r.upload_static_image(&mut egl, &bad);
        assert!(matches!(
            err,
            Err(RenderError::InvalidImageBuffer { width, height, bytes })
            if width == bad.width && height == bad.height && bytes == bad.rgba.len()
        ));
    }

    // Valid image without EGLSurface returns `RenderError::Egl { op: "upload_static_image", .. }`.
    let good = DecodedImage {
        width: 2,
        height: 2,
        rgba: vec![255; 16],
    };
    assert!(matches!(
        r.upload_static_image(&mut egl, &good),
        Err(RenderError::Egl { op: "upload_static_image", .. })
    ));

    // Existing static texture stays untouched when `upload_static_image` fails in `make_current`.
    r.static_texture = Some(StaticTexture { tex: 55, width: 4, height: 4 });
    r.egl_surface = ptr::dangling_mut::<c_void>();
    assert!(matches!(
        r.upload_static_image(&mut egl, &good),
        Err(RenderError::Egl { op: "eglMakeCurrent", .. })
    ));
    assert_eq!(r.static_texture.as_ref().map(|s| s.tex), Some(55));

    // `render_static_into_curr`: no surface -> Ok(false); no static texture -> Ok(false); make_current fail -> Err.
    let mut no_surf = dummy_renderer(1920, 1080, None, Some(synthetic_target(1, 10)), false, false);
    no_surf.static_texture = Some(StaticTexture { tex: 77, width: 8, height: 8 });
    assert_eq!(no_surf.render_static_into_curr(&mut egl, &display).ok(), Some(false));
    no_surf.static_texture = None;
    no_surf.egl_surface = ptr::dangling_mut::<c_void>();
    assert_eq!(no_surf.render_static_into_curr(&mut egl, &display).ok(), Some(false));
    assert!(matches!(
        r.render_static_into_curr(&mut egl, &display),
        Err(RenderError::Egl { op: "eglMakeCurrent", .. })
    ));
    assert!(!r.has_curr_frame());

    // `sample_curr_target_rgba` guards invalid dims, missing frame, missing surface, missing target, and EGL failure.
    r.has_curr_frame = true;
    for (w, h) in [(0, 1), (-4, 4), (1025, 16), (i32::MIN, i32::MAX)] {
        assert_eq!(r.sample_curr_target_rgba(&mut egl, w, h), None);
    }
    assert_eq!(r.sample_curr_target_rgba(&mut egl, 64, 36), None);
    r.has_curr_frame = false;
    assert_eq!(r.sample_curr_target_rgba(&mut egl, 64, 36), None);
    r.has_curr_frame = true;
    r.curr_target = None;
    assert_eq!(r.sample_curr_target_rgba(&mut egl, 64, 36), None);
    no_surf.has_curr_frame = true;
    assert_eq!(no_surf.sample_curr_target_rgba(&mut egl, 64, 36), None);
    no_surf.egl_surface = egl::EGL_NO_SURFACE;
    assert_eq!(no_surf.sample_curr_target_rgba(&mut egl, 64, 36), None);

    // `present` with missing surface returns Ok(()) even for non-finite mix / RGB; bad EGL returns Err.
    assert!(no_surf.present(&mut egl, f32::NAN, (f32::INFINITY, -1.0, f32::NAN), None).is_ok());
    assert!(matches!(
        r.present(&mut egl, 0.5, (0.0, 0.0, 0.0), None),
        Err(RenderError::Egl { op: "eglMakeCurrent", .. })
    ));
}

#[test]
fn managed_rollback_retains_old_texture_for_later_scale_changes() {
    let mut egl = synthetic_egl();
    let mut renderer = dummy_renderer(640, 480, None, None, false, true);
    let texture = |tex| {
        Some(StaticTexture {
            tex,
            width: 640,
            height: 480,
        })
    };
    assert!(!renderer.hold_texture(true));
    renderer.static_texture = texture(1);
    assert!(renderer.hold_texture(true));
    renderer.static_texture = texture(2);
    assert!(!renderer.hold_texture(false));
    renderer.finish_texture(&mut egl, false);
    assert_eq!(renderer.static_texture.as_ref().map(|v| v.tex), Some(1));
    // No EGL context is available here. Preserve the other handle for
    // teardown and refuse another reservation until it is released.
    assert_eq!(renderer.held_texture.as_ref().map(|v| v.tex), Some(2));
    assert!(!renderer.hold_texture(true));
    renderer.held_texture = None;
    assert!(renderer.hold_texture(true));
    renderer.static_texture = texture(3);
    renderer.finish_texture(&mut egl, true);
    assert_eq!(renderer.static_texture.as_ref().map(|v| v.tex), Some(3));
    assert_eq!(renderer.held_texture.as_ref().map(|v| v.tex), Some(1));
    assert!(!renderer.can_present_image(&egl, 640, 480));
    assert!(!renderer.pass_succeeded(&mut egl));
    renderer.discard_uninstalled_frame();
    assert!(!renderer.has_curr_frame() && !renderer.has_prev_frame());
}
