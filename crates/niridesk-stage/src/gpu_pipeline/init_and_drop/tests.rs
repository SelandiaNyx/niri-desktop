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
use niridesk_ipc::stage::{DEFAULT_STAGE_BG_COLOR, StageDisplayPrefs, StageWallpaperFitMode};

use crate::shaders::{
    DUAL_KAWASE_DOWN_FS, DUAL_KAWASE_UP_FS, FULLSCREEN_QUAD_VS, RAIL_OPTICAL_STAGE_FS,
    WALLPAPER_COVER_FS,
};

use super::super::{COLOR_FIELD_BYTES, MAX_PILLS, PBO_SLOTS, THEME_UBO_BYTES};
use super::wallpaper_state::{
    WallpaperCommitTarget, edge_luma_p95_to_permille, pbo_readback_is_pending,
    reload_wallpaper_tx, validate_wallpaper_dims,
};

const CANONICAL_17_BIDI: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}',
    '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
    '\u{FEFF}',
];

/// All 18 non-control, non-ASCII Unicode `White_Space` code points (excluding ASCII WS and U+0085).
const NON_CONTROL_NON_ASCII_WS_18: [char; 18] = [
    '\u{00A0}', '\u{1680}', '\u{2000}', '\u{2001}', '\u{2002}', '\u{2003}', '\u{2004}', '\u{2005}',
    '\u{2006}', '\u{2007}', '\u{2008}', '\u{2009}', '\u{200A}', '\u{2028}', '\u{2029}', '\u{202F}',
    '\u{205F}', '\u{3000}',
];

const C0_DEL_C1_COUNT: usize = 32 + 1 + 32;

fn c0_del_c1_chars() -> Vec<char> {
    let mut out = Vec::with_capacity(C0_DEL_C1_COUNT);
    out.extend((0x00u8..=0x1Fu8).map(char::from));
    out.push('\u{007F}');
    out.extend((0x80u8..=0x9Fu8).map(char::from));
    out
}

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

#[test]
fn reload_wallpaper_tx_sanitizes_bg_color_against_bidi_controls_and_unicode_ws() {
    const {
        assert!(CANONICAL_17_BIDI.len() == 17);
        assert!(NON_CONTROL_NON_ASCII_WS_18.len() == 18);
        assert!(C0_DEL_C1_COUNT == 65);
    }
    let controls = c0_del_c1_chars();
    assert_eq!(controls.len(), 65);

    let commit_bg = |raw: String| -> String {
        let mut display = StageDisplayPrefs::default();
        let mut generation = 0_u64;
        let mut ready_color_field = None;
        let mut pending_enqueue = false;
        let prefs = StageDisplayPrefs {
            bg_color: raw,
            ..StageDisplayPrefs::default()
        };
        let res = reload_wallpaper_tx(
            WallpaperCommitTarget {
                display: &mut display,
                wallpaper_generation: &mut generation,
                ready_color_field: &mut ready_color_field,
                pending_color_field_enqueue: &mut pending_enqueue,
            },
            &prefs,
            || Ok((1, 1)),
        );
        assert_eq!(res, Ok((1, 1)));
        assert_eq!(generation, 1);
        assert!(pending_enqueue);
        display.bg_color
    };

    // Valid uppercase and prefixless hex inputs normalize to lowercase `#rrggbb`.
    assert_eq!(commit_bg("#AbCdEf".to_string()), "#abcdef");
    assert_eq!(commit_bg("1A2b3C".to_string()), "#1a2b3c");

    // All 18 non-control non-ASCII Unicode WS chars trim cleanly around valid hex and fail alone.
    for ws in NON_CONTROL_NON_ASCII_WS_18 {
        assert!(ws.is_whitespace() && !ws.is_control());
        assert_eq!(commit_bg(format!("{ws}#AbCdEf{ws}")), "#abcdef", "ws U+{:04X}", ws as u32);
        assert_eq!(commit_bg(ws.to_string()), DEFAULT_STAGE_BG_COLOR, "solo ws U+{:04X}", ws as u32);
    }

    // All 17 Bidi/invisible format chars are rejected whether surrounding or embedded.
    for bidi in CANONICAL_17_BIDI {
        assert_eq!(
            commit_bg(format!("{bidi}#112233{bidi}")),
            DEFAULT_STAGE_BG_COLOR,
            "surrounding bidi U+{:04X}",
            bidi as u32
        );
        assert_eq!(
            commit_bg(format!("#112{bidi}233")),
            DEFAULT_STAGE_BG_COLOR,
            "embedded bidi U+{:04X}",
            bidi as u32
        );
    }

    // All 65 C0/DEL/C1 controls: 6 control-whitespace chars trim around valid hex, 59 fail;
    // every one of the 65 fails when embedded inside the hex payload.
    for ch in controls {
        let expected_wrapped = if ch.is_whitespace() {
            "#112233"
        } else {
            DEFAULT_STAGE_BG_COLOR
        };
        assert_eq!(
            commit_bg(format!("{ch}#112233{ch}")),
            expected_wrapped,
            "surrounding ctrl U+{:04X}",
            ch as u32
        );
        assert_eq!(
            commit_bg(format!("#11{ch}2233")),
            DEFAULT_STAGE_BG_COLOR,
            "embedded ctrl U+{:04X}",
            ch as u32
        );
    }

    // Malformed lengths, non-ASCII digits, and interior NUL never panic or pass validation.
    for bad in ["", "#", "#123", "#12345", "#1234567", "#12345g", "#112233\0", "#𝟏𝟏𝟐𝟐𝟑𝟑"] {
        assert_eq!(commit_bg(bad.to_string()), DEFAULT_STAGE_BG_COLOR, "bad={bad:?}");
    }
}

#[test]
fn reload_wallpaper_tx_covers_generation_sequence_float_bounds_and_fit_modes() {
    let mut display = StageDisplayPrefs::default();
    let mut generation = 0_u64;
    let mut ready_color_field = None;
    let mut pending_enqueue = true;

    // Upload error when already `None`/`true` preserves generation=0 and existing flags.
    let err_res: Result<(), String> = reload_wallpaper_tx(
        WallpaperCommitTarget {
            display: &mut display,
            wallpaper_generation: &mut generation,
            ready_color_field: &mut ready_color_field,
            pending_color_field_enqueue: &mut pending_enqueue,
        },
        &StageDisplayPrefs {
            zoom: 2.0,
            ..StageDisplayPrefs::default()
        },
        || Err("decode failed".to_string()),
    );
    assert!(err_res.is_err());
    assert_eq!(generation, 0);
    assert_eq!(ready_color_field, None);
    assert!(pending_enqueue);
    assert_eq!(display.zoom, 1.0);

    // Generation advances cleanly and skips 0 across `u64::MAX` wraparound.
    for (start, expected) in [(0, 1), (1, 2), (u64::MAX - 1, u64::MAX), (u64::MAX, 1)] {
        generation = start;
        let ok = reload_wallpaper_tx(
            WallpaperCommitTarget {
                display: &mut display,
                wallpaper_generation: &mut generation,
                ready_color_field: &mut ready_color_field,
                pending_color_field_enqueue: &mut pending_enqueue,
            },
            &StageDisplayPrefs::default(),
            || Ok((4, 4)),
        );
        assert_eq!(ok, Ok((4, 4)));
        assert_eq!(generation, expected);
    }

    // Clamp/sanitize float boundaries across every `StageWallpaperFitMode` variant.
    let fit_modes = [
        StageWallpaperFitMode::Auto,
        StageWallpaperFitMode::Cover,
        StageWallpaperFitMode::Contain,
        StageWallpaperFitMode::Stretch,
        StageWallpaperFitMode::Center,
    ];
    for (idx, &fit_mode) in fit_modes.iter().enumerate() {
        let (raw_align, exp_align) = [
            (-1.0, 0.0),
            (f64::NAN, 0.5),
            (f64::INFINITY, 0.5),
            (f64::NEG_INFINITY, 0.5),
            (2.0, 1.0),
        ][idx];
        let (raw_zoom, exp_zoom) = [
            (0.0, 0.5),
            (0.49, 0.5),
            (f64::NAN, 1.0),
            (f64::INFINITY, 1.0),
            (2.51, 2.5),
        ][idx];
        let prefs = StageDisplayPrefs {
            fit_mode,
            align_x: raw_align,
            align_y: -raw_align,
            zoom: raw_zoom,
            bg_color: "#00ff00".to_string(),
            blur_backdrop: idx % 2 == 0,
        };
        let mut target_gen = 1_u64;
        let mut cf = Some(ColorFieldFrame::default());
        let mut pe = false;
        let _ = reload_wallpaper_tx(
            WallpaperCommitTarget {
                display: &mut display,
                wallpaper_generation: &mut target_gen,
                ready_color_field: &mut cf,
                pending_color_field_enqueue: &mut pe,
            },
            &prefs,
            || Ok((16, 9)),
        );
        assert_eq!(display.fit_mode, fit_mode);
        assert_eq!(display.align_x, exp_align);
        assert_eq!(display.zoom, exp_zoom);
        assert_eq!(display.bg_color, "#00ff00");
        assert_eq!(display.blur_backdrop, idx % 2 == 0);
        assert_eq!(cf, None);
        assert!(pe);
    }
}

#[test]
fn validate_wallpaper_dims_edge_luma_bits_and_shader_constants_hold() {
    assert!(validate_wallpaper_dims(1, 1, 3).is_err());
    assert_eq!(validate_wallpaper_dims(1, 1, 4), Ok((1, 1)));
    // NOTE: In `wallpaper_state.rs::validate_wallpaper_dims`, `i32::try_from(width/height)` runs
    // before the `w <= 0 || h <= 0` check, so `(0, u32::MAX)` reports height overflow rather than
    // invalid dims (still safely returns `Err`).
    let zero_and_h_ovf = validate_wallpaper_dims(0, (i32::MAX as u32) + 1, usize::MAX).unwrap_err();
    assert!(zero_and_h_ovf.contains("height overflows i32"), "unexpected: {zero_and_h_ovf}");
    let w_ovf_and_zero = validate_wallpaper_dims((i32::MAX as u32) + 1, 0, usize::MAX).unwrap_err();
    assert!(w_ovf_and_zero.contains("width overflows i32"), "unexpected: {w_ovf_and_zero}");

    // IEEE-754 bit patterns: +inf, -inf, quiet NaN, signaling NaN all scrub to 0.
    // NOTE: `edge_luma_p95_to_permille` maps `+inf` to `0` (not `1000`) via `!v.is_finite()`.
    assert_eq!(
        edge_luma_p95_to_permille([
            f32::from_bits(0x7f80_0000),
            f32::from_bits(0xff80_0000),
            f32::from_bits(0x7f80_0001),
            f32::from_bits(0xff80_0001),
        ]),
        [0, 0, 0, 0]
    );
    assert_eq!(
        edge_luma_p95_to_permille([
            f32::EPSILON,
            1.0 - f32::EPSILON,
            1.0 + f32::EPSILON,
            0.000_499_99,
        ]),
        [0, 1000, 1000, 0]
    );
    // Near 1.0, `f32` ULP is ~1.19e-7 so `0.999_499_99` rounds up to `0.9995` in binary32; use `0.999_49`.
    assert_eq!(
        edge_luma_p95_to_permille([0.000_500_01, 0.999_49, 0.999_500_01, -0.0]),
        [1, 999, 1000, 0]
    );

    // Couple `MAX_PILLS` and `COLOR_FIELD_BYTES` to shader & GL buffer contracts.
    let pills_decl = format!("uniform vec4 u_pills[{MAX_PILLS}];");
    assert!(RAIL_OPTICAL_STAGE_FS.contains(&pills_decl));
    assert!(FULLSCREEN_QUAD_VS.starts_with("#version 320 es"));
    assert!(i32::try_from(COLOR_FIELD_BYTES).is_ok());
}
