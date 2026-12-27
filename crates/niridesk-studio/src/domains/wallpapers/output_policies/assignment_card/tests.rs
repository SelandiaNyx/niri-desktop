//! Offline unit tests for `assignment_card`: canonical 17 Bidi/invisible format char stripping,
//! C0/C1/Unicode whitespace collapsing, scalar-bounded `'…'` truncation, single-language error
//! copy purity, output/path validation, finite float clamping, and validated IPC request builders.
//!
//! - **What this file owns**: Pure unit tests requiring no GTK display, compositor, or daemon socket.
//! - **Explicitly does NOT own**: Widget realization (`mod.rs`) or live IPC integration tests.

use niridesk_design::validate_single_language_copy;
use niridesk_ipc::UiLocale;
use niridesk_sys::{WallpaperDisplayPrefs, WallpaperdFitMode, WallpaperdLoadRequest, WallpaperdSetFitModeRequest};

use super::copy_and_sanitize::{
    ASSIGNMENT_ERROR_MAX_CHARS, ASSIGNMENT_LOG_TOKEN_MAX_CHARS, clamp_finite_f64,
    format_save_output_error, format_shuffle_displays_error, format_sync_displays_error,
    is_safe_output_name, is_safe_wallpaper_path, sanitize_assignment_display_text,
};
use super::persist::{build_validated_fit_request, build_validated_load_request};

type LoadReq = WallpaperdLoadRequest;
type FitReq = WallpaperdSetFitModeRequest;
type AudioPlayback = (bool, u8, bool);

/// Canonical 17 Unicode Bidi, zero-width, word-joiner, and BOM invisible format characters.
const ALL_17_BIDI_CHARS: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}',
    '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
    '\u{FEFF}',
];

fn make_prefs(
    mode: &str,
    align_x: f64,
    align_y: f64,
    zoom: f64,
    blur_backdrop: bool,
    bg_color: &str,
) -> WallpaperDisplayPrefs {
    WallpaperDisplayPrefs {
        mode: mode.to_string(),
        align_x,
        align_y,
        zoom,
        blur_backdrop,
        bg_color: bg_color.to_string(),
        ..WallpaperDisplayPrefs::default()
    }
}

fn assert_single_lang(loc: UiLocale, text: &str) {
    assert_eq!(
        validate_single_language_copy(loc, text),
        Ok(()),
        "copy purity violation for {loc:?}: {text:?}"
    );
}

#[test]
fn assignment_constants_and_canonical_17_bidi_stripping() {
    const {
        assert!(ASSIGNMENT_LOG_TOKEN_MAX_CHARS > 0);
        assert!(ASSIGNMENT_ERROR_MAX_CHARS > ASSIGNMENT_LOG_TOKEN_MAX_CHARS);
        assert!(ALL_17_BIDI_CHARS.len() == 17);
    }

    assert_eq!(sanitize_assignment_display_text("", 32), "");
    assert_eq!(sanitize_assignment_display_text("abc", 0), "");

    // Strip each of the canonical 17 Bidi/invisible format chars individually.
    for ch in ALL_17_BIDI_CHARS {
        let raw = format!("DP{ch}1");
        assert_eq!(
            sanitize_assignment_display_text(&raw, 32),
            "DP1",
            "invisible char {ch:?} was not stripped"
        );
    }

    // Combined 17 Bidi chars, C0 controls, DEL, C1 controls, and Unicode whitespace.
    let mut raw = String::from(" \tfoo\r\n\u{000B}\u{000C}\u{0085}");
    for ch in ALL_17_BIDI_CHARS {
        raw.push(ch);
    }
    for code in 0x00_u32..=0x1F {
        if !matches!(code, 0x09..=0x0D)
            && let Some(c) = char::from_u32(code)
        {
            raw.push(c);
        }
    }
    raw.push('\u{007F}');
    for code in 0x80_u32..=0x9F {
        if code != 0x85
            && let Some(c) = char::from_u32(code)
        {
            raw.push(c);
        }
    }
    raw.push_str("bar\u{00A0}\u{2003}\u{3000}baz  ");
    assert_eq!(sanitize_assignment_display_text(&raw, 64), "foo bar baz");

    // All whitespace (incl. VT/FF/NEL and Unicode spaces) collapses to ' ' before is_control().
    assert_eq!(
        sanitize_assignment_display_text("a\nb\rc\td\u{00A0}e\u{2003}f\u{3000}g", 64),
        "a b c d e f g"
    );
    assert_eq!(
        sanitize_assignment_display_text("d\u{000B}e\u{000C}f\u{0085}g", 64),
        "d e f g"
    );

    // Controls/Bidi/whitespace-only inputs yield empty string.
    let mut only_invisible = String::from(" \r\n\t\x00\x07\x1b\x7f\u{0085}\u{009B}\u{00A0}\u{3000}");
    for ch in ALL_17_BIDI_CHARS {
        only_invisible.push(ch);
    }
    assert_eq!(sanitize_assignment_display_text(&only_invisible, 64), "");
}

#[test]
fn sanitize_assignment_display_text_truncation_and_unicode_boundaries() {
    const {
        assert!(ASSIGNMENT_LOG_TOKEN_MAX_CHARS == 96);
        assert!(ASSIGNMENT_ERROR_MAX_CHARS == 240);
    }

    assert_eq!(sanitize_assignment_display_text("a", 1), "a");
    assert_eq!(sanitize_assignment_display_text(" a ", 1), "a");
    assert_eq!(sanitize_assignment_display_text("ab", 1), "…");
    assert_eq!(sanitize_assignment_display_text("a b", 2), "a…");
    assert_eq!(sanitize_assignment_display_text("ab", 2), "ab");
    assert_eq!(sanitize_assignment_display_text("abc", 2), "a…");
    assert_eq!(sanitize_assignment_display_text("a bc", 3), "a…");
    assert_eq!(sanitize_assignment_display_text("ab c", 3), "ab…");
    assert_eq!(sanitize_assignment_display_text("alpha beta", 7), "alpha…");
    assert_eq!(sanitize_assignment_display_text("alpha beta", 6), "alpha…");

    // Multi-byte CJK and 4-byte emoji truncate cleanly on scalar boundaries.
    assert_eq!(sanitize_assignment_display_text("壁纸显示测试", 4), "壁纸显…");
    assert_eq!(sanitize_assignment_display_text("壁纸显示", 4), "壁纸显示");
    assert_eq!(sanitize_assignment_display_text("🖥🎨🖼🌅", 3), "🖥🎨…");
    assert_eq!(sanitize_assignment_display_text("🖥 🎨🖼", 3), "🖥…");

    // Exact constant bounds and idempotence.
    let long = "z".repeat(ASSIGNMENT_ERROR_MAX_CHARS + 64);
    for limit in [ASSIGNMENT_LOG_TOKEN_MAX_CHARS, ASSIGNMENT_ERROR_MAX_CHARS] {
        let out = sanitize_assignment_display_text(&long, limit);
        assert_eq!(out.chars().count(), limit);
        assert!(out.ends_with('…'));
        assert_eq!(sanitize_assignment_display_text(&out, limit), out);
    }
}

#[test]
fn error_formatters_sanitize_truncate_and_obey_single_language_purity() {
    let zh_err = "写入失败\n\u{202E}权限不足\x00\u{0085}";
    let en_err = "permission denied\r\n\u{2069}disk full\x07\u{009B}";

    for msg in [
        format_save_output_error(zh_err, UiLocale::ZhCn),
        format_sync_displays_error(zh_err, UiLocale::ZhCn),
        format_shuffle_displays_error(zh_err, UiLocale::ZhCn),
    ] {
        assert!(!msg.contains(['\r', '\n', '\t', '\0', '\u{0085}', '\u{202E}']));
        assert!(msg.contains("写入失败 权限不足"));
        assert_single_lang(UiLocale::ZhCn, &msg);
    }

    for msg in [
        format_save_output_error(en_err, UiLocale::EnUs),
        format_sync_displays_error(en_err, UiLocale::EnUs),
        format_shuffle_displays_error(en_err, UiLocale::EnUs),
    ] {
        assert!(!msg.contains(['\r', '\n', '\t', '\x07', '\u{009B}', '\u{2069}']));
        assert!(msg.contains("permission denied disk full"));
        assert_single_lang(UiLocale::EnUs, &msg);
    }

    // Empty and all-invisible error payloads still produce valid single-language messages.
    for empty_err in ["", " \r\n\t\u{202E}\u{FEFF}\x00 "] {
        assert_single_lang(UiLocale::ZhCn, &format_save_output_error(empty_err, UiLocale::ZhCn));
        assert_single_lang(UiLocale::EnUs, &format_save_output_error(empty_err, UiLocale::EnUs));
    }

    // Oversized error payload is capped at ASSIGNMENT_ERROR_MAX_CHARS after prefix.
    let huge = "err ".repeat(ASSIGNMENT_ERROR_MAX_CHARS);
    for (prefix, msg) in [
        (
            "保存显示器壁纸配置失败：",
            format_save_output_error(&huge, UiLocale::ZhCn),
        ),
        (
            "Failed syncing displays: ",
            format_sync_displays_error(&huge, UiLocale::EnUs),
        ),
        (
            "Failed shuffling displays: ",
            format_shuffle_displays_error(&huge, UiLocale::EnUs),
        ),
    ] {
        let body = msg.strip_prefix(prefix).unwrap_or_default();
        assert!(body.ends_with('…'));
        assert!(!body.ends_with(" …"));
        assert!(body.chars().count() <= ASSIGNMENT_ERROR_MAX_CHARS);
    }
}

#[test]
fn output_name_validation_rejects_empty_padded_controls_and_all_17_bidi() {
    for valid in ["DP-1", "HDMI-A-1", "eDP-1", "winit-1", "headless-0", "HEADLESS-1", "DP-6"] {
        assert!(is_safe_output_name(valid), "expected valid: {valid:?}");
    }

    for invalid in [
        "",
        " ",
        "\t",
        " DP-1",
        "DP-1 ",
        "DP 1",
        "DP\u{00A0}1",
        "DP\u{2003}1",
        "DP\u{3000}1",
        "\u{00A0}DP-1",
        "DP-1\u{3000}",
        "DP-1\n",
        "DP-1\r",
        "DP\t1",
        "DP\x001",
        "DP\x0b1",
        "DP\x0c1",
        "DP\x1b1",
        "DP\x7f1",
        "DP\u{0085}1",
        "DP\u{009B}1",
    ] {
        assert!(!is_safe_output_name(invalid), "expected invalid: {invalid:?}");
    }

    for ch in ALL_17_BIDI_CHARS {
        assert!(!is_safe_output_name(&format!("{ch}DP-1")), "prefix {ch:?}");
        assert!(!is_safe_output_name(&format!("DP-{ch}1")), "infix {ch:?}");
        assert!(!is_safe_output_name(&format!("DP-1{ch}")), "suffix {ch:?}");
    }
}

#[test]
fn wallpaper_path_validation_allows_unicode_spaces_and_rejects_controls_bidi() {
    // Spaces (including leading/trailing) and Unicode filenames remain permitted for paths.
    for valid in [
        "media/My Walls/星空壁纸.mp4",
        "/mnt/media/walls/scene 01.png",
        " relative/spaced path.jpg ",
        "walls/a\u{00A0}b.webp",
    ] {
        assert!(is_safe_wallpaper_path(valid), "expected valid: {valid:?}");
    }

    for invalid in [
        "",
        "walls/bad\0.mp4",
        "walls/bad\r.mp4",
        "walls/bad\n.mp4",
        "walls/bad\t.mp4",
        "walls/bad\x0b.mp4",
        "walls/bad\x0c.mp4",
        "walls/bad\x1b.mp4",
        "walls/bad\x7f.mp4",
        "walls/bad\u{0085}.mp4",
        "walls/bad\u{009B}.mp4",
    ] {
        assert!(!is_safe_wallpaper_path(invalid), "expected invalid: {invalid:?}");
    }

    for ch in ALL_17_BIDI_CHARS {
        assert!(!is_safe_wallpaper_path(&format!("{ch}walls/a.png")), "prefix {ch:?}");
        assert!(!is_safe_wallpaper_path(&format!("walls/{ch}a.png")), "infix {ch:?}");
        assert!(!is_safe_wallpaper_path(&format!("walls/a.png{ch}")), "suffix {ch:?}");
    }
}

#[test]
fn clamp_finite_f64_handles_non_finite_inverted_bounds_and_extremes() {
    const ZOOM_MIN: f64 = 0.5;
    const ZOOM_MAX: f64 = 2.5;
    const ALIGN_MIN: f64 = -1.0;
    const ALIGN_MAX: f64 = 1.0;
    const {
        assert!(ZOOM_MIN.is_finite() && ZOOM_MAX.is_finite() && ZOOM_MIN < ZOOM_MAX);
        assert!(ALIGN_MIN.is_finite() && ALIGN_MAX.is_finite() && ALIGN_MIN < ALIGN_MAX);
    }

    // Non-finite values always return fallback.
    assert_eq!(clamp_finite_f64(f64::NAN, -1.0, 1.0, 0.0), 0.0);
    assert_eq!(clamp_finite_f64(f64::INFINITY, 0.5, 2.5, 1.0), 1.0);
    assert_eq!(clamp_finite_f64(f64::NEG_INFINITY, 0.5, 2.5, 1.0), 1.0);

    // Non-finite bounds always return fallback even for finite in-range values.
    assert_eq!(clamp_finite_f64(0.5, f64::NAN, 1.0, 0.0), 0.0);
    assert_eq!(clamp_finite_f64(0.5, 0.0, f64::NAN, 0.25), 0.25);
    assert_eq!(clamp_finite_f64(0.5, f64::NEG_INFINITY, 1.0, 0.5), 0.5);
    assert_eq!(clamp_finite_f64(0.5, 0.0, f64::INFINITY, 1.0), 1.0);

    // Normal, inverted, and degenerate equal bounds.
    assert_eq!(clamp_finite_f64(9.0, 0.5, 2.5, 1.0), 2.5);
    assert_eq!(clamp_finite_f64(-9.0, 0.5, 2.5, 1.0), 0.5);
    assert_eq!(clamp_finite_f64(1.5, 2.5, 0.5, 1.0), 1.5);
    assert_eq!(clamp_finite_f64(9.0, 2.5, 0.5, 1.0), 2.5);
    assert_eq!(clamp_finite_f64(-9.0, 2.5, 0.5, 1.0), 0.5);
    assert_eq!(clamp_finite_f64(0.0, 1.25, 1.25, 0.0), 1.25);
    assert_eq!(clamp_finite_f64(f64::NAN, 1.25, 1.25, 0.0), 0.0);

    // Extreme finite values and exact boundary hits.
    assert_eq!(clamp_finite_f64(f64::MAX, -1.0, 1.0, 0.0), 1.0);
    assert_eq!(clamp_finite_f64(f64::MIN, -1.0, 1.0, 0.0), -1.0);
    assert_eq!(clamp_finite_f64(f64::MIN_POSITIVE, 0.0, 1.0, 0.5), f64::MIN_POSITIVE);
    assert_eq!(clamp_finite_f64(-f64::MIN_POSITIVE, 0.0, 1.0, 0.5), 0.0);
    assert_eq!(clamp_finite_f64(-1.0, -1.0, 1.0, 0.0), -1.0);
    assert_eq!(clamp_finite_f64(1.0, -1.0, 1.0, 0.0), 1.0);
}

#[test]
fn build_validated_load_request_rejects_unsafe_inputs_and_clamps_all_fields() {
    let poisoned = make_prefs(
        "cover",
        f64::NAN,
        f64::INFINITY,
        f64::NEG_INFINITY,
        true,
        "not-a-color\u{202E}",
    );

    assert!(build_validated_load_request("DP-1\n", "walls/a.png".to_string(), &poisoned, None).is_none());
    assert!(build_validated_load_request(" DP-1", "walls/a.png".to_string(), &poisoned, None).is_none());
    assert!(build_validated_load_request("DP-1", "walls/a\0.png".to_string(), &poisoned, None).is_none());
    assert!(build_validated_load_request("DP-1", String::new(), &poisoned, None).is_none());

    for ch in ALL_17_BIDI_CHARS {
        let bad_out = format!("DP-{ch}1");
        let bad_path = format!("walls/{ch}a.png");
        assert!(build_validated_load_request(&bad_out, "walls/a.png".to_string(), &poisoned, None).is_none());
        assert!(build_validated_load_request("DP-1", bad_path, &poisoned, None).is_none());
    }

    // Audio tuple present with volume > 100 clamps to 100; non-finite geometry defaults safely.
    let audio: AudioPlayback = (true, 250, true);
    let req: LoadReq = build_validated_load_request(
        "DP-1",
        "media/valid wall.png".to_string(),
        &poisoned,
        Some(audio),
    )
    .expect("valid output and path should construct load request");
    assert_eq!(req.output.as_deref(), Some("DP-1"));
    assert_eq!(req.fit_mode, Some(WallpaperdFitMode::Cover));
    assert_eq!(req.align_x, Some(0.0));
    assert_eq!(req.align_y, Some(0.0));
    assert_eq!(req.zoom, Some(1.0));
    assert_eq!(req.bg_color.as_deref(), Some("#0b0f14"));
    assert_eq!(req.blur_backdrop, Some(true));
    assert_eq!(req.volume, Some(100));
    assert_eq!(req.finite_playback, Some(true));
    assert_eq!(req.muted, Some(true));

    // Audio tuple None leaves playback/volume/muted unset; out-of-range finite values clamp cleanly.
    let ranged = make_prefs("contain", -5.0, 5.0, 0.0, false, "#FF112233");
    let req_no_audio: LoadReq = build_validated_load_request(
        "HDMI-A-1",
        "media/wall.mp4".to_string(),
        &ranged,
        None,
    )
    .expect("valid request without audio");
    assert_eq!(req_no_audio.fit_mode, Some(WallpaperdFitMode::Contain));
    assert_eq!(req_no_audio.align_x, Some(-1.0));
    assert_eq!(req_no_audio.align_y, Some(1.0));
    assert_eq!(req_no_audio.zoom, Some(1.0));
    assert_eq!(req_no_audio.bg_color.as_deref(), Some("#112233"));
    assert_eq!(req_no_audio.blur_backdrop, Some(false));
    assert_eq!(req_no_audio.finite_playback, None);
    assert_eq!(req_no_audio.volume, None);
    assert_eq!(req_no_audio.muted, None);

    // Sub-minimum and super-maximum positive zoom values clamp to [0.5, 2.5].
    let low_zoom = make_prefs("stretch", 0.2, -0.3, 0.1, false, "#AABBCC");
    let req_low = build_validated_load_request("eDP-1", "walls/w.png".to_string(), &low_zoom, Some((false, 0, false)))
        .expect("valid low zoom request");
    assert_eq!(req_low.zoom, Some(0.5));
    assert_eq!(req_low.volume, Some(0));
    assert_eq!(req_low.finite_playback, Some(false));
    assert_eq!(req_low.muted, Some(false));

    let high_zoom = make_prefs("center", 0.0, 0.0, 9.0, true, "#001122");
    let req_high = build_validated_load_request("eDP-1", "walls/w.png".to_string(), &high_zoom, Some((true, u8::MAX, false)))
        .expect("valid high zoom request");
    assert_eq!(req_high.zoom, Some(2.5));
    assert_eq!(req_high.volume, Some(100));
}

#[test]
fn build_validated_fit_request_validates_outputs_and_maps_all_fit_modes() {
    let poisoned = make_prefs("auto", f64::NAN, f64::INFINITY, f64::NEG_INFINITY, true, "bad");
    assert!(build_validated_fit_request("", &poisoned, false).is_none());
    assert!(build_validated_fit_request(" HDMI-A-1", &poisoned, false).is_none());
    for ch in ALL_17_BIDI_CHARS {
        assert!(build_validated_fit_request(&format!("{ch}HDMI-A-1"), &poisoned, false).is_none());
    }

    let fit: FitReq = build_validated_fit_request("DP-1", &poisoned, true)
        .expect("valid output should construct fit request");
    assert_eq!(fit.output.as_deref(), Some("DP-1"));
    assert_eq!(fit.fit_mode, WallpaperdFitMode::Auto);
    assert_eq!(fit.align_x, Some(0.0));
    assert_eq!(fit.align_y, Some(0.0));
    assert_eq!(fit.zoom, Some(1.0));
    assert_eq!(fit.bg_color.as_deref(), Some("#0b0f14"));
    assert_eq!(fit.blur_backdrop, Some(true));
    assert_eq!(fit.finite_playback, Some(true));

    for (mode_str, expected_mode) in [
        ("auto", WallpaperdFitMode::Auto),
        ("cover", WallpaperdFitMode::Cover),
        ("contain", WallpaperdFitMode::Contain),
        ("stretch", WallpaperdFitMode::Stretch),
        ("center", WallpaperdFitMode::Center),
        ("unknown-fallback", WallpaperdFitMode::Auto),
    ] {
        let prefs = make_prefs(mode_str, -1.0, 1.0, 2.5, false, "#224466");
        let req = build_validated_fit_request("DP-2", &prefs, false)
            .expect("valid fit request");
        assert_eq!(req.fit_mode, expected_mode);
        assert_eq!(req.align_x, Some(-1.0));
        assert_eq!(req.align_y, Some(1.0));
        assert_eq!(req.zoom, Some(2.5));
        assert_eq!(req.bg_color.as_deref(), Some("#224466"));
        assert_eq!(req.blur_backdrop, Some(false));
        assert_eq!(req.finite_playback, Some(false));
    }
}

#[test]
fn error_formatters_preserve_unicode_and_bound_multibyte_payloads() {
    let mixed_zh = "壁纸\u{200B}同步\t失败\u{3000}🎨\u{202E}\u{000C}重试\x7f";
    let mixed_en = "sync\u{2066}failed\u{00A0}🎨\u{202C}\u{000B}retry\x1b";

    for msg in [
        format_save_output_error(mixed_zh, UiLocale::ZhCn),
        format_sync_displays_error(mixed_zh, UiLocale::ZhCn),
        format_shuffle_displays_error(mixed_zh, UiLocale::ZhCn),
    ] {
        assert!(msg.contains("壁纸同步 失败 🎨 重试"));
        assert!(!msg.contains(['\u{200B}', '\u{202E}', '\u{000C}', '\x7f', '\t']));
        assert_single_lang(UiLocale::ZhCn, &msg);
    }

    for msg in [
        format_save_output_error(mixed_en, UiLocale::EnUs),
        format_sync_displays_error(mixed_en, UiLocale::EnUs),
        format_shuffle_displays_error(mixed_en, UiLocale::EnUs),
    ] {
        assert!(msg.contains("syncfailed 🎨 retry"));
        assert!(!msg.contains(['\u{2066}', '\u{202C}', '\u{000B}', '\x1b', '\u{00A0}']));
        assert_single_lang(UiLocale::EnUs, &msg);
    }

    // Multi-byte CJK + emoji payloads truncate cleanly on scalar boundaries at exact limit.
    let long_cjk = "壁纸错误".repeat(ASSIGNMENT_ERROR_MAX_CHARS);
    let zh_msg = format_sync_displays_error(&long_cjk, UiLocale::ZhCn);
    let zh_body = zh_msg.strip_prefix("同步多屏壁纸失败：").unwrap_or_default();
    assert_eq!(zh_body.chars().count(), ASSIGNMENT_ERROR_MAX_CHARS);
    assert!(zh_body.ends_with('…'));
    assert_single_lang(UiLocale::ZhCn, &zh_msg);

    let long_emoji = "🖥".repeat(ASSIGNMENT_LOG_TOKEN_MAX_CHARS + 20);
    let tok = sanitize_assignment_display_text(&long_emoji, ASSIGNMENT_LOG_TOKEN_MAX_CHARS);
    assert_eq!(tok.chars().count(), ASSIGNMENT_LOG_TOKEN_MAX_CHARS);
    assert!(tok.ends_with('…'));
    assert_eq!(sanitize_assignment_display_text(&tok, ASSIGNMENT_LOG_TOKEN_MAX_CHARS), tok);
}

#[test]
fn request_builders_boundary_volumes_colors_and_degenerate_floats() {
    // Negative zero and subnormal values stay finite within bounds.
    let neg_zero = clamp_finite_f64(-0.0, -1.0, 1.0, 0.5);
    assert!(neg_zero.is_finite() && neg_zero == 0.0);
    let subnormal = f64::MIN_POSITIVE / 2.0;
    assert_eq!(clamp_finite_f64(subnormal, 0.0, 1.0, 0.5), subnormal);

    // Volume boundary values: 99, 100, and 101 clamp cleanly to max 100.
    let prefs = make_prefs("cover", 0.0, 0.0, 1.0, false, "");
    for (raw_vol, expected_vol) in [(0_u8, 0_u8), (99, 99), (100, 100), (101, 100)] {
        let req = build_validated_load_request(
            "DP-1",
            "walls/space\u{00A0}name.png".to_string(),
            &prefs,
            Some((false, raw_vol, false)),
        )
        .expect("valid request with volume boundary");
        assert_eq!(req.volume, Some(expected_vol));
        assert_eq!(req.bg_color.as_deref(), Some("#0b0f14"));
    }

    // Fit request rejects output names with internal/trailing Unicode space or control chars.
    for bad_out in ["DP-1\u{00A0}", "DP\u{2003}-1", "DP-1\x7f", "DP-1\u{0085}"] {
        assert!(build_validated_fit_request(bad_out, &prefs, true).is_none());
    }

    // Case/whitespace-padded fit mode strings normalize cleanly to Cover.
    let fallback_prefs = make_prefs(" COVER ", 0.0, 0.0, 1.0, true, "#123456");
    let fit = build_validated_fit_request("DP-1", &fallback_prefs, false)
        .expect("valid fit request with normalized mode");
    assert_eq!(fit.fit_mode, WallpaperdFitMode::Cover);
    assert_eq!(fit.bg_color.as_deref(), Some("#123456"));
}
