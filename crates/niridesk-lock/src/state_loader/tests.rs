//! Unit and security tests for `niridesk_lock::state_loader`.

use std::env;
use std::fs;
use std::path::Path;

use niridesk_design::{
    ColorMode, CornerProfile, EyeCareMode, default_preset, find_preset,
    validate_single_language_copy,
};
use niridesk_ipc::UiLocale;

use super::clock::ClockSnapshot;
use super::json_config::{
    load_visual_config_from_dir, load_visual_config_from_dir_with_corner_profile, state_dir,
};

const BIDI_CONTROLS: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}',
    '\u{202B}', '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}',
    '\u{2068}', '\u{2069}', '\u{FEFF}',
];

const UNICODE_WS_NON_CTRL: [char; 18] = [
    '\u{00A0}', '\u{1680}', '\u{2000}', '\u{2001}', '\u{2002}', '\u{2003}', '\u{2004}',
    '\u{2005}', '\u{2006}', '\u{2007}', '\u{2008}', '\u{2009}', '\u{200A}', '\u{2028}',
    '\u{2029}', '\u{202F}', '\u{205F}', '\u{3000}',
];

fn c0_c1_controls() -> Vec<char> {
    let mut out = Vec::with_capacity(65);
    for c in '\u{0000}'..='\u{001F}' {
        out.push(c);
    }
    out.push('\u{007F}');
    for c in '\u{0080}'..='\u{009F}' {
        out.push(c);
    }
    out
}

use niridesk_sys::fs_safe::transaction::PrivateStage;

#[test]
fn clock_snapshot_and_state_dir_respect_strict_single_language_locale() {
    let zh_clock = ClockSnapshot::from_unix_timestamp_for_locale(1_733_659_200, UiLocale::ZhCn);
    assert_eq!(
        validate_single_language_copy(UiLocale::ZhCn, &zh_clock.date_subtitle),
        Ok(())
    );
    assert!(zh_clock.date_subtitle.contains('月') && zh_clock.date_subtitle.contains("星期"));

    let en_clock = ClockSnapshot::from_unix_timestamp_for_locale(1_733_659_200, UiLocale::EnUs);
    assert_eq!(
        validate_single_language_copy(UiLocale::EnUs, &en_clock.date_subtitle),
        Ok(())
    );
    assert!(en_clock.date_subtitle.is_ascii());

    let tmp = PrivateStage::in_runtime("locale-test").unwrap();
    fs::write(
        tmp.path().join("language.json"),
        r#"{"ui_language":"en_US","session_locale":""}"#,
    )
    .unwrap();
    fs::write(
        tmp.path().join("appearance.json"),
        r#"{"preset":"miku_blueprint","color_mode":"light","opacity":0.88}"#,
    )
    .unwrap();

    let cfg = load_visual_config_from_dir(tmp.path(), None, None, None, None);
    assert_eq!(cfg.locale, UiLocale::EnUs);
    assert_eq!(cfg.theme.preset_id, "miku_blueprint");
    assert_eq!(cfg.theme.mode, ColorMode::Light);
    assert!((cfg.theme.elevation.rail_opacity - 0.88).abs() < 1e-4);
}

#[test]
fn preset_override_preserves_preset_corner_profile_over_saved_appearance() {
    let tmp = PrivateStage::in_runtime("preset-corner-test").unwrap();
    fs::write(
        tmp.path().join("appearance.json"),
        r#"{"preset":"miku_blueprint","corner_profile":"soft_tactile","color_mode":"dark"}"#,
    )
    .unwrap();

    // Without --preset, saved appearance.json corner_profile applies.
    let saved_cfg = load_visual_config_from_dir(tmp.path(), None, None, None, None);
    assert_eq!(saved_cfg.theme.preset_id, "miku_blueprint");
    assert_eq!(saved_cfg.theme.corner_profile, CornerProfile::SoftTactile);

    // With --preset, the overridden preset retains its own canonical CornerProfile.
    let preset_cfg =
        load_visual_config_from_dir(tmp.path(), Some("niridesk_architectural"), None, None, None);
    let expected_niridesk_profile = find_preset("niridesk_architectural")
        .unwrap()
        .resolve(ColorMode::Dark, EyeCareMode::Comfort, false)
        .corner_profile;
    assert_eq!(preset_cfg.theme.preset_id, "niridesk_architectural");
    assert_eq!(preset_cfg.theme.corner_profile, expected_niridesk_profile);
    assert_ne!(expected_niridesk_profile, CornerProfile::SoftTactile);

    // Explicit --corner-profile override still takes precedence even alongside --preset.
    let forced_cfg = load_visual_config_from_dir_with_corner_profile(
        tmp.path(),
        Some("niridesk_architectural"),
        None,
        None,
        None,
        Some(CornerProfile::TechnicalChamfer),
    );
    assert_eq!(
        forced_cfg.theme.corner_profile,
        CornerProfile::TechnicalChamfer
    );
}

#[test]
fn default_opacity_without_custom_opacity_flag_does_not_clobber_preset_glass() {
    let tmp = PrivateStage::in_runtime("opacity-flag-test").unwrap();
    fs::write(
        tmp.path().join("appearance.json"),
        r#"{"preset":"niridesk_architectural","color_mode":"dark","opacity":0.95,"custom_opacity":false}"#,
    )
    .unwrap();

    let cfg = load_visual_config_from_dir(tmp.path(), None, None, None, None);
    assert_eq!(cfg.theme.opacity_override, None);

    fs::write(
        tmp.path().join("appearance.json"),
        r#"{"preset":"niridesk_architectural","color_mode":"dark","opacity":0.95,"custom_opacity":true}"#,
    )
    .unwrap();
    let cfg_custom = load_visual_config_from_dir(tmp.path(), None, None, None, None);
    assert_eq!(cfg_custom.theme.opacity_override, Some(0.95));

    fs::write(
        tmp.path().join("appearance.json"),
        r#"{"preset":"niridesk_architectural","color_mode":"dark","opacity":1.0}"#,
    )
    .unwrap();
    let cfg_legacy_opaque = load_visual_config_from_dir(tmp.path(), None, None, None, None);
    assert_eq!(cfg_legacy_opaque.theme.opacity_override, None);

    fs::write(
        tmp.path().join("appearance.json"),
        r#"{"preset":"niridesk_architectural","color_mode":"dark","opacity":0.82}"#,
    )
    .unwrap();
    let cfg_legacy_custom = load_visual_config_from_dir(tmp.path(), None, None, None, None);
    assert_eq!(cfg_legacy_custom.theme.opacity_override, Some(0.82));

    fs::write(
        tmp.path().join("appearance.json"),
        r#"{"preset":"niridesk_architectural","color_mode":"dark","opacity":1.0,"custom_opacity":true}"#,
    )
    .unwrap();
    let cfg_explicit_opaque = load_visual_config_from_dir(tmp.path(), None, None, None, None);
    assert_eq!(cfg_explicit_opaque.theme.opacity_override, Some(1.0));

    // Explicit `custom_opacity: false` MUST pass `Some(false)` even alongside a non-default
    // hand-edited `opacity`, overriding it back to preset glass (`None`).
    fs::write(
        tmp.path().join("appearance.json"),
        r#"{"preset":"niridesk_architectural","color_mode":"dark","opacity":0.82,"custom_opacity":false}"#,
    )
    .unwrap();
    let cfg_explicit_disabled = load_visual_config_from_dir(tmp.path(), None, None, None, None);
    assert_eq!(cfg_explicit_disabled.theme.opacity_override, None);
}

#[test]
fn state_dir_never_falls_back_to_shared_tmp() {
    if let Some(dir) = state_dir() {
        assert_ne!(dir, Path::new("/tmp/niridesk"));
    }
}

#[test]
fn lock_media_privacy_toggle_loads_from_lock_and_appearance_json() {
    let tmp = PrivateStage::in_runtime("privacy-test").unwrap();

    // Default when neither file sets it: visible (`hide_media = false`) unless env overrides.
    let cfg_default = load_visual_config_from_dir(tmp.path(), None, None, None, None);
    if env::var_os(crate::media_status::ENV_HIDE_MEDIA).is_none() {
        assert!(!cfg_default.hide_media);
    }

    // `appearance.json` fallback toggle
    fs::write(
        tmp.path().join("appearance.json"),
        r#"{"hide_lock_media":true}"#,
    )
    .unwrap();
    let cfg_app = load_visual_config_from_dir(tmp.path(), None, None, None, None);
    if env::var_os(crate::media_status::ENV_HIDE_MEDIA).is_none() {
        assert!(cfg_app.hide_media);
    }

    // Dedicated `lock.json` (`show_media` / `hide_media`) takes precedence over `appearance.json`.
    fs::write(tmp.path().join("lock.json"), r#"{"show_media":true}"#).unwrap();
    let cfg_lock_show = load_visual_config_from_dir(tmp.path(), None, None, None, None);
    if env::var_os(crate::media_status::ENV_HIDE_MEDIA).is_none() {
        assert!(!cfg_lock_show.hide_media);
    }

    fs::write(tmp.path().join("lock.json"), r#"{"hide_media":true}"#).unwrap();
    let cfg_lock_hide = load_visual_config_from_dir(tmp.path(), None, None, None, None);
    if env::var_os(crate::media_status::ENV_HIDE_MEDIA).is_none() {
        assert!(cfg_lock_hide.hide_media);
    }
}

#[test]
fn state_loader_degrades_safely_on_symlinked_or_oversized_appearance_json() {
    let tmp = PrivateStage::in_runtime("bounds-test").unwrap();

    let target = tmp.path().join("real-appearance.json");
    fs::write(&target, r#"{"preset":"sakura","color_mode":"light"}"#).unwrap();
    std::os::unix::fs::symlink(&target, tmp.path().join("appearance.json")).unwrap();
    let cfg_sym = load_visual_config_from_dir(tmp.path(), None, None, None, None);
    assert_eq!(cfg_sym.theme.preset_id, default_preset().id);
    assert_eq!(cfg_sym.theme.mode, ColorMode::Dark);

    fs::remove_file(tmp.path().join("appearance.json")).unwrap();
    fs::write(tmp.path().join("appearance.json"), vec![b' '; 256 * 1024 + 1]).unwrap();
    let cfg_huge = load_visual_config_from_dir(tmp.path(), None, None, None, None);
    assert_eq!(cfg_huge.theme.preset_id, default_preset().id);
}

#[test]
fn wallpaper_json_rejects_relative_and_traversal_paths() {
    let tmp = PrivateStage::in_runtime("wp-traversal").unwrap();
    let valid_img = tmp.path().join("valid.png");
    fs::write(&valid_img, b"\x89PNG\r\n\x1a\n").unwrap();

    // Relative primary & traversal fallback must be skipped (neither matches `valid_img`).
    let trav = format!(
        "{}/../{}/valid.png",
        tmp.path().display(),
        tmp.path().file_name().unwrap().to_str().unwrap()
    );
    fs::write(
        tmp.path().join("wallpaper.json"),
        serde_json::json!({
            "selection": {
                "path": "./evil.png",
                "fallback": trav,
            }
        })
        .to_string(),
    )
    .unwrap();
    let cfg_bad = load_visual_config_from_dir(tmp.path(), None, None, None, None);
    assert_ne!(cfg_bad.wallpaper_path.as_deref(), Some(valid_img.as_path()));

    // Clean absolute path loads properly.
    fs::write(
        tmp.path().join("wallpaper.json"),
        serde_json::json!({
            "selection": {
                "path": valid_img.to_str().unwrap(),
            }
        })
        .to_string(),
    )
    .unwrap();
    let cfg_ok = load_visual_config_from_dir(tmp.path(), None, None, None, None);
    assert_eq!(cfg_ok.wallpaper_path.as_deref(), Some(valid_img.as_path()));
}

#[test]
fn appearance_json_guards_non_finite_and_out_of_range_font_scale_and_opacity() {
    let tmp = PrivateStage::in_runtime("font-bounds").unwrap();
    fs::write(tmp.path().join("appearance.json"), r#"{"font_size":-50.0}"#).unwrap();
    let cfg_neg = load_visual_config_from_dir(tmp.path(), None, None, None, None);
    assert!(cfg_neg.theme.base_size_px.is_finite() && cfg_neg.theme.base_size_px >= 8.0);

    fs::write(tmp.path().join("appearance.json"), r#"{"font_size":9999.0}"#).unwrap();
    let cfg_big = load_visual_config_from_dir(tmp.path(), None, None, None, None);
    assert!(cfg_big.theme.base_size_px.is_finite() && cfg_big.theme.base_size_px <= 36.0);
}

#[test]
fn clock_snapshot_boundaries_and_single_language_purity_across_calendar() {
    for ts in [0_i64, -86_400, 1_709_164_800, 1_735_689_599, i64::MIN, i64::MAX] {
        let zh = ClockSnapshot::from_unix_timestamp_for_locale(ts, UiLocale::ZhCn);
        let en = ClockSnapshot::from_unix_timestamp_for_locale(ts, UiLocale::EnUs);
        assert_eq!(zh.hh_mm.len(), 5);
        assert_eq!(zh.hh_mm.as_bytes()[2], b':');
        assert!(zh.seconds <= 59);
        assert_eq!(en.seconds, zh.seconds);
        assert_eq!(en.hh_mm, zh.hh_mm);
        assert_eq!(validate_single_language_copy(UiLocale::ZhCn, &zh.date_subtitle), Ok(()));
        assert_eq!(validate_single_language_copy(UiLocale::EnUs, &en.date_subtitle), Ok(()));
        assert!(en.date_subtitle.is_ascii());
    }

    // Extreme timestamps fail `localtime_r` and fall back to the deterministic epoch string.
    let min_zh = ClockSnapshot::from_unix_timestamp_for_locale(i64::MIN, UiLocale::ZhCn);
    let min_en = ClockSnapshot::from_unix_timestamp_for_locale(i64::MIN, UiLocale::EnUs);
    assert_eq!(min_zh.hh_mm, "00:00");
    assert_eq!(min_zh.seconds, 0);
    assert_eq!(min_zh.date_subtitle, "01月01日 星期四");
    assert_eq!(min_en.date_subtitle, "Thu, Jan 01");

    // Sweep 12 months + 7 weekdays (every day over a year starting 2024-01-01).
    let base = 1_704_067_200_i64;
    for day in 0..366_i64 {
        let ts = base + day * 86_400;
        let zh = ClockSnapshot::from_unix_timestamp_for_locale(ts, UiLocale::ZhCn);
        let en = ClockSnapshot::from_unix_timestamp_for_locale(ts, UiLocale::EnUs);
        assert_eq!(validate_single_language_copy(UiLocale::ZhCn, &zh.date_subtitle), Ok(()));
        assert_eq!(validate_single_language_copy(UiLocale::EnUs, &en.date_subtitle), Ok(()));
        assert!(en.date_subtitle.is_ascii());
    }
}

#[test]
fn locale_resolution_precedence_and_system_sentinel() {
    let tmp = PrivateStage::in_runtime("locale-precedence").unwrap();

    // `app.locale` wins over `app.ui_language`, `lang.ui_language`, and `lang.session_locale`.
    fs::write(
        tmp.path().join("language.json"),
        r#"{"ui_language":"zh_CN","session_locale":"zh_CN"}"#,
    )
    .unwrap();
    fs::write(
        tmp.path().join("appearance.json"),
        r#"{"locale":"en_US","ui_language":"zh_CN"}"#,
    )
    .unwrap();
    assert_eq!(
        load_visual_config_from_dir(tmp.path(), None, None, None, None).locale,
        UiLocale::EnUs
    );

    // Explicit `locale_override` always wins over all JSON files.
    assert_eq!(
        load_visual_config_from_dir(tmp.path(), None, None, None, Some(UiLocale::ZhCn)).locale,
        UiLocale::ZhCn
    );

    // `app.locale = " SYSTEM "` or invalid falls back to `app.ui_language` before `lang.*`.
    for bad in [" SYSTEM ", "invalid", ""] {
        let j = serde_json::json!({"locale": bad, "ui_language": "en_US"}).to_string();
        fs::write(tmp.path().join("appearance.json"), j).unwrap();
        assert_eq!(load_visual_config_from_dir(tmp.path(), None, None, None, None).locale, UiLocale::EnUs);
    }
    // Both `app.locale` and `app.ui_language` unset/system/invalid fall through to `lang.ui_language`.
    fs::write(tmp.path().join("appearance.json"), r#"{"locale":"invalid","ui_language":"system"}"#).unwrap();
    assert_eq!(load_visual_config_from_dir(tmp.path(), None, None, None, None).locale, UiLocale::ZhCn);
    // `lang.ui_language = "system"` falls through to `lang.session_locale`.
    fs::write(tmp.path().join("language.json"), r#"{"ui_language":"system","session_locale":"en_US"}"#).unwrap();
    assert_eq!(load_visual_config_from_dir(tmp.path(), None, None, None, None).locale, UiLocale::EnUs);
}

#[test]
fn appearance_json_font_scale_font_size_and_overflow_boundaries() {
    let tmp = PrivateStage::in_runtime("font-scale-exact").unwrap();

    // `font_scale` takes precedence over `font_size`, and `niridesk_design` clamps scale
    // to [MIN_FONT_SCALE, MAX_FONT_SCALE] (0.85..=1.35) against `default_preset().typography.base_size_px`.
    let base_px = default_preset().typography.base_size_px;
    let round_px = |scale: f32| ((base_px * scale) * 10.0).round() / 10.0;
    let cases = [
        (r#"{"font_scale":0.1,"font_size":36.0}"#, round_px(niridesk_design::MIN_FONT_SCALE)),
        (r#"{"font_scale":0.5}"#, round_px(niridesk_design::MIN_FONT_SCALE)),
        (r#"{"font_scale":2.0}"#, round_px(niridesk_design::MAX_FONT_SCALE)),
        (r#"{"font_scale":5.0,"font_size":8.0}"#, round_px(niridesk_design::MAX_FONT_SCALE)),
        (r#"{"font_size":8.0}"#, round_px(niridesk_design::MIN_FONT_SCALE)),
        (r#"{"font_size":36.0}"#, round_px(niridesk_design::MAX_FONT_SCALE)),
        (r#"{"font_size":14.0}"#, round_px(1.0)),
    ];
    for (json, expected_px) in cases {
        fs::write(tmp.path().join("appearance.json"), json).unwrap();
        let cfg = load_visual_config_from_dir(tmp.path(), None, None, None, None);
        assert!(
            (cfg.theme.base_size_px - expected_px).abs() < 1e-2,
            "json={json} got={} expected={expected_px}",
            cfg.theme.base_size_px
        );
    }

    // Out-of-window `font_size` (7.99 / 36.01) and JSON overflow literals are ignored cleanly.
    let default_px = default_preset()
        .resolve(ColorMode::Dark, EyeCareMode::Comfort, false)
        .base_size_px;
    for bad in [
        r#"{"font_size":7.99}"#,
        r#"{"font_size":36.01}"#,
        r#"{"font_scale":1e309}"#,
        r#"{"font_scale":-1e309}"#,
        r#"{"opacity":1e309,"custom_opacity":true}"#,
        r#"{"opacity":-1e309,"custom_opacity":true}"#,
        r#"{"color_mode":"neon","eye_care":"laser","corner_profile":"octagonal"}"#,
    ] {
        fs::write(tmp.path().join("appearance.json"), bad).unwrap();
        let cfg = load_visual_config_from_dir(tmp.path(), None, None, None, None);
        assert!((cfg.theme.base_size_px - default_px).abs() < 1e-2, "bad={bad}");
        assert!(cfg.theme.opacity_override.is_none(), "bad={bad}");
        assert_eq!(cfg.theme.mode, ColorMode::Dark, "bad={bad}");
    }
}

#[test]
fn state_loader_handles_malformed_json_and_unicode_control_characters() {
    let tmp = PrivateStage::in_runtime("unicode-controls").unwrap();

    for raw in ["", "{", "null", "[]", r#"{"preset":123,"color_mode":true}"#] {
        fs::write(tmp.path().join("appearance.json"), raw).unwrap();
        fs::write(tmp.path().join("language.json"), raw).unwrap();
        fs::write(tmp.path().join("lock.json"), raw).unwrap();
        fs::write(tmp.path().join("wallpaper.json"), raw).unwrap();
        let cfg = load_visual_config_from_dir(tmp.path(), None, None, None, None);
        assert_eq!(cfg.theme.preset_id, default_preset().id);
        assert_eq!(cfg.theme.mode, ColorMode::Dark);
    }

    let ctrls = c0_c1_controls();
    assert_eq!(ctrls.len(), 65);
    assert_eq!(BIDI_CONTROLS.len(), 17);
    assert_eq!(UNICODE_WS_NON_CTRL.len(), 18);

    let all_weird: Vec<char> = ctrls
        .into_iter()
        .chain(BIDI_CONTROLS)
        .chain(UNICODE_WS_NON_CTRL)
        .collect();
    assert_eq!(all_weird.len(), 100);

    for ch in all_weird {
        let injected = format!("{ch}niridesk_architectural{ch}");
        let app = serde_json::json!({
            "preset": injected,
            "color_mode": format!("{ch}light"),
            "eye_care": format!("comfort{ch}"),
            "corner_profile": format!("{ch}soft_tactile"),
            "locale": format!("{ch}en_US{ch}"),
        });
        let lang = serde_json::json!({
            "ui_language": format!("{ch}zh_CN"),
            "session_locale": format!("{ch}en_US"),
        });
        fs::write(tmp.path().join("appearance.json"), app.to_string()).unwrap();
        fs::write(tmp.path().join("language.json"), lang.to_string()).unwrap();
        let cfg = load_visual_config_from_dir(tmp.path(), None, None, None, None);
        assert_eq!(cfg.theme.preset_id, default_preset().id);
        // `ColorMode::from_slug` calls `.trim()`, so Unicode whitespace (`ch.is_whitespace()`)
        // surrounding `"light"` is accepted as `ColorMode::Light`; controls/bidi are rejected.
        let expected_mode = if ch.is_whitespace() {
            ColorMode::Light
        } else {
            ColorMode::Dark
        };
        assert_eq!(cfg.theme.mode, expected_mode, "ch=U+{:04X}", ch as u32);
    }
}

#[test]
fn explicit_state_directory_does_not_inherit_personal_lock_images() {
    let tmp = PrivateStage::in_runtime("wp-independent").unwrap();
    for mode in [ColorMode::Light, ColorMode::Dark] {
        let config = load_visual_config_from_dir(tmp.path(), None, Some(mode), None, None);
        assert_eq!(config.wallpaper_path, None);
    }
    fs::write(tmp.path().join("wallpaper.json"), b"invalid").unwrap();
    let config = load_visual_config_from_dir(tmp.path(), None, None, None, None);
    assert_eq!(config.wallpaper_path, None);
}

#[test]
fn wallpaper_json_fallback_precedence_extensions_and_workshop_preview() {
    let tmp = PrivateStage::in_runtime("wp-preview").unwrap();
    let primary_png = tmp.path().join("primary.PNG");
    let fallback_webp = tmp.path().join("fallback.webp");
    let bad_svg = tmp.path().join("vector.svg");
    let no_ext = tmp.path().join("bitmap");
    fs::write(&primary_png, b"png").unwrap();
    fs::write(&fallback_webp, b"webp").unwrap();
    fs::write(&bad_svg, b"<svg/>").unwrap();
    fs::write(&no_ext, b"raw").unwrap();

    // `selection.fallback` takes precedence over `selection.path`.
    fs::write(
        tmp.path().join("wallpaper.json"),
        serde_json::json!({
            "selection": {
                "path": primary_png.to_str().unwrap(),
                "fallback": fallback_webp.to_str().unwrap(),
            }
        })
        .to_string(),
    )
    .unwrap();
    assert_eq!(
        load_visual_config_from_dir(tmp.path(), None, None, None, None)
            .wallpaper_path
            .as_deref(),
        Some(fallback_webp.as_path())
    );

    // Unsupported extension / missing extension are ignored, falling through to `primary.PNG`.
    for bad in [&bad_svg, &no_ext] {
        fs::write(
            tmp.path().join("wallpaper.json"),
            serde_json::json!({
                "selection": {
                    "fallback": bad.to_str().unwrap(),
                    "path": primary_png.to_str().unwrap(),
                }
            })
            .to_string(),
        )
        .unwrap();
        assert_eq!(
            load_visual_config_from_dir(tmp.path(), None, None, None, None)
                .wallpaper_path
                .as_deref(),
            Some(primary_png.as_path())
        );
    }

    // Workshop directory preview probe follows `jpg > png > jpeg > webp`.
    let ws_dir = tmp.path().join("workshop");
    fs::create_dir_all(&ws_dir).unwrap();
    fs::write(ws_dir.join("preview.webp"), b"w").unwrap();
    fs::write(
        tmp.path().join("wallpaper.json"),
        serde_json::json!({ "selection": { "path": ws_dir.to_str().unwrap() } }).to_string(),
    )
    .unwrap();
    assert_eq!(
        load_visual_config_from_dir(tmp.path(), None, None, None, None)
            .wallpaper_path
            .as_deref(),
        Some(ws_dir.join("preview.webp").as_path())
    );
    fs::write(ws_dir.join("preview.png"), b"p").unwrap();
    assert_eq!(
        load_visual_config_from_dir(tmp.path(), None, None, None, None)
            .wallpaper_path
            .as_deref(),
        Some(ws_dir.join("preview.png").as_path())
    );
    fs::write(ws_dir.join("preview.jpg"), b"j").unwrap();
    assert_eq!(
        load_visual_config_from_dir(tmp.path(), None, None, None, None)
            .wallpaper_path
            .as_deref(),
        Some(ws_dir.join("preview.jpg").as_path())
    );
}

#[test]
fn wallpaper_json_rejects_empty_nul_and_symlinked_or_oversized_state_files() {
    let tmp = PrivateStage::in_runtime("wp-nul-sym").unwrap();
    let valid_img = tmp.path().join("good.bmp");
    fs::write(&valid_img, b"BM").unwrap();

    fs::write(
        tmp.path().join("wallpaper.json"),
        serde_json::json!({
            "selection": {
                "path": "",
                "fallback": format!("{}\0.bmp", valid_img.display()),
            }
        })
        .to_string(),
    )
    .unwrap();
    assert_ne!(
        load_visual_config_from_dir(tmp.path(), None, None, None, None)
            .wallpaper_path
            .as_deref(),
        Some(valid_img.as_path())
    );

    // Explicit `wallpaper_override` rejects unsupported/missing/directory paths.
    let bad_txt = tmp.path().join("note.txt");
    fs::write(&bad_txt, b"hello").unwrap();
    let cfg_override_ok =
        load_visual_config_from_dir(tmp.path(), None, None, Some(&valid_img), None);
    assert_eq!(cfg_override_ok.wallpaper_path.as_deref(), Some(valid_img.as_path()));
    let cfg_override_bad =
        load_visual_config_from_dir(tmp.path(), None, None, Some(&bad_txt), None);
    assert_ne!(cfg_override_bad.wallpaper_path.as_deref(), Some(bad_txt.as_path()));
    let cfg_override_dir =
        load_visual_config_from_dir(tmp.path(), None, None, Some(tmp.path()), None);
    assert_ne!(cfg_override_dir.wallpaper_path.as_deref(), Some(tmp.path()));

    // Symlinked and oversized `lock.json` fall back safely to `appearance.json`.
    fs::write(tmp.path().join("appearance.json"), r#"{"hide_lock_media":true}"#).unwrap();
    let real_lock = tmp.path().join("real-lock.json");
    fs::write(&real_lock, r#"{"hide_media":false}"#).unwrap();
    std::os::unix::fs::symlink(&real_lock, tmp.path().join("lock.json")).unwrap();
    let cfg_sym_lock = load_visual_config_from_dir(tmp.path(), None, None, None, None);
    if env::var_os(crate::media_status::ENV_HIDE_MEDIA).is_none() {
        assert!(cfg_sym_lock.hide_media);
    }

    fs::remove_file(tmp.path().join("lock.json")).unwrap();
    fs::write(tmp.path().join("lock.json"), vec![b' '; 256 * 1024 + 1]).unwrap();
    let cfg_huge_lock = load_visual_config_from_dir(tmp.path(), None, None, None, None);
    if env::var_os(crate::media_status::ENV_HIDE_MEDIA).is_none() {
        assert!(cfg_huge_lock.hide_media);
    }

    // `lock.json` `hide_media` takes precedence over `show_media` within the same file.
    fs::write(
        tmp.path().join("lock.json"),
        r#"{"hide_media":false,"show_media":false}"#,
    )
    .unwrap();
    let cfg_hide_wins = load_visual_config_from_dir(tmp.path(), None, None, None, None);
    if env::var_os(crate::media_status::ENV_HIDE_MEDIA).is_none() {
        assert!(!cfg_hide_wins.hide_media);
    }
}
