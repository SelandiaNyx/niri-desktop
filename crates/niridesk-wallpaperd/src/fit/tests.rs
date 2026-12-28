//! Unit tests for wallpaper fit math, layer/color sanitization, UV transforms, and `libmpv` policy.
//!
//! Pure CPU tests with no Wayland, EGL, `libmpv`, or filesystem dependencies.

use super::*;

#[test]
fn auto_fit_mode_respects_1_25_aspect_threshold() {
    // 16:9 on 16:9 -> Cover
    assert_eq!(
        resolve_effective_fit_mode(WallpaperFitMode::Auto, Some((3840, 2160)), Some((3840, 2160))),
        WallpaperFitMode::Cover
    );
    // 16:10 (1.6) on 16:9 (1.778) -> mismatch 1.111 <= 1.25 -> Cover
    assert_eq!(
        resolve_effective_fit_mode(WallpaperFitMode::Auto, Some((2560, 1600)), Some((3840, 2160))),
        WallpaperFitMode::Cover
    );
    // 9:16 portrait on 16:9 -> Contain
    assert_eq!(
        resolve_effective_fit_mode(WallpaperFitMode::Auto, Some((1080, 1920)), Some((3840, 2160))),
        WallpaperFitMode::Contain
    );
    // 1:1 square on 16:9 -> mismatch 1.778 > 1.25 -> Contain
    assert_eq!(
        resolve_effective_fit_mode(WallpaperFitMode::Auto, Some((2000, 2000)), Some((3840, 2160))),
        WallpaperFitMode::Contain
    );
    // Unknown media dims -> safe Contain
    assert_eq!(
        resolve_effective_fit_mode(WallpaperFitMode::Auto, None, Some((3840, 2160))),
        WallpaperFitMode::Contain
    );
}

#[test]
fn compute_draw_rect_handles_all_five_modes_and_alignment() {
    // Cover: 16:10 on 3840x2160 -> width fills 3840, height overflows 2400, centered y = -120
    let mut opts = FitDisplayOptions {
        fit_mode: WallpaperFitMode::Cover,
        ..FitDisplayOptions::default()
    };
    let cover = compute_draw_rect(3840.0, 2160.0, 2560.0, 1600.0, &opts);
    assert_eq!(cover.effective_mode, WallpaperFitMode::Cover);
    assert!((cover.width - 3840.0).abs() < 1e-6);
    assert!((cover.height - 2400.0).abs() < 1e-6);
    assert!((cover.x - 0.0).abs() < 1e-6);
    assert!((cover.y - (-120.0)).abs() < 1e-6);

    // Contain: 1080x1920 on 3840x2160 -> height = 2160, width = 1215, centered x = 1312.5
    opts.fit_mode = WallpaperFitMode::Contain;
    let contain = compute_draw_rect(3840.0, 2160.0, 1080.0, 1920.0, &opts);
    assert_eq!(contain.effective_mode, WallpaperFitMode::Contain);
    assert!((contain.width - 1215.0).abs() < 1e-6);
    assert!((contain.height - 2160.0).abs() < 1e-6);
    assert!((contain.x - 1312.5).abs() < 1e-6);

    // Stretch: fills exact viewport
    opts.fit_mode = WallpaperFitMode::Stretch;
    let stretch = compute_draw_rect(3840.0, 2160.0, 1000.0, 1000.0, &opts);
    assert!((stretch.width - 3840.0).abs() < 1e-6);
    assert!((stretch.height - 2160.0).abs() < 1e-6);

    // Center: small image stays 1:1, large image scales down
    opts.fit_mode = WallpaperFitMode::Center;
    let center_small = compute_draw_rect(3840.0, 2160.0, 800.0, 600.0, &opts);
    assert!((center_small.width - 800.0).abs() < 1e-6);
    assert!((center_small.height - 600.0).abs() < 1e-6);
    assert!((center_small.x - 1520.0).abs() < 1e-6);
    assert!((center_small.y - 780.0).abs() < 1e-6);

    let center_big = compute_draw_rect(1920.0, 1080.0, 3840.0, 2160.0, &opts);
    assert!((center_big.width - 1920.0).abs() < 1e-6);
    assert!((center_big.height - 1080.0).abs() < 1e-6);

    // Alignment + zoom
    opts.fit_mode = WallpaperFitMode::Contain;
    opts.align_x = -1.0;
    opts.align_y = 1.0;
    opts.zoom = 1.5;
    let aligned = compute_draw_rect(1920.0, 1080.0, 1000.0, 1000.0, &opts);
    assert!((aligned.x - 0.0).abs() < 1e-6);
    assert!((aligned.width - 1620.0).abs() < 1e-6);
    assert!((aligned.y - (1080.0 - 1620.0)).abs() < 1e-6);
}

#[test]
fn fractional_scale_4k_at_1_25x_is_pixel_exact() {
    // 3072 * 1.25 = 3840, 1728 * 1.25 = 2160
    assert_eq!(physical_size_from_scale_120(3072, 1728, 150), (3840, 2160));
    assert_eq!(physical_size_from_scale_120(1920, 1080, 120), (1920, 1080));
    assert_eq!(physical_size_from_scale_120(0, 0, 0), (1, 1));
}

#[test]
fn hwdec_fallback_chain_defaults_to_vaapi_auto_no() {
    assert_eq!(build_hwdec_fallback_chain("vaapi"), vec!["vaapi", "auto", "no"]);
    assert_eq!(build_hwdec_fallback_chain(""), vec!["vaapi", "auto", "no"]);
    assert_eq!(build_hwdec_fallback_chain("auto"), vec!["auto", "no"]);
    assert_eq!(build_hwdec_fallback_chain("no"), vec!["no"]);
}

#[test]
fn layer_and_bg_hex_sanitization() {
    assert_eq!(WallpaperLayer::parse_strict("background"), Some(WallpaperLayer::Background));
    assert_eq!(WallpaperLayer::parse_strict("bottom"), Some(WallpaperLayer::Bottom));
    assert_eq!(WallpaperLayer::parse_strict("overlay"), None);
    assert_eq!(sanitize_bg_hex("#112233"), "#112233");
    assert_eq!(sanitize_bg_hex("FF112233"), "#112233");
    assert_eq!(sanitize_bg_hex("invalid"), DEFAULT_BG_HEX);
}

#[test]
fn layer_lossy_as_str_and_wlr_mapping() {
    use niridesk_wayland::wlr::zwlr_layer_shell_v1::zwlr_layer_shell_v1::Layer;

    assert_eq!(WallpaperLayer::parse_strict(" BG "), Some(WallpaperLayer::Background));
    assert_eq!(WallpaperLayer::parse_lossy("bottom"), WallpaperLayer::Bottom);
    assert_eq!(WallpaperLayer::parse_lossy("unknown"), WallpaperLayer::Background);
    assert_eq!(WallpaperLayer::Background.as_str(), "background");
    assert_eq!(WallpaperLayer::Bottom.as_str(), "bottom");
    assert!(matches!(crate::fit::to_wlr_layer(WallpaperLayer::Background), Layer::Background));
    assert!(matches!(crate::fit::to_wlr_layer(WallpaperLayer::Bottom), Layer::Bottom));
}

#[test]
fn fit_mode_parse_aliases_and_all_roundtrip() {
    for mode in WallpaperFitMode::ALL {
        assert_eq!(WallpaperFitMode::parse(mode.as_str()), mode);
    }
    assert_eq!(WallpaperFitMode::parse(" smart "), WallpaperFitMode::Auto);
    assert_eq!(WallpaperFitMode::parse("crop"), WallpaperFitMode::Cover);
    assert_eq!(WallpaperFitMode::parse("letterbox"), WallpaperFitMode::Contain);
    assert_eq!(WallpaperFitMode::parse("fill_stretch"), WallpaperFitMode::Stretch);
    assert_eq!(WallpaperFitMode::parse("unscaled"), WallpaperFitMode::Center);
    assert_eq!(WallpaperFitMode::parse("mystery"), WallpaperFitMode::Auto);
}

#[test]
fn display_options_clamping_bg_rgb_and_serde_defaults() {
    let parsed: FitDisplayOptions = match serde_json::from_str("{}") {
        Ok(opts) => opts,
        Err(err) => panic!("empty JSON object must deserialize to defaults: {err}"),
    };
    assert_eq!(parsed, FitDisplayOptions::default());

    let extreme = FitDisplayOptions {
        align_x: f64::NAN,
        align_y: -3.0,
        zoom: 0.1,
        bg_color: " #00FF80 ".to_string(),
        ..FitDisplayOptions::default()
    };
    assert!((extreme.clamped_align_x() - 0.0).abs() < 1e-6);
    assert!((extreme.clamped_align_y() - (-1.0)).abs() < 1e-6);
    assert!((extreme.clamped_zoom() - 0.5).abs() < 1e-6);
    assert_eq!(extreme.sanitized_bg_hex(), "#00ff80");
    let (r, g, b) = extreme.bg_rgb_f32();
    assert!((r - 0.0).abs() < 1e-6);
    assert!((g - 1.0).abs() < 1e-6);
    assert!((b - (128.0 / 255.0)).abs() < 1e-6);

    let invalid_zoom = FitDisplayOptions {
        align_x: 4.0,
        align_y: f64::INFINITY,
        zoom: -2.0,
        ..FitDisplayOptions::default()
    };
    assert!((invalid_zoom.clamped_align_x() - 1.0).abs() < 1e-6);
    assert!((invalid_zoom.clamped_align_y() - 0.0).abs() < 1e-6);
    assert!((invalid_zoom.clamped_zoom() - 1.0).abs() < 1e-6);
}

#[test]
fn draw_rect_to_uv_rect_and_degenerate_inputs() {
    let rect = DrawRect {
        x: 192.0,
        y: 108.0,
        width: 1536.0,
        height: 864.0,
        effective_mode: WallpaperFitMode::Contain,
    };
    let uv = rect.to_uv_rect(1920.0, 1080.0);
    assert!((uv[0] - 0.1).abs() < 1e-6);
    assert!((uv[1] - 0.1).abs() < 1e-6);
    assert!((uv[2] - 0.8).abs() < 1e-6);
    assert!((uv[3] - 0.8).abs() < 1e-6);

    let degenerate = DrawRect {
        x: 0.0,
        y: 0.0,
        width: 0.0,
        height: -5.0,
        effective_mode: WallpaperFitMode::Contain,
    }
    .to_uv_rect(0.0, 0.0);
    assert!((degenerate[2] - 1e-6).abs() < 1e-9);
    assert!((degenerate[3] - 1e-6).abs() < 1e-9);
}

#[test]
fn mpv_scale_properties_and_hwdec_variants() {
    assert_eq!(
        mpv_scale_properties(WallpaperFitMode::Cover),
        MpvScaleProperties { panscan: 1.0, keepaspect: true, video_unscaled: "no" }
    );
    assert_eq!(
        mpv_scale_properties(WallpaperFitMode::Contain),
        MpvScaleProperties { panscan: 0.0, keepaspect: true, video_unscaled: "no" }
    );
    assert_eq!(
        mpv_scale_properties(WallpaperFitMode::Auto),
        MpvScaleProperties { panscan: 0.0, keepaspect: true, video_unscaled: "no" }
    );
    assert_eq!(
        mpv_scale_properties(WallpaperFitMode::Stretch),
        MpvScaleProperties { panscan: 0.0, keepaspect: false, video_unscaled: "no" }
    );
    assert_eq!(
        mpv_scale_properties(WallpaperFitMode::Center),
        MpvScaleProperties { panscan: 0.0, keepaspect: true, video_unscaled: "downscale-big" }
    );

    assert_eq!(build_hwdec_fallback_chain("auto-copy"), vec!["auto-copy", "auto", "no"]);
    assert_eq!(build_hwdec_fallback_chain("vaapi-copy"), vec!["vaapi-copy", "vaapi", "auto", "no"]);
    assert_eq!(build_hwdec_fallback_chain("nvdec"), vec!["nvdec", "auto", "no"]);
    assert_eq!(build_hwdec_fallback_chain("nvdec-copy"), vec!["nvdec-copy", "auto", "no"]);
    assert_eq!(build_hwdec_fallback_chain("vulkan"), vec!["vulkan", "vaapi", "auto", "no"]);
    assert_eq!(build_hwdec_fallback_chain("off"), vec!["no"]);
    assert_eq!(build_hwdec_fallback_chain("unknown"), vec!["vaapi", "auto", "no"]);
    assert_eq!(build_hwdec_fallback_chain(" auto-safe "), vec!["auto", "no"]);
    for raw in ["no", "off", "FALSE", "none"] {
        assert_eq!(build_hwdec_fallback_chain(raw), vec!["no"]);
    }
    for raw in ["", "vaapi", "vaapi-copy", "nvdec", "nvdec-copy", "vulkan", "auto", "mystery"] {
        let chain = build_hwdec_fallback_chain(raw);
        assert_eq!(chain.last(), Some(&"no"), "hwdec chain must terminate with no: {raw}");
    }
}

#[test]
fn auto_fit_mode_threshold_boundaries_zero_dims_and_extreme_ratios() {
    // Exact 1.25x mismatch boundary (both orientations) -> Cover.
    assert_eq!(
        resolve_effective_fit_mode(WallpaperFitMode::Auto, Some((500, 400)), Some((1_000, 1_000))),
        WallpaperFitMode::Cover
    );
    assert_eq!(
        resolve_effective_fit_mode(WallpaperFitMode::Auto, Some((1_000, 1_000)), Some((500, 400))),
        WallpaperFitMode::Cover
    );
    assert_eq!(
        resolve_effective_fit_mode(WallpaperFitMode::Auto, Some((5_000, 1)), Some((4_000, 1))),
        WallpaperFitMode::Cover
    );
    // Just above 1.25x (1.2525x) and extreme mismatches -> Contain.
    assert_eq!(
        resolve_effective_fit_mode(WallpaperFitMode::Auto, Some((501, 400)), Some((1_000, 1_000))),
        WallpaperFitMode::Contain
    );
    assert_eq!(
        resolve_effective_fit_mode(WallpaperFitMode::Auto, Some((1, 10_000)), Some((10_000, 1))),
        WallpaperFitMode::Contain
    );
    assert_eq!(
        resolve_effective_fit_mode(WallpaperFitMode::Auto, Some((10_000, 1)), Some((5_000, 1))),
        WallpaperFitMode::Contain
    );
    // Zero or missing dimensions fall back safely to Contain under Auto.
    for (media, output) in [
        (Some((0, 1_080)), Some((1_920, 1_080))),
        (Some((1_920, 0)), Some((1_920, 1_080))),
        (Some((0, 0)), Some((1_920, 1_080))),
        (Some((1_920, 1_080)), Some((0, 1_080))),
        (Some((1_920, 1_080)), Some((1_920, 0))),
        (Some((1_920, 1_080)), None),
        (None, None),
    ] {
        assert_eq!(
            resolve_effective_fit_mode(WallpaperFitMode::Auto, media, output),
            WallpaperFitMode::Contain
        );
    }
    // Explicit non-Auto modes pass through unchanged even for zero/missing dims.
    for mode in [
        WallpaperFitMode::Cover,
        WallpaperFitMode::Contain,
        WallpaperFitMode::Stretch,
        WallpaperFitMode::Center,
    ] {
        assert_eq!(resolve_effective_fit_mode(mode, None, Some((0, 0))), mode);
    }
}

#[test]
fn non_finite_align_zoom_and_viewport_values_clamp_safely() {
    let base = FitDisplayOptions {
        fit_mode: WallpaperFitMode::Contain,
        ..FitDisplayOptions::default()
    };
    let ref_rect = compute_draw_rect(1_920.0, 1_080.0, 1_000.0, 1_000.0, &base);

    for bad_align in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        let opts = FitDisplayOptions {
            align_x: bad_align,
            align_y: bad_align,
            ..base.clone()
        };
        assert!((opts.clamped_align_x() - 0.0).abs() < 1e-9);
        assert!((opts.clamped_align_y() - 0.0).abs() < 1e-9);
        assert_eq!(compute_draw_rect(1_920.0, 1_080.0, 1_000.0, 1_000.0, &opts), ref_rect);
    }

    for bad_zoom in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY, 0.0, -0.0, -5.0] {
        let opts = FitDisplayOptions {
            zoom: bad_zoom,
            ..base.clone()
        };
        assert!((opts.clamped_zoom() - 1.0).abs() < 1e-9);
        assert_eq!(compute_draw_rect(1_920.0, 1_080.0, 1_000.0, 1_000.0, &opts), ref_rect);
    }

    // Finite positive zoom clamps strictly into [0.5, 2.5]; align clamps into [-1.0, 1.0].
    let min_opts = FitDisplayOptions {
        align_x: -99.0,
        align_y: -99.0,
        zoom: f64::MIN_POSITIVE,
        ..base.clone()
    };
    assert!((min_opts.clamped_align_x() - (-1.0)).abs() < 1e-9);
    assert!((min_opts.clamped_align_y() - (-1.0)).abs() < 1e-9);
    assert!((min_opts.clamped_zoom() - 0.5).abs() < 1e-9);

    let max_opts = FitDisplayOptions {
        align_x: 99.0,
        align_y: 99.0,
        zoom: 100.0,
        ..base.clone()
    };
    assert!((max_opts.clamped_align_x() - 1.0).abs() < 1e-9);
    assert!((max_opts.clamped_align_y() - 1.0).abs() < 1e-9);
    assert!((max_opts.clamped_zoom() - 2.5).abs() < 1e-9);

    // Non-finite/non-positive viewport & media args clamp denominators to >= 1.0.
    let collapsed = compute_draw_rect(f64::NAN, f64::NEG_INFINITY, -10.0, 0.0, &base);
    assert_eq!(collapsed.effective_mode, WallpaperFitMode::Contain);
    assert!((collapsed.x - 0.0).abs() < 1e-9);
    assert!((collapsed.y - 0.0).abs() < 1e-9);
    assert!((collapsed.width - 1.0).abs() < 1e-9);
    assert!((collapsed.height - 1.0).abs() < 1e-9);

    // UV conversion clamps NaN/negative viewport and width/height safely.
    let uv_bad = DrawRect {
        x: 0.0,
        y: 0.0,
        width: f64::NAN,
        height: f64::NEG_INFINITY,
        effective_mode: WallpaperFitMode::Contain,
    }
    .to_uv_rect(f64::NAN, f64::NEG_INFINITY);
    assert_eq!(uv_bad[0], 0.0);
    assert_eq!(uv_bad[1], 0.0);
    assert!((uv_bad[2] - 1e-6).abs() < 1e-9);
    assert!((uv_bad[3] - 1e-6).abs() < 1e-9);
}

#[test]
fn degenerate_viewports_and_fit_geometry_invariants() {
    // 0x0 viewport clamps to 1x1 across all explicit modes.
    for (mode, exp_w, exp_h) in [
        (WallpaperFitMode::Cover, 1_920.0 / 1_080.0, 1.0),
        (WallpaperFitMode::Contain, 1.0, 1_080.0 / 1_920.0),
        (WallpaperFitMode::Stretch, 1.0, 1.0),
        (WallpaperFitMode::Center, 1.0, 1_080.0 / 1_920.0),
    ] {
        let opts = FitDisplayOptions {
            fit_mode: mode,
            ..FitDisplayOptions::default()
        };
        let rect = compute_draw_rect(0.0, 0.0, 1_920.0, 1_080.0, &opts);
        assert_eq!(rect.effective_mode, mode);
        assert!((rect.width - exp_w).abs() < 1e-9, "{mode:?} width mismatch: {}", rect.width);
        assert!((rect.height - exp_h).abs() < 1e-9, "{mode:?} height mismatch: {}", rect.height);
    }

    // 1x1 viewport with 1x1 media is identity for all five modes.
    for mode in WallpaperFitMode::ALL {
        let opts = FitDisplayOptions {
            fit_mode: mode,
            ..FitDisplayOptions::default()
        };
        let rect = compute_draw_rect(1.0, 1.0, 1.0, 1.0, &opts);
        assert!((rect.x - 0.0).abs() < 1e-9);
        assert!((rect.y - 0.0).abs() < 1e-9);
        assert!((rect.width - 1.0).abs() < 1e-9);
        assert!((rect.height - 1.0).abs() < 1e-9);
    }

    // Geometric invariants across normal and extreme aspect ratios and alignments.
    let cases = [
        (1_920.0, 1_080.0, 3_840.0, 2_160.0),
        (1_920.0, 1_080.0, 800.0, 600.0),
        (10_000.0, 1.0, 1.0, 5_000.0),
        (1.0, 10_000.0, 5_000.0, 1.0),
        (3_440.0, 1_440.0, 1_080.0, 1_920.0),
    ];
    for (vw, vh, mw, mh) in cases {
        let media_ar = mw / mh;
        for align in [-1.0, 0.0, 1.0] {
            let make = |fit_mode| FitDisplayOptions {
                fit_mode,
                align_x: align,
                align_y: -align,
                ..FitDisplayOptions::default()
            };

            // Cover: fills viewport edge-to-edge, preserves aspect ratio, matches at least one axis.
            let cover = compute_draw_rect(vw, vh, mw, mh, &make(WallpaperFitMode::Cover));
            assert!(cover.x <= 1e-9 && cover.y <= 1e-9);
            assert!(cover.x + cover.width >= vw - 1e-9);
            assert!(cover.y + cover.height >= vh - 1e-9);
            assert!(((cover.width / cover.height) - media_ar).abs() / media_ar < 1e-9);
            assert!((cover.width - vw).abs() < 1e-6 || (cover.height - vh).abs() < 1e-6);
            let uv_cov = cover.to_uv_rect(vw, vh);
            assert!(uv_cov.iter().all(|v| v.is_finite()));
            assert!(uv_cov[0] <= 1e-5 && uv_cov[1] <= 1e-5);
            // Extreme aspect ratios can push f32 offset/scale past 2^24 where ULP > 1.0.
            if uv_cov[2].max(uv_cov[3]) <= 100.0 {
                assert!(uv_cov[0] + uv_cov[2] >= 1.0 - 1e-5);
                assert!(uv_cov[1] + uv_cov[3] >= 1.0 - 1e-5);
            }

            // Contain: stays fully inside viewport, preserves aspect ratio, touches one axis pair.
            let contain = compute_draw_rect(vw, vh, mw, mh, &make(WallpaperFitMode::Contain));
            assert!(contain.x >= -1e-9 && contain.y >= -1e-9);
            assert!(contain.x + contain.width <= vw + 1e-9);
            assert!(contain.y + contain.height <= vh + 1e-9);
            assert!(((contain.width / contain.height) - media_ar).abs() / media_ar < 1e-9);
            assert!((contain.width - vw).abs() < 1e-6 || (contain.height - vh).abs() < 1e-6);
            let uv_con = contain.to_uv_rect(vw, vh);
            assert!(uv_con[0] >= -1e-5 && uv_con[1] >= -1e-5);
            assert!(uv_con[0] + uv_con[2] <= 1.0 + 1e-5);
            assert!(uv_con[1] + uv_con[3] <= 1.0 + 1e-5);

            // Stretch (note: no Tile/Fill variant exists; `"fill"` aliases to Cover): exact viewport.
            let stretch = compute_draw_rect(vw, vh, mw, mh, &make(WallpaperFitMode::Stretch));
            assert!(stretch.x.abs() < 1e-9 && stretch.y.abs() < 1e-9);
            assert!((stretch.width - vw).abs() < 1e-9 && (stretch.height - vh).abs() < 1e-9);
            assert_eq!(stretch.to_uv_rect(vw, vh), [0.0, 0.0, 1.0, 1.0]);

            // Center: never upscales above native media size, never overflows viewport, keeps AR.
            let center = compute_draw_rect(vw, vh, mw, mh, &make(WallpaperFitMode::Center));
            assert!(center.width <= mw + 1e-9 && center.height <= mh + 1e-9);
            assert!(center.width <= vw + 1e-9 && center.height <= vh + 1e-9);
            assert!(center.x >= -1e-9 && center.y >= -1e-9);
            assert!(center.x + center.width <= vw + 1e-9);
            assert!(center.y + center.height <= vh + 1e-9);
            assert!(((center.width / center.height) - media_ar).abs() / media_ar < 1e-9);
        }
    }

    // Extreme alignment values clamp identically to -1.0 / +1.0 for Stretch with zoom < 1.0.
    let zoomed_stretch = FitDisplayOptions {
        fit_mode: WallpaperFitMode::Stretch,
        align_x: 1.0,
        align_y: 1.0,
        zoom: 0.5,
        ..FitDisplayOptions::default()
    };
    let zs = compute_draw_rect(1_000.0, 500.0, 100.0, 100.0, &zoomed_stretch);
    assert!((zs.x - 500.0).abs() < 1e-9);
    assert!((zs.y - 250.0).abs() < 1e-9);
    assert!((zs.width - 500.0).abs() < 1e-9);
    assert!((zs.height - 250.0).abs() < 1e-9);
}

#[test]
fn aliases_scale_120_rounding_and_hex_sanitization_edges() {
    // Fit mode aliases (`"fill"` -> Cover; no Tile variant, unknown aliases fall back to Auto).
    assert_eq!(WallpaperFitMode::parse("fill"), WallpaperFitMode::Cover);
    assert_eq!(WallpaperFitMode::parse("CoVeR"), WallpaperFitMode::Cover);
    assert_eq!(WallpaperFitMode::parse("adaptive"), WallpaperFitMode::Auto);
    assert_eq!(WallpaperFitMode::parse("   "), WallpaperFitMode::Auto);
    assert_eq!(WallpaperFitMode::parse("fit"), WallpaperFitMode::Contain);
    assert_eq!(WallpaperFitMode::parse("inside"), WallpaperFitMode::Contain);
    assert_eq!(WallpaperFitMode::parse("fill-stretch"), WallpaperFitMode::Stretch);
    assert_eq!(WallpaperFitMode::parse("distort"), WallpaperFitMode::Stretch);
    assert_eq!(WallpaperFitMode::parse("original"), WallpaperFitMode::Center);
    assert_eq!(WallpaperFitMode::parse("original_center"), WallpaperFitMode::Center);
    assert_eq!(WallpaperFitMode::parse("none"), WallpaperFitMode::Center);
    assert_eq!(WallpaperFitMode::parse("tile"), WallpaperFitMode::Auto);

    assert_eq!(physical_size_from_scale_120(0, 100, 120), (1, 100));
    assert_eq!(physical_size_from_scale_120(100, 0, 120), (100, 1));
    assert_eq!(physical_size_from_scale_120(1, 1, 1), (1, 1));
    assert_eq!(physical_size_from_scale_120(1, 1, 180), (2, 2));
    assert_eq!(physical_size_from_scale_120(1_000, 500, 240), (2_000, 1_000));
    assert_eq!(physical_size_from_scale_120(1_000, 500, 121), (1_008, 504));
    assert_eq!(physical_size_from_scale_120(u32::MAX, 100, 120), (u32::MAX, 100));

    for bad in ["", "#", "#123", "#12345", "#1234567", "#123456789", "#gggggg", "12345z"] {
        assert_eq!(sanitize_bg_hex(bad), DEFAULT_BG_HEX, "bad hex should fallback: {bad}");
    }
    assert_eq!(sanitize_bg_hex("000000"), "#000000");
    assert_eq!(sanitize_bg_hex("#FFFFFF"), "#ffffff");
    assert_eq!(sanitize_bg_hex("#80112233"), "#112233");
    assert_eq!(parse_bg_hex_rgb("000000"), (0.0, 0.0, 0.0));
    assert_eq!(parse_bg_hex_rgb("#FFFFFF"), (1.0, 1.0, 1.0));
    let (dr, dg, db) = parse_bg_hex_rgb("invalid");
    assert!((dr - 11.0 / 255.0).abs() < 1e-6);
    assert!((dg - 15.0 / 255.0).abs() < 1e-6);
    assert!((db - 20.0 / 255.0).abs() < 1e-6);
}

#[test]
fn compute_draw_rect_and_uv_rect_handle_zero_negative_tiny_and_non_finite_dims() {
    let dims = [
        -1920.0,
        0.0,
        1e-6,
        1.0,
        f64::NAN,
        f64::INFINITY,
        f64::NEG_INFINITY,
    ];
    for mode in WallpaperFitMode::ALL {
        let display = FitDisplayOptions {
            fit_mode: mode,
            align_x: f64::NAN,
            align_y: f64::INFINITY,
            zoom: f64::NEG_INFINITY,
            ..FitDisplayOptions::default()
        };
        for &vw in &dims {
            for &vh in &dims {
                let rect = compute_draw_rect(vw, vh, vw, vh, &display);
                assert!(rect.x.is_finite());
                assert!(rect.y.is_finite());
                assert!(rect.width.is_finite() && rect.width >= 1.0);
                assert!(rect.height.is_finite() && rect.height >= 1.0);
                let uv = rect.to_uv_rect(vw, vh);
                assert!(uv.iter().all(|c| c.is_finite()));
                assert!(uv[2] >= 1e-6 && uv[3] >= 1e-6);
            }
        }
    }
    let mixed = compute_draw_rect(
        f64::INFINITY,
        1080.0,
        f64::INFINITY,
        1080.0,
        &FitDisplayOptions::default(),
    );
    assert!(mixed.x.is_finite() && mixed.y.is_finite());
    assert!(mixed.width.is_finite() && mixed.height.is_finite());
}
