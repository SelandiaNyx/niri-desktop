//! Pure CPU unit tests for `gpu_pipeline::init_and_drop` validation, guards, and contracts.
//!
//! # Responsibilities
//! - Tests wallpaper dimension/buffer validation, edge luma permille quantization, and async PBO
//!   readback pending guards without requiring an EGL/GLES context.
//! - Verifies compile-time pipeline constants (`THEME_UBO_BYTES`, `COLOR_FIELD_BYTES`, `PBO_SLOTS`)
//!   and the shader uniform/UBO lookup contract consumed by `programs.rs`.
//!
//! # Non-Responsibilities
//! - Does NOT create GL contexts or exercise shader compilation (covered by nested smoke tests).

use niridesk_design::ThemeUniformBlock;
use niridesk_design::color_field::{ColorFieldFrame, SAMPLE_HEIGHT, SAMPLE_WIDTH};
use niridesk_ipc::stage::{StageDisplayPrefs, StageWallpaperFitMode};

use crate::shaders::{
    DUAL_KAWASE_DOWN_FS, DUAL_KAWASE_UP_FS, FULLSCREEN_QUAD_VS, RAIL_OPTICAL_STAGE_FS,
    WALLPAPER_COVER_FS,
};

use super::super::{COLOR_FIELD_BYTES, MAX_PILLS, PBO_SLOTS, THEME_UBO_BYTES};
use super::wallpaper_state::{
    WallpaperCommitTarget, edge_luma_p95_to_permille, pbo_readback_is_pending,
    reload_wallpaper_tx, validate_wallpaper_dims,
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
fn validate_wallpaper_dims_checks_exact_boundaries_and_error_variants() {
    // 1-byte-short boundaries across odd, small, and 4K resolutions.
    assert!(validate_wallpaper_dims(1, 2, 7).is_err());
    assert_eq!(validate_wallpaper_dims(1, 2, 8), Ok((1, 2)));
    assert!(validate_wallpaper_dims(3, 3, 35).is_err());
    assert_eq!(validate_wallpaper_dims(3, 3, 36), Ok((3, 3)));
    let uhd_bytes = 3840_usize * 2160 * 4;
    assert!(validate_wallpaper_dims(3840, 2160, uhd_bytes - 1).is_err());
    assert_eq!(validate_wallpaper_dims(3840, 2160, uhd_bytes), Ok((3840, 2160)));

    // Single-row / single-column wide and tall strips.
    assert_eq!(validate_wallpaper_dims(4096, 1, 4096 * 4), Ok((4096, 1)));
    assert_eq!(validate_wallpaper_dims(1, 4096, 4096 * 4), Ok((1, 4096)));

    // Zero dimension must always be rejected even when `byte_len` is huge.
    for (w, h, len) in [
        (0, 0, 0),
        (0, 0, 1024),
        (0, 1, 4),
        (1, 0, 4),
        (0, u32::MAX, usize::MAX),
        (u32::MAX, 0, usize::MAX),
    ] {
        assert!(
            validate_wallpaper_dims(w, h, len).is_err(),
            "zero dimension ({w}x{h}, len={len}) must fail"
        );
    }

    // Distinct error paths for width overflow, height overflow, and short buffers.
    let w_ovf = validate_wallpaper_dims((i32::MAX as u32) + 1, 1, usize::MAX).unwrap_err();
    assert!(w_ovf.contains("width overflows i32"), "unexpected: {w_ovf}");
    let h_ovf = validate_wallpaper_dims(1, (i32::MAX as u32) + 1, usize::MAX).unwrap_err();
    assert!(h_ovf.contains("height overflows i32"), "unexpected: {h_ovf}");
    let short_err = validate_wallpaper_dims(2, 2, 15).unwrap_err();
    assert!(
        short_err.contains("invalid wallpaper RGBA buffer dimensions"),
        "unexpected: {short_err}"
    );

    // Pure arithmetic boundary at `i32::MAX` (never allocates).
    #[cfg(target_pointer_width = "64")]
    {
        let max_row_bytes = (i32::MAX as usize) * 4;
        assert_eq!(
            validate_wallpaper_dims(i32::MAX as u32, 1, max_row_bytes),
            Ok((i32::MAX, 1))
        );
        assert!(validate_wallpaper_dims(i32::MAX as u32, 1, max_row_bytes - 1).is_err());
        // On 64-bit, `(i32::MAX)^2 * 4 = 2^64 - 2^34 + 4 < u64::MAX`.
        assert_eq!(
            validate_wallpaper_dims(i32::MAX as u32, i32::MAX as u32, usize::MAX),
            Ok((i32::MAX, i32::MAX))
        );
    }
    #[cfg(target_pointer_width = "32")]
    {
        let ovf = validate_wallpaper_dims(i32::MAX as u32, i32::MAX as u32, usize::MAX)
            .unwrap_err();
        assert!(ovf.contains("byte length overflow"), "unexpected: {ovf}");
    }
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
fn edge_luma_p95_to_permille_handles_special_floats_and_lane_isolation() {
    // Signed zero, subnormals, and tiny positive/negative values map safely to 0.
    assert_eq!(
        edge_luma_p95_to_permille([-0.0, f32::MIN_POSITIVE, -f32::MIN_POSITIVE, f32::from_bits(1)]),
        [0, 0, 0, 0]
    );
    // Extreme finite values clamp cleanly without wrap or saturation bugs.
    assert_eq!(
        edge_luma_p95_to_permille([f32::MIN, f32::MAX, -1e30, 1e30]),
        [0, 1000, 0, 1000]
    );
    // Negative NaN and custom NaN bit payloads all scrub to 0.
    assert_eq!(
        edge_luma_p95_to_permille([
            -f32::NAN,
            f32::from_bits(0x7fc0_0001),
            f32::from_bits(0xffc0_0042),
            f32::NEG_INFINITY,
        ]),
        [0, 0, 0, 0]
    );
    // Exact lane order `[top, right, bottom, left]` preserved with zero cross-lane bleed.
    assert_eq!(
        edge_luma_p95_to_permille([0.1, 0.25, 0.6, 0.9]),
        [100, 250, 600, 900]
    );
    assert_eq!(
        edge_luma_p95_to_permille([0.9, 0.6, 0.25, 0.1]),
        [900, 600, 250, 100]
    );
    // Default initial value seeded by `StageGpuPipeline::new_for_role` (`0.12`).
    assert_eq!(edge_luma_p95_to_permille([0.12; 4]), [120; 4]);
    // Halfway rounding boundaries around integer permille steps.
    assert_eq!(
        edge_luma_p95_to_permille([0.0004, 0.0005, 0.0015, 0.0025]),
        [0, 1, 2, 3]
    );
}

#[test]
fn edge_luma_p95_to_permille_round_trips_and_is_monotonic_for_all_steps() {
    let mut prev = 0_u16;
    for step in 0..=1000_u16 {
        let norm = f32::from(step) / 1000.0;
        let out = edge_luma_p95_to_permille([norm; 4]);
        assert_eq!(out, [step; 4], "round-trip mismatch at step={step}");
        assert!(out[0] >= prev, "non-monotonic at step={step}");
        prev = out[0];
    }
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

#[test]
fn pbo_readback_is_pending_matches_exhaustive_double_buffer_truth_table() {
    assert_eq!(PBO_SLOTS, 2, "exhaustive table assumes double-buffered PBO ring");
    for s0 in [false, true] {
        for s1 in [false, true] {
            for pending_enqueue in [false, true] {
                for blur_dirty in [false, true] {
                    let expected = s0 || s1 || (pending_enqueue && !blur_dirty);
                    assert_eq!(
                        pbo_readback_is_pending(&[s0, s1], pending_enqueue, blur_dirty),
                        expected,
                        "mismatch for in_flight=[{s0}, {s1}], pending={pending_enqueue}, dirty={blur_dirty}"
                    );
                }
            }
        }
    }
}

#[test]
fn pipeline_constants_match_std140_and_rgba_buffer_contracts() {
    assert_eq!(THEME_UBO_BYTES, 256);
    assert_eq!(THEME_UBO_BYTES, std::mem::size_of::<ThemeUniformBlock>());
    assert_eq!(THEME_UBO_BYTES % 16, 0);
    const { assert!(COLOR_FIELD_BYTES > 0) };
    assert_eq!(COLOR_FIELD_BYTES, SAMPLE_WIDTH * SAMPLE_HEIGHT * 4);
    assert!(i32::try_from(PBO_SLOTS).is_ok());
    const { assert!(PBO_SLOTS >= 2) };
    assert_eq!(MAX_PILLS, 6);
}

#[test]
fn programs_uniform_lookups_match_shader_declarations() {
    // Exact uniform names queried by `programs.rs::compile_pipeline_programs`.
    for uniform in [
        "uniform sampler2D u_tex;",
        "uniform sampler2D u_blur_tex;",
        "uniform vec2 u_img_size;",
        "uniform vec2 u_view_size;",
        "uniform int u_fit_mode;",
        "uniform vec2 u_align;",
        "uniform float u_zoom;",
        "uniform vec3 u_bg_color;",
        "uniform int u_blur_backdrop;",
        "uniform float u_flip_y;",
    ] {
        assert!(
            WALLPAPER_COVER_FS.contains(uniform),
            "WALLPAPER_COVER_FS missing uniform queried by programs.rs: {uniform}"
        );
    }

    for (name, src) in [
        ("DUAL_KAWASE_DOWN_FS", DUAL_KAWASE_DOWN_FS),
        ("DUAL_KAWASE_UP_FS", DUAL_KAWASE_UP_FS),
    ] {
        for uniform in [
            "uniform sampler2D u_tex;",
            "uniform vec2 u_halfpixel;",
            "uniform float u_offset;",
        ] {
            assert!(
                src.contains(uniform),
                "{name} missing uniform queried by programs.rs: {uniform}"
            );
        }
    }

    assert!(
        RAIL_OPTICAL_STAGE_FS.contains("layout(std140, binding = 0) uniform ThemeUniformBlock"),
        "RAIL_OPTICAL_STAGE_FS must expose ThemeUniformBlock at binding 0"
    );
    for uniform in [
        "uniform vec4 u_pills[6];",
        "uniform int u_pill_count;",
        "uniform float u_smin_k;",
        "uniform vec2 u_cursor;",
        "uniform float u_fft[32];",
        "uniform sampler2D u_blur_tex;",
        "uniform vec2 u_resolution;",
    ] {
        assert!(
            RAIL_OPTICAL_STAGE_FS.contains(uniform),
            "RAIL_OPTICAL_STAGE_FS missing uniform queried by programs.rs: {uniform}"
        );
    }

    // `gl_helpers::compile_shader` feeds sources to `CString::new`, so NUL bytes would fail init.
    for (name, src) in [
        ("FULLSCREEN_QUAD_VS", FULLSCREEN_QUAD_VS),
        ("WALLPAPER_COVER_FS", WALLPAPER_COVER_FS),
        ("DUAL_KAWASE_DOWN_FS", DUAL_KAWASE_DOWN_FS),
        ("DUAL_KAWASE_UP_FS", DUAL_KAWASE_UP_FS),
        ("RAIL_OPTICAL_STAGE_FS", RAIL_OPTICAL_STAGE_FS),
    ] {
        assert!(!src.contains('\0'), "{name} must not contain interior NUL bytes");
    }
}

#[test]
fn reload_wallpaper_tx_preserves_previous_state_on_upload_error() {
    let old_display = StageDisplayPrefs {
        fit_mode: StageWallpaperFitMode::Cover,
        align_x: 0.2,
        align_y: 0.8,
        zoom: 1.25,
        bg_color: "#112233".to_string(),
        blur_backdrop: false,
    };
    let new_display = StageDisplayPrefs {
        fit_mode: StageWallpaperFitMode::Contain,
        align_x: 0.9,
        align_y: 0.1,
        zoom: 2.0,
        bg_color: "#abcdef".to_string(),
        blur_backdrop: true,
    };
    let cached_frame = ColorFieldFrame {
        mean_luma: 0.42,
        ..ColorFieldFrame::default()
    };

    let mut display = old_display.clone();
    let mut generation = 7_u64;
    let mut ready_color_field = Some(cached_frame.clone());
    let mut pending_enqueue = false;

    let res: Result<(i32, i32), String> = reload_wallpaper_tx(
        WallpaperCommitTarget {
            display: &mut display,
            wallpaper_generation: &mut generation,
            ready_color_field: &mut ready_color_field,
            pending_color_field_enqueue: &mut pending_enqueue,
        },
        &new_display,
        || Err("invalid wallpaper RGBA buffer dimensions".to_string()),
    );

    assert!(res.is_err());
    assert_eq!(display, old_display);
    assert_eq!(generation, 7);
    assert_eq!(ready_color_field, Some(cached_frame));
    assert!(!pending_enqueue);
}

#[test]
fn reload_wallpaper_tx_commits_sanitized_display_and_invalidates_color_field_on_ok() {
    let mut display = StageDisplayPrefs::default();
    let mut generation = u64::MAX;
    let mut ready_color_field = Some(ColorFieldFrame::default());
    let mut pending_enqueue = false;

    let unsanitized = StageDisplayPrefs {
        fit_mode: StageWallpaperFitMode::Contain,
        align_x: 5.0,
        align_y: f64::NAN,
        zoom: 9.0,
        bg_color: "not-a-hex".to_string(),
        blur_backdrop: false,
    };

    let res = reload_wallpaper_tx(
        WallpaperCommitTarget {
            display: &mut display,
            wallpaper_generation: &mut generation,
            ready_color_field: &mut ready_color_field,
            pending_color_field_enqueue: &mut pending_enqueue,
        },
        &unsanitized,
        || Ok((1920, 1080)),
    );

    assert_eq!(res, Ok((1920, 1080)));
    assert_eq!(display, unsanitized.sanitized());
    // `u64::MAX.wrapping_add(1).max(1)` wraps to 0 and clamps to 1 (non-zero generation sentinel).
    assert_eq!(generation, 1);
    assert_eq!(ready_color_field, None);
    assert!(pending_enqueue);
}
