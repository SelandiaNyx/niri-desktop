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
    assert!(matches!(WallpaperLayer::Background.to_wlr_layer(), Layer::Background));
    assert!(matches!(WallpaperLayer::Bottom.to_wlr_layer(), Layer::Bottom));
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
}
