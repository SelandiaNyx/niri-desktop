//! Focused unit tests for `daemon::app_commands`.

use super::controls::apply_sanitized_display_options;
use super::media_load::{
    MAX_CROSSFADE_MS, MAX_MEDIA_PATH_BYTES, clamp_crossfade_ms, sanitize_hwdec_token,
    validate_wallpaper_media_path,
};
use crate::fit::{FitDisplayOptions, WallpaperFitMode};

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
