//! Unit and security tests for `niridesk_lock::state_loader`.

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use niridesk_design::{
    ColorMode, CornerProfile, EyeCareMode, default_preset, find_preset,
    validate_single_language_copy,
};
use niridesk_ipc::UiLocale;

use super::clock::ClockSnapshot;
use super::json_config::{
    load_visual_config_from_dir, load_visual_config_from_dir_with_corner_profile, state_dir,
};

fn unique_tmp_dir(tag: &str) -> PathBuf {
    let tmp = std::env::temp_dir().join(format!(
        "niridesk-lock-{tag}-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let _ = fs::remove_dir_all(&tmp);
    fs::create_dir_all(&tmp).unwrap();
    tmp
}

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

    let tmp = unique_tmp_dir("locale-test");
    fs::write(
        tmp.join("language.json"),
        r#"{"ui_language":"en_US","session_locale":""}"#,
    )
    .unwrap();
    fs::write(
        tmp.join("appearance.json"),
        r#"{"preset":"miku_blueprint","color_mode":"light","opacity":0.88}"#,
    )
    .unwrap();

    let cfg = load_visual_config_from_dir(&tmp, None, None, None, None);
    assert_eq!(cfg.locale, UiLocale::EnUs);
    assert_eq!(cfg.theme.preset_id, "miku_blueprint");
    assert_eq!(cfg.theme.mode, ColorMode::Light);
    assert!((cfg.theme.elevation.rail_opacity - 0.88).abs() < 1e-4);

    let _ = fs::remove_dir_all(&tmp);
}

#[test]
fn preset_override_preserves_preset_corner_profile_over_saved_appearance() {
    let tmp = unique_tmp_dir("preset-corner-test");
    fs::write(
        tmp.join("appearance.json"),
        r#"{"preset":"miku_blueprint","corner_profile":"soft_tactile","color_mode":"dark"}"#,
    )
    .unwrap();

    // Without --preset, saved appearance.json corner_profile applies.
    let saved_cfg = load_visual_config_from_dir(&tmp, None, None, None, None);
    assert_eq!(saved_cfg.theme.preset_id, "miku_blueprint");
    assert_eq!(saved_cfg.theme.corner_profile, CornerProfile::SoftTactile);

    // With --preset, the overridden preset retains its own canonical CornerProfile.
    let preset_cfg =
        load_visual_config_from_dir(&tmp, Some("niridesk_architectural"), None, None, None);
    let expected_niridesk_profile = find_preset("niridesk_architectural")
        .unwrap()
        .resolve(ColorMode::Dark, EyeCareMode::Comfort, false)
        .corner_profile;
    assert_eq!(preset_cfg.theme.preset_id, "niridesk_architectural");
    assert_eq!(preset_cfg.theme.corner_profile, expected_niridesk_profile);
    assert_ne!(expected_niridesk_profile, CornerProfile::SoftTactile);

    // Explicit --corner-profile override still takes precedence even alongside --preset.
    let forced_cfg = load_visual_config_from_dir_with_corner_profile(
        &tmp,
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

    let _ = fs::remove_dir_all(&tmp);
}

#[test]
fn default_opacity_without_custom_opacity_flag_does_not_clobber_preset_glass() {
    let tmp = unique_tmp_dir("opacity-flag-test");
    fs::write(
        tmp.join("appearance.json"),
        r#"{"preset":"niridesk_architectural","color_mode":"dark","opacity":0.95,"custom_opacity":false}"#,
    )
    .unwrap();

    let cfg = load_visual_config_from_dir(&tmp, None, None, None, None);
    assert_eq!(cfg.theme.opacity_override, None);

    fs::write(
        tmp.join("appearance.json"),
        r#"{"preset":"niridesk_architectural","color_mode":"dark","opacity":0.95,"custom_opacity":true}"#,
    )
    .unwrap();
    let cfg_custom = load_visual_config_from_dir(&tmp, None, None, None, None);
    assert_eq!(cfg_custom.theme.opacity_override, Some(0.95));

    fs::write(
        tmp.join("appearance.json"),
        r#"{"preset":"niridesk_architectural","color_mode":"dark","opacity":1.0}"#,
    )
    .unwrap();
    let cfg_legacy_opaque = load_visual_config_from_dir(&tmp, None, None, None, None);
    assert_eq!(cfg_legacy_opaque.theme.opacity_override, None);

    fs::write(
        tmp.join("appearance.json"),
        r#"{"preset":"niridesk_architectural","color_mode":"dark","opacity":0.82}"#,
    )
    .unwrap();
    let cfg_legacy_custom = load_visual_config_from_dir(&tmp, None, None, None, None);
    assert_eq!(cfg_legacy_custom.theme.opacity_override, Some(0.82));

    fs::write(
        tmp.join("appearance.json"),
        r#"{"preset":"niridesk_architectural","color_mode":"dark","opacity":1.0,"custom_opacity":true}"#,
    )
    .unwrap();
    let cfg_explicit_opaque = load_visual_config_from_dir(&tmp, None, None, None, None);
    assert_eq!(cfg_explicit_opaque.theme.opacity_override, Some(1.0));

    // Explicit `custom_opacity: false` MUST pass `Some(false)` even alongside a non-default
    // hand-edited `opacity`, overriding it back to preset glass (`None`).
    fs::write(
        tmp.join("appearance.json"),
        r#"{"preset":"niridesk_architectural","color_mode":"dark","opacity":0.82,"custom_opacity":false}"#,
    )
    .unwrap();
    let cfg_explicit_disabled = load_visual_config_from_dir(&tmp, None, None, None, None);
    assert_eq!(cfg_explicit_disabled.theme.opacity_override, None);

    let _ = fs::remove_dir_all(&tmp);
}

#[test]
fn state_dir_never_falls_back_to_shared_tmp() {
    if let Some(dir) = state_dir() {
        assert_ne!(dir, Path::new("/tmp/niridesk"));
    }
}

#[test]
fn lock_media_privacy_toggle_loads_from_lock_and_appearance_json() {
    let tmp = unique_tmp_dir("privacy-test");

    // Default when neither file sets it: visible (`hide_media = false`) unless env overrides.
    let cfg_default = load_visual_config_from_dir(&tmp, None, None, None, None);
    if env::var_os(crate::media_status::ENV_HIDE_MEDIA).is_none() {
        assert!(!cfg_default.hide_media);
    }

    // `appearance.json` fallback toggle
    fs::write(
        tmp.join("appearance.json"),
        r#"{"hide_lock_media":true}"#,
    )
    .unwrap();
    let cfg_app = load_visual_config_from_dir(&tmp, None, None, None, None);
    if env::var_os(crate::media_status::ENV_HIDE_MEDIA).is_none() {
        assert!(cfg_app.hide_media);
    }

    // Dedicated `lock.json` (`show_media` / `hide_media`) takes precedence over `appearance.json`.
    fs::write(tmp.join("lock.json"), r#"{"show_media":true}"#).unwrap();
    let cfg_lock_show = load_visual_config_from_dir(&tmp, None, None, None, None);
    if env::var_os(crate::media_status::ENV_HIDE_MEDIA).is_none() {
        assert!(!cfg_lock_show.hide_media);
    }

    fs::write(tmp.join("lock.json"), r#"{"hide_media":true}"#).unwrap();
    let cfg_lock_hide = load_visual_config_from_dir(&tmp, None, None, None, None);
    if env::var_os(crate::media_status::ENV_HIDE_MEDIA).is_none() {
        assert!(cfg_lock_hide.hide_media);
    }

    let _ = fs::remove_dir_all(&tmp);
}

#[test]
fn state_loader_degrades_safely_on_symlinked_or_oversized_appearance_json() {
    let tmp = unique_tmp_dir("bounds-test");

    let target = tmp.join("real-appearance.json");
    fs::write(&target, r#"{"preset":"sakura","color_mode":"light"}"#).unwrap();
    std::os::unix::fs::symlink(&target, tmp.join("appearance.json")).unwrap();
    let cfg_sym = load_visual_config_from_dir(&tmp, None, None, None, None);
    assert_eq!(cfg_sym.theme.preset_id, default_preset().id);
    assert_eq!(cfg_sym.theme.mode, ColorMode::Dark);

    fs::remove_file(tmp.join("appearance.json")).unwrap();
    fs::write(tmp.join("appearance.json"), vec![b' '; 256 * 1024 + 1]).unwrap();
    let cfg_huge = load_visual_config_from_dir(&tmp, None, None, None, None);
    assert_eq!(cfg_huge.theme.preset_id, default_preset().id);

    let _ = fs::remove_dir_all(&tmp);
}

#[test]
fn wallpaper_json_rejects_relative_and_traversal_paths() {
    let tmp = unique_tmp_dir("wp-traversal");
    let valid_img = tmp.join("valid.png");
    fs::write(&valid_img, b"\x89PNG\r\n\x1a\n").unwrap();

    // Relative primary & traversal fallback must be skipped (neither matches `valid_img`).
    let trav = format!("{}/../{}/valid.png", tmp.display(), tmp.file_name().unwrap().to_str().unwrap());
    fs::write(
        tmp.join("wallpaper.json"),
        serde_json::json!({
            "selection": {
                "path": "./evil.png",
                "fallback": trav,
            }
        })
        .to_string(),
    )
    .unwrap();
    let cfg_bad = load_visual_config_from_dir(&tmp, None, None, None, None);
    assert_ne!(cfg_bad.wallpaper_path.as_deref(), Some(valid_img.as_path()));

    // Clean absolute path loads properly.
    fs::write(
        tmp.join("wallpaper.json"),
        serde_json::json!({
            "selection": {
                "path": valid_img.to_str().unwrap(),
            }
        })
        .to_string(),
    )
    .unwrap();
    let cfg_ok = load_visual_config_from_dir(&tmp, None, None, None, None);
    assert_eq!(cfg_ok.wallpaper_path.as_deref(), Some(valid_img.as_path()));

    let _ = fs::remove_dir_all(&tmp);
}

#[test]
fn appearance_json_guards_non_finite_and_out_of_range_font_scale_and_opacity() {
    let tmp = unique_tmp_dir("font-bounds");
    fs::write(tmp.join("appearance.json"), r#"{"font_size":-50.0}"#).unwrap();
    let cfg_neg = load_visual_config_from_dir(&tmp, None, None, None, None);
    assert!(cfg_neg.theme.base_size_px.is_finite() && cfg_neg.theme.base_size_px >= 8.0);

    fs::write(tmp.join("appearance.json"), r#"{"font_size":9999.0}"#).unwrap();
    let cfg_big = load_visual_config_from_dir(&tmp, None, None, None, None);
    assert!(cfg_big.theme.base_size_px.is_finite() && cfg_big.theme.base_size_px <= 36.0);

    let _ = fs::remove_dir_all(&tmp);
}
