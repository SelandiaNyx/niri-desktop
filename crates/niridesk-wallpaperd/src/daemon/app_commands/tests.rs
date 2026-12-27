//! Focused pure-Rust unit tests for `daemon::app_commands` sanitization, path/`hwdec` guards,
//! crossfade bounds, fit-mode/layer/output parsing, media classification, and IPC payloads.

use std::path::Path;
use std::time::Duration;

use super::controls::apply_sanitized_display_options;
use super::media_load::{
    MAX_CROSSFADE_MS, MAX_MEDIA_PATH_BYTES, clamp_crossfade_ms, sanitize_hwdec_token,
    validate_wallpaper_media_path,
};
use crate::crossfade::{CrossfadePhase, CrossfadeState, DEFAULT_CROSSFADE_MS, ease_out_cubic};
use crate::fit::{DEFAULT_BG_HEX, FitDisplayOptions, WallpaperFitMode, WallpaperLayer};
use crate::image_decode::{IMAGE_EXTENSIONS, MediaKind, VIDEO_EXTENSIONS, classify_media_path};
use crate::ipc::{IpcRequest, LoadRequest, SetFitModeRequest, normalize_output_target};

#[test]
fn display_options_sanitizer_clamps_non_finite_align_zoom_and_crossfade() {
    let mut opts = FitDisplayOptions::default();
    apply_sanitized_display_options(
        &mut opts,
        Some(WallpaperFitMode::Cover),
        Some(f64::NAN),
        Some(f64::INFINITY),
        Some(-3.0),
        Some("#112233"),
        Some(false),
    );
    assert_eq!(opts.fit_mode, WallpaperFitMode::Cover);
    assert_eq!(opts.align_x, 0.0);
    assert_eq!(opts.align_y, 0.0);
    assert_eq!(opts.zoom, 1.0);
    assert_eq!(opts.bg_color, "#112233");
    assert!(!opts.blur_backdrop);

    apply_sanitized_display_options(&mut opts, None, Some(-5.0), Some(9.0), Some(10.0), None, None);
    assert_eq!(opts.align_x, -1.0);
    assert_eq!(opts.align_y, 1.0);
    assert_eq!(opts.zoom, 2.5);

    assert_eq!(clamp_crossfade_ms(300), 300);
    assert_eq!(clamp_crossfade_ms(u64::MAX), MAX_CROSSFADE_MS);
}

#[test]
fn media_path_and_hwdec_validators_reject_nul_controls_and_injection() {
    assert!(validate_wallpaper_media_path("/tmp/ok.png").is_ok());
    assert!(validate_wallpaper_media_path("   ").is_err());
    assert!(validate_wallpaper_media_path("/tmp/a\0b.png").is_err());
    assert!(validate_wallpaper_media_path("/tmp/a\nb.png").is_err());
    for ch in [
        '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}',
        '\u{202B}', '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}',
        '\u{2068}', '\u{2069}', '\u{FEFF}',
    ] {
        assert!(validate_wallpaper_media_path(&format!("/tmp/a{ch}b.png")).is_err());
    }
    assert!(
        validate_wallpaper_media_path(&format!("/{}", "a".repeat(MAX_MEDIA_PATH_BYTES))).is_err()
    );

    assert_eq!(sanitize_hwdec_token("vaapi,nvdec"), Some("vaapi,nvdec".to_string()));
    assert_eq!(sanitize_hwdec_token("auto-safe"), Some("auto-safe".to_string()));
    assert_eq!(sanitize_hwdec_token("vaapi;rm"), None);
    assert_eq!(sanitize_hwdec_token("vaapi\nfoo"), None);
    assert_eq!(sanitize_hwdec_token(&"a".repeat(33)), None);
}

#[test]
fn display_options_sanitizer_preserves_existing_values_on_none_or_invalid_floats() {
    let mut opts = FitDisplayOptions {
        fit_mode: WallpaperFitMode::Stretch,
        align_x: 0.4,
        align_y: -0.6,
        zoom: 1.75,
        bg_color: "#223344".to_string(),
        blur_backdrop: false,
    };

    apply_sanitized_display_options(&mut opts, None, None, None, None, None, None);
    assert_eq!(opts.fit_mode, WallpaperFitMode::Stretch);
    assert_eq!(opts.align_x, 0.4);
    assert_eq!(opts.align_y, -0.6);
    assert_eq!(opts.zoom, 1.75);
    assert_eq!(opts.bg_color, "#223344");
    assert!(!opts.blur_backdrop);

    for (ax, ay, z) in [
        (f64::NAN, f64::NEG_INFINITY, f64::NAN),
        (f64::INFINITY, f64::NAN, 0.0),
        (f64::NEG_INFINITY, f64::INFINITY, -0.0),
        (f64::NAN, f64::NAN, -0.5),
        (f64::NAN, f64::NAN, f64::INFINITY),
        (f64::NAN, f64::NAN, f64::NEG_INFINITY),
    ] {
        apply_sanitized_display_options(&mut opts, None, Some(ax), Some(ay), Some(z), None, None);
        assert_eq!(opts.align_x, 0.4);
        assert_eq!(opts.align_y, -0.6);
        assert_eq!(opts.zoom, 1.75);
    }
}

#[test]
fn display_options_sanitizer_clamps_boundary_values_and_sanitizes_bg_hex() {
    let mut opts = FitDisplayOptions::default();

    apply_sanitized_display_options(
        &mut opts,
        Some(WallpaperFitMode::Center),
        Some(f64::MIN),
        Some(f64::MAX),
        Some(f64::MIN_POSITIVE),
        Some("#AABBCC"),
        Some(false),
    );
    assert_eq!(opts.fit_mode, WallpaperFitMode::Center);
    assert_eq!(opts.align_x, -1.0);
    assert_eq!(opts.align_y, 1.0);
    assert_eq!(opts.zoom, 0.5);
    assert_eq!(opts.bg_color, "#aabbcc");
    assert!(!opts.blur_backdrop);

    apply_sanitized_display_options(
        &mut opts,
        None,
        Some(-0.0),
        Some(1.0),
        Some(f64::MAX),
        Some("  010203  "),
        Some(true),
    );
    assert_eq!(opts.align_x, 0.0);
    assert!(opts.align_x.is_finite());
    assert_eq!(opts.align_y, 1.0);
    assert_eq!(opts.zoom, 2.5);
    assert_eq!(opts.bg_color, "#010203");
    assert!(opts.blur_backdrop);

    // 8-digit ARGB/hex strips the alpha prefix; malformed strings fall back to DEFAULT_BG_HEX.
    apply_sanitized_display_options(&mut opts, None, None, None, None, Some("#80112233"), None);
    assert_eq!(opts.bg_color, "#112233");

    for bad_bg in [
        "",
        "#123",
        "#gggggg",
        "#1234567",
        "#123456789",
        "red",
        "#112233;drop",
    ] {
        apply_sanitized_display_options(&mut opts, None, None, None, None, Some(bad_bg), None);
        assert_eq!(opts.bg_color, DEFAULT_BG_HEX, "bad bg {bad_bg:?}");
    }
}

#[test]
fn crossfade_ms_clamp_and_ease_out_cubic_guard_bounds_and_non_finite() {
    assert_eq!(MAX_CROSSFADE_MS, crate::crossfade::MAX_CROSSFADE_MS);
    assert_eq!(clamp_crossfade_ms(0), 0);
    assert_eq!(clamp_crossfade_ms(1), 1);
    assert_eq!(clamp_crossfade_ms(300), 300);
    assert_eq!(clamp_crossfade_ms(MAX_CROSSFADE_MS - 1), MAX_CROSSFADE_MS - 1);
    assert_eq!(clamp_crossfade_ms(MAX_CROSSFADE_MS), MAX_CROSSFADE_MS);
    assert_eq!(clamp_crossfade_ms(MAX_CROSSFADE_MS + 1), MAX_CROSSFADE_MS);
    assert_eq!(clamp_crossfade_ms(u64::MAX), MAX_CROSSFADE_MS);

    for non_finite in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        assert_eq!(ease_out_cubic(non_finite), 1.0);
    }
    assert_eq!(ease_out_cubic(-0.5), 0.0);
    assert_eq!(ease_out_cubic(0.0), 0.0);
    assert!((ease_out_cubic(0.5) - 0.875).abs() < 1e-12);
    assert_eq!(ease_out_cubic(1.5), 1.0);

    let mut state = CrossfadeState::new();
    state.arm_after_snapshot(u64::MAX);
    assert_eq!(
        state.phase(),
        CrossfadePhase::AwaitingFirstFrame {
            duration: Duration::from_millis(MAX_CROSSFADE_MS),
        }
    );
    state.arm_after_snapshot(0);
    assert_eq!(state.phase(), CrossfadePhase::Idle);
}

#[test]
fn media_path_validator_enforces_empty_control_utf8_cap_and_traversal_contract() {
    for blank in ["", "   ", "\u{00A0}\u{2003}"] {
        assert_eq!(
            validate_wallpaper_media_path(blank),
            Err("wallpaper path must be non-empty"),
            "blank input {blank:?}"
        );
    }

    for code in (0_u8..=0x1F).chain(std::iter::once(0x7F)) {
        let ch = char::from(code);
        assert_eq!(
            validate_wallpaper_media_path(&format!("/tmp/a{ch}b.png")),
            Err("wallpaper path must contain no NUL, control, or Bidi format characters"),
            "ASCII control 0x{code:02X}"
        );
    }
    for c1 in ['\u{0080}', '\u{0085}', '\u{009F}'] {
        assert_eq!(
            validate_wallpaper_media_path(&format!("/tmp/a{c1}b.png")),
            Err("wallpaper path must contain no NUL, control, or Bidi format characters")
        );
    }

    let exact_ascii = format!("/{}", "a".repeat(MAX_MEDIA_PATH_BYTES - 1));
    assert_eq!(exact_ascii.len(), MAX_MEDIA_PATH_BYTES);
    assert!(validate_wallpaper_media_path(&exact_ascii).is_ok());

    let over_ascii = format!("/{}", "a".repeat(MAX_MEDIA_PATH_BYTES));
    assert_eq!(over_ascii.len(), MAX_MEDIA_PATH_BYTES + 1);
    assert_eq!(
        validate_wallpaper_media_path(&over_ascii),
        Err("wallpaper path exceeds 4096 bytes")
    );

    // 1 byte ('/') + 1365 * 3 bytes ('壁') = 4096 bytes exactly.
    let exact_utf8 = format!("/{}", "壁".repeat(1365));
    assert_eq!(exact_utf8.len(), MAX_MEDIA_PATH_BYTES);
    assert!(validate_wallpaper_media_path(&exact_utf8).is_ok());

    let over_utf8 = format!("{exact_utf8}a");
    assert_eq!(over_utf8.len(), MAX_MEDIA_PATH_BYTES + 1);
    assert_eq!(
        validate_wallpaper_media_path(&over_utf8),
        Err("wallpaper path exceeds 4096 bytes")
    );

    // Shell metacharacters are allowed because the daemon never passes paths through a shell.
    assert!(
        validate_wallpaper_media_path("/home/user/My Walls/a'b \"c\" $d & %20 \\x.png").is_ok()
    );

    // `..` path traversal segments are rejected cleanly via `Component::ParentDir`.
    assert_eq!(
        validate_wallpaper_media_path("/tmp/../wall.png"),
        Err("wallpaper path must not contain parent directory (..) traversal segments")
    );
}

#[test]
fn media_path_validator_rejects_parent_dir_segments_and_allows_inline_double_dots() {
    for traversal in ["/a/../b.png", "../wall.png", "a/..", ".."] {
        assert_eq!(
            validate_wallpaper_media_path(traversal),
            Err("wallpaper path must not contain parent directory (..) traversal segments"),
            "expected traversal rejection for {traversal:?}"
        );
    }
    assert!(validate_wallpaper_media_path("/a/sky..2.mp4").is_ok());
}

#[test]
fn hwdec_sanitizer_rejects_traversal_injection_whitespace_and_overlong_tokens() {
    let valid_32 = "a".repeat(32);
    let padded_32 = format!("  {}  ", "b".repeat(32));
    assert_eq!(sanitize_hwdec_token("vaapi"), Some("vaapi".to_string()));
    assert_eq!(
        sanitize_hwdec_token("vaapi-copy"),
        Some("vaapi-copy".to_string())
    );
    assert_eq!(
        sanitize_hwdec_token("  vulkan,vaapi+auto_1  "),
        Some("vulkan,vaapi+auto_1".to_string())
    );
    assert_eq!(sanitize_hwdec_token(&valid_32), Some(valid_32));
    assert_eq!(sanitize_hwdec_token(&padded_32), Some("b".repeat(32)));

    let invalid = [
        "",
        "   ",
        "\t\n",
        "../vaapi",
        "vaapi/../no",
        "/usr/bin/vaapi",
        "vaapi\\copy",
        "vaapi.so",
        "vaapi;id",
        "vaapi|cat",
        "vaapi&bg",
        "vaapi$HOME",
        "vaapi`id`",
        "vaapi'x",
        "vaapi\"x",
        "vaapi\0no",
        "vaapi\rno",
        "vaapi copy",
        "vaapié",
        "硬解",
    ];
    for token in invalid {
        assert_eq!(
            sanitize_hwdec_token(token),
            None,
            "expected None for {token:?}"
        );
    }
    assert_eq!(sanitize_hwdec_token(&"a".repeat(33)), None);
}

#[test]
fn fit_mode_layer_and_output_target_parsing_for_app_commands() {
    for mode in WallpaperFitMode::ALL {
        assert_eq!(WallpaperFitMode::parse(mode.as_str()), mode);
    }
    assert_eq!(WallpaperFitMode::parse("  FILL "), WallpaperFitMode::Cover);
    assert_eq!(WallpaperFitMode::parse("crop"), WallpaperFitMode::Cover);
    assert_eq!(
        WallpaperFitMode::parse("letterbox"),
        WallpaperFitMode::Contain
    );
    assert_eq!(
        WallpaperFitMode::parse("fill-stretch"),
        WallpaperFitMode::Stretch
    );
    assert_eq!(
        WallpaperFitMode::parse("original_center"),
        WallpaperFitMode::Center
    );
    assert_eq!(WallpaperFitMode::parse(""), WallpaperFitMode::Auto);
    assert_eq!(
        WallpaperFitMode::parse("unknown-mode"),
        WallpaperFitMode::Auto
    );

    assert_eq!(
        WallpaperLayer::parse_strict("background"),
        Some(WallpaperLayer::Background)
    );
    assert_eq!(
        WallpaperLayer::parse_strict(" BG "),
        Some(WallpaperLayer::Background)
    );
    assert_eq!(
        WallpaperLayer::parse_strict("BOTTOM"),
        Some(WallpaperLayer::Bottom)
    );
    assert_eq!(WallpaperLayer::parse_strict("top"), None);
    assert_eq!(WallpaperLayer::parse_strict("overlay"), None);
    assert_eq!(WallpaperLayer::parse_strict(""), None);
    assert_eq!(
        WallpaperLayer::parse_lossy("overlay"),
        WallpaperLayer::Background
    );

    for global in [None, Some(""), Some("   "), Some("all"), Some("ALL"), Some(" * ")] {
        assert_eq!(normalize_output_target(global), None);
    }
    assert_eq!(
        normalize_output_target(Some(" DP-1 ")),
        Some("DP-1".to_string())
    );
}

#[test]
fn classify_media_path_handles_image_video_uppercase_and_unknown_extensions() {
    for ext in IMAGE_EXTENSIONS {
        let lower = format!("/nonexistent/wall.{ext}");
        let upper = format!("/nonexistent/wall.{}", ext.to_ascii_uppercase());
        assert_eq!(classify_media_path(Path::new(&lower)), MediaKind::Image);
        assert_eq!(classify_media_path(Path::new(&upper)), MediaKind::Image);
    }
    for ext in VIDEO_EXTENSIONS {
        let lower = format!("/nonexistent/wall.{ext}");
        let upper = format!("/nonexistent/wall.{}", ext.to_ascii_uppercase());
        assert_eq!(classify_media_path(Path::new(&lower)), MediaKind::Video);
        assert_eq!(classify_media_path(Path::new(&upper)), MediaKind::Video);
    }
    assert_eq!(
        classify_media_path(Path::new("/nonexistent/niridesk-unit-test-no-file.xyz")),
        MediaKind::Video
    );
    assert_eq!(
        classify_media_path(Path::new("/nonexistent/niridesk-unit-test-no-ext")),
        MediaKind::Video
    );
}

#[test]
fn load_request_and_set_fit_mode_request_round_trip_json() {
    let base = LoadRequest::new("/wall/loop.mp4");
    assert_eq!(base.path, "/wall/loop.mp4");
    assert_eq!(base.output, None);
    assert_eq!(base.finite_playback, None);
    assert_eq!(base.fallback_image, None);
    assert_eq!(base.crossfade_ms, Some(DEFAULT_CROSSFADE_MS));

    let load_req = IpcRequest::Load(LoadRequest {
        output: Some("HDMI-A-1".to_string()),
        fit_mode: Some(WallpaperFitMode::Cover),
        align_x: Some(-0.25),
        align_y: Some(0.5),
        zoom: Some(1.25),
        bg_color: Some("#0b0f14".to_string()),
        blur_backdrop: Some(false),
        finite_playback: Some(true),
        paused: Some(false),
        volume: Some(50),
        muted: Some(true),
        speed: Some(1.5),
        hwdec: Some("vaapi-copy".to_string()),
        crossfade_ms: Some(600),
        layer: Some(WallpaperLayer::Bottom),
        fallback_image: Some("/wall/poster.png".to_string()),
        ..base
    });
    let encoded_load = serde_json::to_string(&load_req).expect("serialize Load request");
    let decoded_load: IpcRequest =
        serde_json::from_str(&encoded_load).expect("deserialize Load request");
    assert_eq!(decoded_load, load_req);

    // Omitted optional fields default cleanly for SetFitModeRequest.
    let minimal_fit: IpcRequest =
        serde_json::from_str(r#"{"cmd":"set_fit_mode","fit_mode":"contain"}"#)
            .expect("deserialize minimal SetFitMode request");
    assert_eq!(
        minimal_fit,
        IpcRequest::SetFitMode(SetFitModeRequest {
            fit_mode: WallpaperFitMode::Contain,
            align_x: None,
            align_y: None,
            zoom: None,
            bg_color: None,
            blur_backdrop: None,
            finite_playback: None,
            output: None,
        })
    );
}

#[test]
fn media_path_validator_handles_4byte_utf8_cap_curdir_and_unicode_whitespace() {
    for ws in ["\u{2000}", "\u{200B}", "\u{3000}"] {
        if ws.trim().is_empty() {
            assert_eq!(
                validate_wallpaper_media_path(ws),
                Err("wallpaper path must be non-empty")
            );
        } else {
            assert!(validate_wallpaper_media_path(ws).is_err());
        }
    }

    // 4-byte UTF-8 scalar ('🖼'): 1023 * 4 + 4 = 4096 bytes exactly.
    let exact_4b = format!("/{}", "a".repeat(3) + &"🖼".repeat(1023));
    assert_eq!(exact_4b.len(), MAX_MEDIA_PATH_BYTES);
    assert!(validate_wallpaper_media_path(&exact_4b).is_ok());
    let over_4b = format!("{exact_4b}!");
    assert_eq!(over_4b.len(), MAX_MEDIA_PATH_BYTES + 1);
    assert_eq!(
        validate_wallpaper_media_path(&over_4b),
        Err("wallpaper path exceeds 4096 bytes")
    );

    // Current-dir `.` segments are permitted; combined Bidi + traversal still rejects.
    assert!(validate_wallpaper_media_path("./walls/./loop.mp4").is_ok());
    assert_eq!(
        validate_wallpaper_media_path("/tmp/\u{202E}/../wall.png"),
        Err("wallpaper path must contain no NUL, control, or Bidi format characters")
    );
}

#[test]
fn hwdec_sanitizer_rejects_bidi_and_unicode_whitespace_and_allows_single_char() {
    assert_eq!(sanitize_hwdec_token("a"), Some("a".to_string()));
    assert_eq!(sanitize_hwdec_token("vaapi\u{3000}"), Some("vaapi".to_string()));
    assert_eq!(sanitize_hwdec_token("VAAPI+Vulkan,auto_2-copy"), Some("VAAPI+Vulkan,auto_2-copy".to_string()));
    for bad in [
        "vaapi\u{202E}",
        "\u{200B}vaapi",
        "vaapi\u{FEFF}copy",
        "vaapi\u{00A0}copy",
        "vaapi@1",
        "vaapi:1",
    ] {
        assert_eq!(sanitize_hwdec_token(bad), None, "expected None for {bad:?}");
    }
}

#[test]
fn display_options_sanitizer_handles_exact_bounds_and_uppercase_argb_hex() {
    let mut opts = FitDisplayOptions::default();
    apply_sanitized_display_options(
        &mut opts,
        Some(WallpaperFitMode::Contain),
        Some(-1.0),
        Some(1.0),
        Some(0.5),
        Some("  #FF112233  "),
        Some(true),
    );
    assert_eq!(opts.fit_mode, WallpaperFitMode::Contain);
    assert_eq!(opts.align_x, -1.0);
    assert_eq!(opts.align_y, 1.0);
    assert_eq!(opts.zoom, 0.5);
    assert_eq!(opts.bg_color, "#112233");
    assert!(opts.blur_backdrop);

    // Bidi character inside bg hex string falls back to DEFAULT_BG_HEX.
    apply_sanitized_display_options(
        &mut opts,
        None,
        None,
        None,
        Some(2.5),
        Some("#11\u{202E}2233"),
        None,
    );
    assert_eq!(opts.zoom, 2.5);
    assert_eq!(opts.bg_color, DEFAULT_BG_HEX);

    // Explicit JSON nulls deserialize cleanly to None for SetFitModeRequest.
    let null_fit: IpcRequest = serde_json::from_str(
        r#"{"cmd":"set_fit_mode","fit_mode":"cover","align_x":null,"align_y":null,"zoom":null,"bg_color":null,"blur_backdrop":null,"output":null}"#,
    )
    .expect("deserialize null-field SetFitMode request");
    assert_eq!(
        null_fit,
        IpcRequest::SetFitMode(SetFitModeRequest {
            fit_mode: WallpaperFitMode::Cover,
            align_x: None,
            align_y: None,
            zoom: None,
            bg_color: None,
            blur_backdrop: None,
            finite_playback: None,
            output: None,
        })
    );
}
