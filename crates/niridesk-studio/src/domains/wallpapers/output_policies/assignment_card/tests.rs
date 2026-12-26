//! Offline unit tests for `assignment_card` Bidi/control sanitization, single-language error
//! copy purity, backend input validation, and non-finite float clamping.
//!
//! - **What this file owns**: Pure unit tests requiring no GTK loop, compositor, or daemon socket.
//! - **Explicitly does NOT own**: Widget realization or live IPC integration tests.

use niridesk_ipc::UiLocale;
use niridesk_sys::WallpaperDisplayPrefs;

use super::copy_and_sanitize::{
    clamp_finite_f64, format_save_output_error, format_shuffle_displays_error,
    format_sync_displays_error, is_safe_output_name, is_safe_wallpaper_path,
    sanitize_assignment_display_text,
};
use super::persist::{build_validated_fit_request, build_validated_load_request};

#[test]
fn sanitize_assignment_display_text_strips_bidi_controls_and_trims_before_ellipsis() {
    // Collapses \r/\n/\t and whitespace runs BEFORE filtering control chars, strips Bidi/C0/C1.
    let raw = " \tfoo\r\n\u{202E}bar\u{2066}\u{0000}\u{0085}baz\u{200F}\n   qux ";
    assert_eq!(sanitize_assignment_display_text(raw, 64), "foo barbaz qux");

    // Trims trailing space immediately before the truncation ellipsis.
    assert_eq!(sanitize_assignment_display_text("alpha beta", 7), "alpha…");
    assert_eq!(sanitize_assignment_display_text("abc", 0), "");

    // Error toast formatters remain strictly single-language in both locales.
    let zh_err = "写入失败\n\u{202E}权限不足";
    let en_err = "permission denied\r\n\u{2069}disk full";
    for msg in [
        format_save_output_error(zh_err, UiLocale::ZhCn),
        format_sync_displays_error(zh_err, UiLocale::ZhCn),
        format_shuffle_displays_error(zh_err, UiLocale::ZhCn),
    ] {
        assert!(!msg.contains('\n') && !msg.contains('\u{202E}'));
        assert_eq!(
            niridesk_design::validate_single_language_copy(niridesk_design::UiLocale::ZhCn, &msg),
            Ok(())
        );
    }
    for msg in [
        format_save_output_error(en_err, UiLocale::EnUs),
        format_sync_displays_error(en_err, UiLocale::EnUs),
        format_shuffle_displays_error(en_err, UiLocale::EnUs),
    ] {
        assert!(!msg.contains('\n') && !msg.contains('\u{2069}'));
        assert_eq!(
            niridesk_design::validate_single_language_copy(niridesk_design::UiLocale::EnUs, &msg),
            Ok(())
        );
    }
}

#[test]
fn backend_request_validation_rejects_unsafe_names_and_clamps_non_finite_floats() {
    assert!(is_safe_output_name("DP-1"));
    assert!(is_safe_output_name("HDMI-A-1"));
    assert!(is_safe_output_name("eDP-1"));
    assert!(!is_safe_output_name(""));
    assert!(!is_safe_output_name(" DP-1"));
    assert!(!is_safe_output_name("DP-1\n"));
    assert!(!is_safe_output_name("DP\x001"));
    assert!(!is_safe_output_name("DP-\u{202E}1"));

    assert!(is_safe_wallpaper_path("/home/user/My Walls/星空壁纸.mp4"));
    assert!(!is_safe_wallpaper_path(""));
    assert!(!is_safe_wallpaper_path("/tmp/bad\0.mp4"));
    assert!(!is_safe_wallpaper_path("/tmp/bad\r\n.mp4"));
    assert!(!is_safe_wallpaper_path("/tmp/\u{2066}bad.mp4"));

    assert_eq!(clamp_finite_f64(f64::NAN, -1.0, 1.0, 0.0), 0.0);
    assert_eq!(clamp_finite_f64(f64::INFINITY, 0.5, 2.5, 1.0), 1.0);
    assert_eq!(clamp_finite_f64(f64::NEG_INFINITY, 0.5, 2.5, 1.0), 1.0);
    assert_eq!(clamp_finite_f64(9.0, 0.5, 2.5, 1.0), 2.5);
    assert_eq!(clamp_finite_f64(1.5, 2.5, 0.5, 1.0), 1.5);
    assert_eq!(clamp_finite_f64(9.0, 2.5, 0.5, 1.0), 2.5);
    assert_eq!(clamp_finite_f64(0.5, f64::NAN, 1.0, 0.0), 0.0);
    assert_eq!(clamp_finite_f64(0.5, 0.0, f64::INFINITY, 1.0), 1.0);

    let poisoned_prefs = WallpaperDisplayPrefs {
        mode: "cover".to_string(),
        align_x: f64::NAN,
        align_y: f64::INFINITY,
        zoom: f64::NEG_INFINITY,
        blur_backdrop: true,
        bg_color: "not-a-color".to_string(),
        ..WallpaperDisplayPrefs::default()
    };

    assert!(
        build_validated_load_request("DP-1\n", "/tmp/a.png".to_string(), &poisoned_prefs, None)
            .is_none()
    );
    assert!(
        build_validated_load_request("DP-1", "/tmp/a\0.png".to_string(), &poisoned_prefs, None)
            .is_none()
    );
    assert!(build_validated_fit_request("\u{202E}HDMI-A-1", &poisoned_prefs, false).is_none());

    let req = build_validated_load_request(
        "DP-1",
        "/tmp/valid wall.png".to_string(),
        &poisoned_prefs,
        Some((true, 250, true)),
    );
    let req = req.expect("valid output and path should construct load request");
    assert_eq!(req.align_x, Some(0.0));
    assert_eq!(req.align_y, Some(0.0));
    assert_eq!(req.zoom, Some(1.0));
    assert_eq!(req.volume, Some(100));
    assert_eq!(req.finite_playback, Some(true));
    assert_eq!(req.muted, Some(true));

    let fit = build_validated_fit_request("DP-1", &poisoned_prefs, true)
        .expect("valid output should construct fit request");
    assert_eq!(fit.align_x, Some(0.0));
    assert_eq!(fit.align_y, Some(0.0));
    assert_eq!(fit.zoom, Some(1.0));
    assert_eq!(fit.finite_playback, Some(true));
}
