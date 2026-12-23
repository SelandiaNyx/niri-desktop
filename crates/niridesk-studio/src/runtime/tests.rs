//! Unit tests for `niridesk_studio::runtime`.

use niridesk_design::{
    ColorMode, CornerProfile, EyeCareMode, MAX_FONT_SCALE, MAX_OPACITY_OVERRIDE, MIN_FONT_SCALE,
    MIN_OPACITY_OVERRIDE, default_preset,
};
use niridesk_ipc::{DaemonRequest, DockEdge, UiLocale};
use niridesk_sys::{AppearanceConfigFile, LanguageConfigFile, NiriOutput, UserDesktopState};

use super::init_and_ipc::StudioRuntime;
use super::sync_persist::write_json_atomic;
use super::theme_config::ActiveThemeConfig;

    use super::*;

    #[test]
    fn write_json_atomic_handles_concurrent_threads_without_tmp_collision() {
        let sandbox = std::env::temp_dir().join(format!(
            "niridesk-studio-json-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let target = sandbox.join("concurrent.json");
        std::thread::scope(|s| {
            for i in 0..8_u32 {
                let p = target.clone();
                s.spawn(move || {
                    write_json_atomic(&p, &serde_json::json!({ "iter": i }))
                        .expect("concurrent write_json_atomic ok");
                });
            }
        });
        assert!(target.is_file());
        let raw = std::fs::read_to_string(&target).unwrap();
        let parsed: serde_json::Value = serde_json::from_str(&raw).unwrap();
        assert!(parsed.get("iter").is_some());
        let leftovers: Vec<_> = std::fs::read_dir(&sandbox)
            .unwrap()
            .filter_map(Result::ok)
            .filter(|e| e.file_name().to_string_lossy().contains(".tmp"))
            .collect();
        assert!(leftovers.is_empty(), "leftover tmp files found: {leftovers:?}");
        let _ = std::fs::remove_dir_all(&sandbox);
    }

    #[test]
    fn initialize_fast_populates_defaults_and_resolves_focused_primary_output() {
        let (rt, init) = StudioRuntime::initialize_fast(true);
        assert!(rt.read_only_mode);
        assert!(!rt.theme_state.borrow().preset_id.is_empty());
        assert!((0.5..=4.0).contains(&rt.theme_state.borrow().output_scale));
        assert!(init.primary_output_name.is_none());

        let mk_out = |name: &str, scale: Option<f64>| NiriOutput {
            name: name.to_string(),
            make: String::new(),
            model: String::new(),
            serial: None,
            physical_size: None,
            modes: Vec::new(),
            current_mode: None,
            is_custom_mode: false,
            vrr_supported: false,
            vrr_enabled: false,
            logical: scale.map(|s| niridesk_sys::NiriLogicalOutput {
                x: 0,
                y: 0,
                width: 1920,
                height: 1080,
                scale: s,
                transform: "normal".to_string(),
            }),
        };

        let outs = vec![mk_out("DP-1", Some(1.0)), mk_out("HDMI-A-1", Some(1.5))];
        assert_eq!(
            primary_niri_output(&outs, Some("HDMI-A-1")).map(|o| o.name.as_str()),
            Some("HDMI-A-1")
        );
        let outs_disabled_first = vec![mk_out("DP-1", None), mk_out("eDP-1", Some(1.25))];
        assert_eq!(
            primary_niri_output(&outs_disabled_first, None).map(|o| o.name.as_str()),
            Some("eDP-1")
        );
    }

    #[test]
    fn active_theme_config_clamps_bounds_and_builds_reload_request() {
        let mut user_state = UserDesktopState::default();
        user_state.appearance.preset = "also-nonexistent".into();
        let app_file = AppearanceConfigFile {
            preset: "nonexistent-preset-id".into(),
            color_mode: "light".into(),
            eye_care: EyeCareMode::NightWarm.as_str().into(),
            corner_profile: Some(CornerProfile::ArchitecturalCrisp.as_str().into()),
            reduced_motion: true,
            opacity: 9.9,
            custom_opacity: Some(true),
            font_scale: 0.1,
            rail_edge: DockEdge::Right,
            ..AppearanceConfigFile::default()
        };
        let lang_file = LanguageConfigFile {
            ui_language: "en_US".into(),
            ..LanguageConfigFile::default()
        };

        let mut cfg = ActiveThemeConfig::from_files(&user_state, &app_file, &lang_file, f64::NAN);
        assert_eq!(cfg.preset_id, default_preset().id);
        assert_eq!(cfg.mode, ColorMode::Light);
        assert_eq!(cfg.eye_care, EyeCareMode::NightWarm);
        assert_eq!(cfg.corner_override, Some(CornerProfile::ArchitecturalCrisp));
        assert_eq!(cfg.rail_edge, DockEdge::Right);
        assert_eq!(cfg.locale, UiLocale::EnUs);
        assert!((cfg.output_scale - 1.25).abs() < f64::EPSILON);
        assert_eq!(cfg.opacity_override, Some(MAX_OPACITY_OVERRIDE));
        assert_eq!(cfg.font_scale, MIN_FONT_SCALE);

        cfg.opacity_override = Some(0.01);
        cfg.font_scale = 8.0;
        cfg.recompute();
        assert_eq!(cfg.opacity_override, Some(MIN_OPACITY_OVERRIDE));
        assert_eq!(cfg.font_scale, MAX_FONT_SCALE);

        match cfg.build_reload_theme_request() {
            DaemonRequest::ReloadTheme {
                preset,
                dark,
                eye_care,
                corner_profile,
                rail_edge,
                locale,
                opacity_override,
                font_scale,
                reduced_motion,
                clear_opacity_override,
                dynamic_palette,
                wallpaper_seed,
                dynamic_variant,
                optical_frost_ring,
                hue_nudge_deg,
                chroma_scale,
            } => {
                assert_eq!(preset.as_deref(), Some(default_preset().id));
                assert_eq!(dark, Some(false));
                assert_eq!(eye_care.as_deref(), Some(EyeCareMode::NightWarm.as_str()));
                assert_eq!(
                    corner_profile.as_deref(),
                    Some(CornerProfile::ArchitecturalCrisp.as_str())
                );
                assert_eq!(rail_edge, Some(DockEdge::Right));
                assert_eq!(locale, Some(UiLocale::EnUs));
                assert_eq!(opacity_override, Some(MIN_OPACITY_OVERRIDE));
                assert_eq!(font_scale, Some(MAX_FONT_SCALE));
                assert_eq!(reduced_motion, Some(true));
                assert!(!clear_opacity_override);
                assert_eq!(dynamic_palette, Some(false));
                assert_eq!(wallpaper_seed, None);
                assert_eq!(dynamic_variant.as_deref(), Some("tonal_spot"));
                assert_eq!(optical_frost_ring, None);
                assert_eq!(hue_nudge_deg, None);
                assert_eq!(chroma_scale, None);
            }
            other => panic!("unexpected daemon request: {other:?}"),
        }
    }

    #[test]
    fn active_theme_config_ignores_legacy_opaque_default_without_flag() {
        let user_state = UserDesktopState::default();
        let lang_file = LanguageConfigFile::default();

        let legacy_opaque = AppearanceConfigFile {
            opacity: 1.0,
            custom_opacity: None,
            ..AppearanceConfigFile::default()
        };
        assert_eq!(
            ActiveThemeConfig::from_files(&user_state, &legacy_opaque, &lang_file, 1.0)
                .opacity_override,
            None
        );

        let legacy_custom = AppearanceConfigFile {
            opacity: 0.82,
            custom_opacity: None,
            ..AppearanceConfigFile::default()
        };
        assert_eq!(
            ActiveThemeConfig::from_files(&user_state, &legacy_custom, &lang_file, 1.0)
                .opacity_override,
            Some(0.82)
        );

        // Explicit `custom_opacity: false` suppresses even a non-default hand-edited opacity.
        let explicit_disabled = AppearanceConfigFile {
            opacity: 0.82,
            custom_opacity: Some(false),
            ..AppearanceConfigFile::default()
        };
        assert_eq!(
            ActiveThemeConfig::from_files(&user_state, &explicit_disabled, &lang_file, 1.0)
                .opacity_override,
            None
        );

        let explicit_opaque = AppearanceConfigFile {
            opacity: 1.0,
            custom_opacity: Some(true),
            ..AppearanceConfigFile::default()
        };
        assert_eq!(
            ActiveThemeConfig::from_files(&user_state, &explicit_opaque, &lang_file, 1.0)
                .opacity_override,
            Some(1.0)
        );
    }

    #[test]
    fn active_theme_config_recompute_preserves_font_overrides() {
        let user_state = UserDesktopState::default();
        let lang_file = LanguageConfigFile::default();
        let app_file = AppearanceConfigFile {
            font: "Inter".into(),
            mono_font: "Iosevka Term".into(),
            mono_size: 13.0,
            font_scale: 1.1,
            icon_theme: Some("Tela-dark".into()),
            ..AppearanceConfigFile::default()
        };

        let mut cfg = ActiveThemeConfig::from_files(&user_state, &app_file, &lang_file, 1.0);
        assert_eq!(cfg.resolved.ui_sans_family, "Inter");
        assert_eq!(cfg.resolved.mono_family, "Iosevka Term");
        assert!((cfg.resolved.mono_size_pt - 14.3).abs() < 0.1);
        assert_eq!(cfg.resolved.icon_theme_override.as_deref(), Some("Tela-dark"));

        // Toggling mode, eye care, corner profile, or preset must keep all user font overrides.
        cfg.mode = ColorMode::Light;
        cfg.eye_care = EyeCareMode::NightWarm;
        cfg.corner_override = Some(CornerProfile::TechnicalChamfer);
        cfg.font_scale = 1.0;
        cfg.recompute();

        assert_eq!(cfg.resolved.ui_sans_family, "Inter");
        assert_eq!(cfg.resolved.cjk_fallback_family, "Inter");
        assert_eq!(cfg.resolved.mono_family, "Iosevka Term");
        assert!((cfg.resolved.mono_size_pt - 13.0).abs() < 0.1);
        assert_eq!(cfg.resolved.icon_theme_override.as_deref(), Some("Tela-dark"));

        cfg.set_ui_font_override(Some("Cantarell".into()));
        cfg.recompute();
        assert_eq!(cfg.resolved.ui_sans_family, "Cantarell");
        assert_eq!(cfg.resolved.mono_family, "Iosevka Term");

        // Clearing overrides back to `None` must immediately restore preset defaults.
        let preset_defaults = default_preset().resolve_with_overrides(
            cfg.mode,
            cfg.eye_care,
            cfg.reduced_motion,
            cfg.opacity_override,
            Some(cfg.font_scale),
        );
        cfg.set_ui_font_override(None);
        cfg.set_mono_font_override(None, None);
        assert_eq!(cfg.resolved.ui_sans_family, preset_defaults.ui_sans_family);
        assert_eq!(
            cfg.resolved.cjk_fallback_family,
            preset_defaults.cjk_fallback_family
        );
        assert_eq!(cfg.resolved.mono_family, preset_defaults.mono_family);
        assert!((cfg.resolved.mono_size_pt - preset_defaults.mono_size_pt).abs() < 0.01);
    }

    #[test]
    fn active_theme_config_persists_clamped_hue_nudge_and_chroma_scale() {
        let user_state = UserDesktopState::default();
        let app_file = AppearanceConfigFile {
            dynamic_palette_active: true,
            wallpaper_seed: Some("#39c5bb".into()),
            dynamic_variant: Some("tonal_spot".into()),
            hue_nudge_deg: Some(18.0),
            chroma_scale: Some(1.22),
            ..AppearanceConfigFile::default()
        };
        let lang_file = LanguageConfigFile::default();
        let cfg = ActiveThemeConfig::from_files(&user_state, &app_file, &lang_file, 1.0);
        assert_eq!(cfg.hue_nudge_deg, Some(18.0));
        assert_eq!(cfg.chroma_scale, Some(1.22));
        match cfg.build_reload_theme_request() {
            DaemonRequest::ReloadTheme {
                hue_nudge_deg,
                chroma_scale,
                dynamic_palette,
                ..
            } => {
                assert_eq!(dynamic_palette, Some(true));
                assert_eq!(hue_nudge_deg, Some(18.0));
                assert_eq!(chroma_scale, Some(1.22));
            }
            other => panic!("unexpected request: {other:?}"),
        }

        let untuned_cfg = ActiveThemeConfig::from_files(
            &user_state,
            &AppearanceConfigFile {
                dynamic_palette_active: true,
                wallpaper_seed: Some("#39c5bb".into()),
                dynamic_variant: Some("tonal_spot".into()),
                ..AppearanceConfigFile::default()
            },
            &lang_file,
            1.0,
        );
        assert_ne!(cfg.resolved.roles.accent, untuned_cfg.resolved.roles.accent);
    }
