//! Unit tests for `output_renderer` dimension guards, finite-float sanitization helpers, and
//! pure-CPU `OutputSurfaceRenderer` snapshot rollback state transitions.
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
use crate::renderer::egl_state::EglState;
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
}

#[test]
fn resize_keeps_previous_dimensions_when_make_current_fails() {
    let mut egl = synthetic_egl();
    let mut r = dummy_renderer(
        1920,
        1080,
        Some(synthetic_target(11, 101)),
        Some(synthetic_target(22, 202)),
        false,
        true,
    );
    // Non-null sentinels enter the resize body; `egl.make_current` fails before `wl_egl_window_resize`.
    r.wl_egl_window = ptr::dangling_mut::<egl::wl_egl_window>();
    r.egl_surface = ptr::dangling_mut::<c_void>();

    let err = r.resize(&mut egl, 3840, 2160);
    assert!(err.is_err());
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

    // Exact MAX_UPLOAD_PIXELS (64 Mi pixels = 256 MiB RGBA8) boundaries.
    assert!(is_valid_rgba_image(8_192, 8_192, 8_192 * 8_192 * 4));
    assert!(is_valid_rgba_image(16_384, 4_096, 16_384 * 4_096 * 4));
    assert!(!is_valid_rgba_image(8_193, 8_192, 8_193 * 8_192 * 4));
    assert!(!is_valid_rgba_image(16_384, 4_097, 16_384 * 4_097 * 4));

    // Zero, over-edge, overflow, and byte-length mismatches.
    assert!(!is_valid_rgba_image(0, 0, 0));
    assert!(!is_valid_rgba_image(0, 10, 0));
    assert!(!is_valid_rgba_image(10, 0, 0));
    assert!(!is_valid_rgba_image(16_385, 1, 16_385 * 4));
    assert!(!is_valid_rgba_image(1, 16_385, 16_385 * 4));
    assert!(!is_valid_rgba_image(16_384, 16_384, 16_384 * 16_384 * 4));
    assert!(!is_valid_rgba_image(u32::MAX, 1, 0));
    assert!(!is_valid_rgba_image(1, u32::MAX, 0));
    assert!(!is_valid_rgba_image(u32::MAX, u32::MAX, usize::MAX));
    assert!(!is_valid_rgba_image(2, 2, 0));
    assert!(!is_valid_rgba_image(2, 2, 15));
    assert!(!is_valid_rgba_image(2, 2, 17));
    assert!(!is_valid_rgba_image(2, 2, 20));
}

#[test]
fn validates_sample_readback_dimensions() {
    assert_eq!(checked_sample_rgba_len(1, 1), Some(4));
    assert_eq!(checked_sample_rgba_len(64, 36), Some(64 * 36 * 4));
    assert_eq!(checked_sample_rgba_len(1024, 1), Some(1024 * 4));
    assert_eq!(checked_sample_rgba_len(1, 1024), Some(1024 * 4));
    assert_eq!(checked_sample_rgba_len(1024, 1024), Some(1024 * 1024 * 4));

    assert_eq!(checked_sample_rgba_len(0, 0), None);
    assert_eq!(checked_sample_rgba_len(0, 36), None);
    assert_eq!(checked_sample_rgba_len(64, 0), None);
    assert_eq!(checked_sample_rgba_len(-1, 36), None);
    assert_eq!(checked_sample_rgba_len(64, -1), None);
    assert_eq!(checked_sample_rgba_len(i32::MIN, 36), None);
    assert_eq!(checked_sample_rgba_len(64, i32::MIN), None);
    assert_eq!(checked_sample_rgba_len(1025, 36), None);
    assert_eq!(checked_sample_rgba_len(36, 1025), None);
    assert_eq!(checked_sample_rgba_len(i32::MAX, i32::MAX), None);
}

#[test]
fn clamps_viewport_dimensions_preventing_zero_and_overflow() {
    assert_eq!(clamp_viewport_size(0, 0), (1, 1));
    assert_eq!(clamp_viewport_size(1, 1), (1, 1));
    assert_eq!(clamp_viewport_size(-64, 1080), (1, 1080));
    assert_eq!(clamp_viewport_size(1920, -1), (1920, 1));
    assert_eq!(clamp_viewport_size(i32::MIN, i32::MIN), (1, 1));
    assert_eq!(clamp_viewport_size(3840, 2160), (3840, 2160));
    assert_eq!(clamp_viewport_size(16_384, 16_384), (16_384, 16_384));
    assert_eq!(clamp_viewport_size(16_385, 16_384), (16_384, 16_384));
    assert_eq!(clamp_viewport_size(16_384, 16_385), (16_384, 16_384));
    assert_eq!(clamp_viewport_size(i32::MAX, 16_385), (16_384, 16_384));
    assert_eq!(clamp_viewport_size(i32::MIN, i32::MAX), (1, 16_384));
}

#[test]
fn sanitizes_fade_mix_across_non_finite_subnormals_and_bounds() {
    let neg_nan = f32::from_bits(0xFFC0_0001);
    let pos_subnormal = f32::from_bits(1);

    assert_eq!(sanitize_fade_mix(f32::NAN), 1.0);
    assert_eq!(sanitize_fade_mix(-f32::NAN), 1.0);
    assert_eq!(sanitize_fade_mix(neg_nan), 1.0);
    assert_eq!(sanitize_fade_mix(f32::INFINITY), 1.0);
    assert_eq!(sanitize_fade_mix(f32::NEG_INFINITY), 0.0);
    assert_eq!(sanitize_fade_mix(f32::MIN), 0.0);
    assert_eq!(sanitize_fade_mix(-0.5), 0.0);
    assert_eq!(sanitize_fade_mix(-0.0), 0.0);
    assert_eq!(sanitize_fade_mix(0.0), 0.0);
    assert_eq!(sanitize_fade_mix(pos_subnormal), pos_subnormal);
    assert_eq!(sanitize_fade_mix(f32::MIN_POSITIVE), f32::MIN_POSITIVE);
    assert_eq!(sanitize_fade_mix(0.42), 0.42);
    assert_eq!(sanitize_fade_mix(1.0 - f32::EPSILON), 1.0 - f32::EPSILON);
    assert_eq!(sanitize_fade_mix(1.0), 1.0);
    assert_eq!(sanitize_fade_mix(1.0 + f32::EPSILON), 1.0);
    assert_eq!(sanitize_fade_mix(1.5), 1.0);
    assert_eq!(sanitize_fade_mix(f32::MAX), 1.0);
}

#[test]
fn sanitizes_rgb_channels_independently_against_non_finite_and_out_of_range() {
    let neg_nan = f32::from_bits(0xFFC0_0001);
    assert_eq!(sanitize_rgb((f32::NAN, -0.2, 2.5)), (0.0, 0.0, 1.0));
    assert_eq!(sanitize_rgb((0.25, f32::INFINITY, 0.75)), (0.25, 0.0, 0.75));
    assert_eq!(sanitize_rgb((f32::NEG_INFINITY, neg_nan, f32::MAX)), (0.0, 0.0, 1.0));
    assert_eq!(sanitize_rgb((f32::MIN, -1e-7, 1.0 + f32::EPSILON)), (0.0, 0.0, 1.0));
    assert_eq!(sanitize_rgb((0.0, 0.5, 1.0)), (0.0, 0.5, 1.0));
    assert_eq!(
        sanitize_rgb((f32::MIN_POSITIVE, 0.125, 1.0 - f32::EPSILON)),
        (f32::MIN_POSITIVE, 0.125, 1.0 - f32::EPSILON)
    );
}

#[test]
fn sanitizes_uv_rect_offsets_and_strictly_positive_scales() {
    let neg_nan = f32::from_bits(0xFFC0_0001);
    let tiny_subnormal = f32::from_bits(1);

    assert_eq!(
        sanitize_uv_rect([f32::NAN, -250.0, 0.0, f32::INFINITY]),
        [0.0, -100.0, 1.0, 1.0]
    );
    assert_eq!(
        sanitize_uv_rect([f32::INFINITY, 250.0, -2.0, 1e-12]),
        [0.0, 100.0, 1.0, 1e-6]
    );
    assert_eq!(
        sanitize_uv_rect([f32::NEG_INFINITY, neg_nan, f32::NAN, f32::NEG_INFINITY]),
        [0.0, 0.0, 1.0, 1.0]
    );
    assert_eq!(
        sanitize_uv_rect([f32::MIN, f32::MAX, -0.0, neg_nan]),
        [-100.0, 100.0, 1.0, 1.0]
    );
    assert_eq!(
        sanitize_uv_rect([-100.0, 100.0, tiny_subnormal, 9.999e-7]),
        [-100.0, 100.0, 1e-6, 1e-6]
    );
    assert_eq!(
        sanitize_uv_rect([-0.1, 0.25, 1e-6, 100.0]),
        [-0.1, 0.25, 1e-6, 100.0]
    );
    assert_eq!(
        sanitize_uv_rect([-0.1, 0.25, 100.001, f32::MAX]),
        [-0.1, 0.25, 100.0, 100.0]
    );
    assert_eq!(
        sanitize_uv_rect([-0.1, 0.25, 1.2, 0.8]),
        [-0.1, 0.25, 1.2, 0.8]
    );
    assert_eq!(
        sanitize_uv_rect([0.0, 0.0, f32::MIN, -1e-6]),
        [0.0, 0.0, 1.0, 1.0]
    );
}

#[test]
fn output_surface_renderer_accessors_and_rollback_state_machine() {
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
