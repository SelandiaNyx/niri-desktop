//! Unit tests for `system_ops::kdl_and_prefs::prefs_and_tz`.
//!
//! - **What this file owns**: Validation, clamping, normalization, and round-trip tests for
//!   `default_apps`, `appearance`, `language`, and `timezone` submodules.
//! - **Explicitly does NOT own**: Niri KDL round-trip tests (`../tests.rs`) or tests requiring
//!   Polkit prompts / live `xdg-mime` mutations.

use std::env;
use std::fs;

use super::{
    AppearanceConfigFile, DefaultAppRole, LanguageConfigFile, is_valid_iana_timezone,
    set_default_app, set_system_timezone,
};
use crate::system_ops::{SystemOpsError, current_unix_ms};

#[tokio::test]
async fn default_app_role_mime_types_and_id_validation() {
    for role in DefaultAppRole::ALL {
        assert!(!role.mime_types().is_empty());
    }
    for invalid in ["", "   ", "-firefox.desktop", "dir/app.desktop", "firefox"] {
        let err = set_default_app(DefaultAppRole::Browser, invalid)
            .await
            .unwrap_err();
        assert!(
            matches!(err, SystemOpsError::Validation(_)),
            "expected validation error for {invalid:?}"
        );
    }
}

#[test]
fn appearance_config_defaults_clamps_and_normalizes_modes() {
    let tmp_dir = env::temp_dir().join(format!(
        "niridesk-prefs-appearance-{}-{}",
        std::process::id(),
        current_unix_ms()
    ));
    fs::create_dir_all(&tmp_dir).unwrap();
    let path = tmp_dir.join("appearance.json");

    // Missing file falls back cleanly to defaults.
    assert_eq!(
        AppearanceConfigFile::load_from(&path),
        AppearanceConfigFile::default()
    );

    let mut cfg = AppearanceConfigFile {
        opacity: 0.2,
        font_scale: 2.0,
        stage_ui_residence: "  ECO-on-demand ".to_string(),
        ui_gtk_renderer: "OpenGL".to_string(),
        ..AppearanceConfigFile::default()
    };
    cfg.extra.insert(
        "custom_key".to_string(),
        serde_json::Value::String("keep".to_string()),
    );
    cfg.save_to(&path).unwrap();

    let loaded = AppearanceConfigFile::load_from(&path);
    assert_eq!(loaded.opacity, 0.65);
    assert_eq!(loaded.font_scale, 1.35);
    assert_eq!(loaded.stage_ui_residence, "eco_on_demand");
    assert_eq!(loaded.ui_gtk_renderer, "gl_forced");
    assert_eq!(
        loaded.extra.get("custom_key"),
        Some(&serde_json::Value::String("keep".to_string()))
    );

    let non_finite = AppearanceConfigFile {
        opacity: f64::NAN,
        font_scale: f32::NEG_INFINITY,
        stage_ui_residence: "unknown_mode".to_string(),
        ui_gtk_renderer: "unknown_renderer".to_string(),
        ..AppearanceConfigFile::default()
    };
    non_finite.save_to(&path).unwrap();
    let loaded_nf = AppearanceConfigFile::load_from(&path);
    assert_eq!(loaded_nf.opacity, AppearanceConfigFile::default().opacity);
    assert_eq!(
        loaded_nf.font_scale,
        AppearanceConfigFile::default().font_scale
    );
    assert_eq!(loaded_nf.stage_ui_residence, "balanced_resident");
    assert_eq!(loaded_nf.ui_gtk_renderer, "vulkan_first");

    let _ = fs::remove_dir_all(&tmp_dir);
}

#[test]
fn language_config_normalization_and_clock_timezone_fallback() {
    let tmp_dir = env::temp_dir().join(format!(
        "niridesk-prefs-language-{}-{}",
        std::process::id(),
        current_unix_ms()
    ));
    fs::create_dir_all(&tmp_dir).unwrap();
    let path = tmp_dir.join("language.json");

    let cfg = LanguageConfigFile {
        ui_language: "en_GB".to_string(),
        session_locale: "en_US.UTF-8".to_string(),
        clock_sync_system_tz: false,
        clock_timezone: "../etc/passwd".to_string(),
    };
    assert_eq!(cfg.effective_clock_timezone(), None);
    cfg.save_to(&path).unwrap();

    let loaded = LanguageConfigFile::load_from(&path);
    assert_eq!(loaded.ui_language, "en_US");
    assert_eq!(loaded.session_locale, "en_US.UTF-8");
    assert!(loaded.clock_sync_system_tz);
    assert!(loaded.clock_timezone.is_empty());

    let zh_cfg = LanguageConfigFile {
        ui_language: "fr_FR".to_string(),
        ..LanguageConfigFile::default()
    };
    zh_cfg.save_to(&path).unwrap();
    assert_eq!(LanguageConfigFile::load_from(&path).ui_language, "zh_CN");

    if is_valid_iana_timezone("UTC") {
        let utc_cfg = LanguageConfigFile {
            ui_language: "en_US".to_string(),
            session_locale: String::new(),
            clock_sync_system_tz: false,
            clock_timezone: " UTC ".to_string(),
        };
        assert_eq!(utc_cfg.effective_clock_timezone(), Some("UTC"));
        utc_cfg.save_to(&path).unwrap();
        let loaded_utc = LanguageConfigFile::load_from(&path);
        assert!(!loaded_utc.clock_sync_system_tz);
        assert_eq!(loaded_utc.clock_timezone, "UTC");
    }

    let _ = fs::remove_dir_all(&tmp_dir);
}

#[tokio::test]
async fn iana_timezone_validation_rejects_traversal_and_invalid_chars() {
    let overlong = "a".repeat(65);
    for invalid in [
        "",
        "   ",
        "/UTC",
        "UTC/",
        "../etc/passwd",
        "Asia//Shanghai",
        "Asia/Sha nghai",
        overlong.as_str(),
    ] {
        assert!(
            !is_valid_iana_timezone(invalid),
            "expected invalid timezone: {invalid:?}"
        );
    }
    let err = set_system_timezone("../UTC").await.unwrap_err();
    assert!(matches!(err, SystemOpsError::Validation(_)));
}

#[tokio::test]
async fn prefs_reject_bidi_control_desktop_ids_and_clamp_font_sizes_and_locale() {
    let overlong = format!("{}.desktop", "a".repeat(250));
    for invalid in [
        "app\\evil.desktop",
        "../app.desktop",
        "app name.desktop",
        "app\u{202E}.desktop",
        "app\n.desktop",
        overlong.as_str(),
    ] {
        let err = set_default_app(DefaultAppRole::Browser, invalid)
            .await
            .unwrap_err();
        assert!(matches!(err, SystemOpsError::Validation(_)), "expected error for {invalid:?}");
    }

    let tmp_dir = env::temp_dir().join(format!(
        "niridesk-prefs-bidi-{}-{}",
        std::process::id(),
        current_unix_ms()
    ));
    fs::create_dir_all(&tmp_dir).unwrap();

    let app_path = tmp_dir.join("appearance.json");
    let app = AppearanceConfigFile {
        font_size: f64::NAN,
        mono_size: 999.0,
        font: "Noto\u{202E}\x07 Sans".to_string(),
        mono_font: "JetBrains\nMono".to_string(),
        icon_theme: Some("Papirus\u{061C}".to_string()),
        ..AppearanceConfigFile::default()
    };
    app.save_to(&app_path).unwrap();
    let loaded_app = AppearanceConfigFile::load_from(&app_path);
    assert_eq!(loaded_app.font_size, 14.0);
    assert_eq!(loaded_app.mono_size, 48.0);
    assert_eq!(loaded_app.font, "Noto Sans");
    assert_eq!(loaded_app.mono_font, "JetBrainsMono");
    assert_eq!(loaded_app.icon_theme.as_deref(), Some("Papirus"));

    let lang_path = tmp_dir.join("language.json");
    let lang = LanguageConfigFile {
        session_locale: "en_US.UTF-8\nINJECT=1".to_string(),
        ..LanguageConfigFile::default()
    };
    lang.save_to(&lang_path).unwrap();
    assert!(LanguageConfigFile::load_from(&lang_path).session_locale.is_empty());

    let _ = fs::remove_dir_all(&tmp_dir);
}
