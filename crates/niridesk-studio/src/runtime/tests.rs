//! Unit tests for `niridesk_studio::runtime`.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use niridesk_design::{
    ColorMode, CornerProfile, DynamicVariant, EyeCareMode, MAX_CHROMA_SCALE, MAX_FONT_SCALE,
    MAX_HUE_NUDGE_DEG, MAX_OPACITY_OVERRIDE, MIN_CHROMA_SCALE, MIN_FONT_SCALE, MIN_HUE_NUDGE_DEG,
    MIN_OPACITY_OVERRIDE, Rgb, StageUiResidencePolicy, UiGtkRendererPreference, default_preset,
};
use niridesk_ipc::{DaemonRequest, DockEdge, UiLocale};
use niridesk_sys::{
    AppearanceConfigFile, LanguageConfigFile, NiriLogicalOutput, NiriOutput, UserDesktopState,
    WallpaperStateFile,
};

use super::hydrate::build_fast_seed_wallpaper_library;
use super::init_and_ipc::StudioRuntime;
use super::primary_niri_output;
use super::sync_persist::write_json_atomic;
use super::theme_config::ActiveThemeConfig;

static TEST_DIR_SEQ: AtomicU64 = AtomicU64::new(0);

/// RAII temporary directory scoped by `PID + AtomicU64` so cleanup runs even on panic.
struct TempDirGuard(PathBuf);

impl TempDirGuard {
    fn new(prefix: &str) -> Self {
        let seq = TEST_DIR_SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "niridesk-studio-rt-{prefix}-{}-{seq}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create temp test dir");
        Self(dir)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// Canonical 17 Unicode Bidi / invisible format scalars in ascending order.
const BIDI_ALL_17: &str = "\u{061C}\u{200B}\u{200C}\u{200D}\u{200E}\u{200F}\u{202A}\u{202B}\u{202C}\u{202D}\u{202E}\u{2060}\u{2066}\u{2067}\u{2068}\u{2069}\u{FEFF}";

/// Canonical 18 non-ASCII, non-control Unicode whitespace scalars (`char::is_whitespace`).
const UNICODE_WS_18: [char; 18] = [
    '\u{00A0}', '\u{1680}', '\u{2000}', '\u{2001}', '\u{2002}', '\u{2003}', '\u{2004}', '\u{2005}',
    '\u{2006}', '\u{2007}', '\u{2008}', '\u{2009}', '\u{200A}', '\u{2028}', '\u{2029}', '\u{202F}',
    '\u{205F}', '\u{3000}',
];

fn all_c0_c1_controls() -> String {
    (0x00_u32..=0x1F)
        .chain(std::iter::once(0x7F))
        .chain(0x80_u32..=0x9F)
        .filter_map(char::from_u32)
        .collect()
}

fn mk_output(name: &str, scale: Option<f64>) -> NiriOutput {
    NiriOutput {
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
        logical: scale.map(|s| NiriLogicalOutput {
            x: 0,
            y: 0,
            width: 1920,
            height: 1080,
            scale: s,
            transform: "normal".to_string(),
        }),
    }
}

#[test]
fn unicode_fixture_cardinalities_match_spec() {
    assert_eq!(BIDI_ALL_17.chars().count(), 17);
    assert_eq!(all_c0_c1_controls().chars().count(), 65);
    assert_eq!(UNICODE_WS_18.len(), 18);
    assert!(UNICODE_WS_18.iter().all(|c| c.is_whitespace() && !c.is_control()));
}

#[test]
fn write_json_atomic_handles_concurrent_threads_without_tmp_collision() {
    let sandbox = TempDirGuard::new("json-concurrent");
    let target = sandbox.path().join("concurrent.json");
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
    let parsed: serde_json::Value = serde_json::from_str(&fs::read_to_string(&target).unwrap()).unwrap();
    assert!(parsed.get("iter").is_some());
    let leftovers: Vec<_> = fs::read_dir(sandbox.path())
        .unwrap()
        .filter_map(Result::ok)
        .filter(|e| e.file_name().to_string_lossy().contains(".tmp"))
        .collect();
    assert!(leftovers.is_empty(), "leftover tmp files found: {leftovers:?}");
}

#[test]
fn write_json_atomic_rejects_symlinks_bare_paths_and_existing_dirs() {
    let sandbox = TempDirGuard::new("json-safety");
    let victim = sandbox.path().join("victim.json");
    fs::write(&victim, "{\"keep\":true}").unwrap();

    // Symlink to existing file and dangling symlink must both be refused untouched.
    let link = sandbox.path().join("link.json");
    std::os::unix::fs::symlink(&victim, &link).unwrap();
    let err = write_json_atomic(&link, &serde_json::json!({ "overwrite": true }))
        .expect_err("symlink target must be refused");
    assert_eq!(err.kind(), std::io::ErrorKind::PermissionDenied);
    assert_eq!(fs::read_to_string(&victim).unwrap(), "{\"keep\":true}");

    let dangling = sandbox.path().join("dangling.json");
    std::os::unix::fs::symlink(sandbox.path().join("nonexistent.json"), &dangling).unwrap();
    let dangling_err = write_json_atomic(&dangling, &serde_json::json!({ "x": 1 }))
        .expect_err("dangling symlink target must be refused");
    assert_eq!(dangling_err.kind(), std::io::ErrorKind::PermissionDenied);

    // Existing directory target fails rename and cleans up its `.tmp-*` file.
    let dir_target = sandbox.path().join("subdir");
    fs::create_dir_all(&dir_target).unwrap();
    assert!(write_json_atomic(&dir_target, &serde_json::json!({ "x": 1 })).is_err());
    let leftovers: Vec<_> = fs::read_dir(sandbox.path())
        .unwrap()
        .filter_map(Result::ok)
        .filter(|e| e.file_name().to_string_lossy().contains(".tmp"))
        .collect();
    assert!(leftovers.is_empty(), "leftover tmp files after dir error: {leftovers:?}");

    // Empty path has `parent() == None`, rejected with `InvalidInput`.
    // (NOTE: A bare relative filename like `"bare.json"` has `parent() == Some("")`, for which
    // `fs::create_dir_all("")` returns `Ok(())` on Linux, so it writes into CWD.)
    let empty_err = write_json_atomic(Path::new(""), &serde_json::json!({ "a": 1 }))
        .expect_err("empty path must be rejected");
    assert_eq!(empty_err.kind(), std::io::ErrorKind::InvalidInput);

    // Nested missing parent directories are created automatically.
    let nested = sandbox.path().join("a/b/c/state.json");
    write_json_atomic(&nested, &serde_json::json!({ "nested": 42 })).unwrap();
    assert!(nested.is_file());
}

#[test]
fn initialize_fast_populates_defaults_and_resolves_focused_primary_output() {
    let (rt, init) = StudioRuntime::initialize_fast(true);
    assert!(rt.read_only_mode);
    assert!(!rt.theme_state.borrow().preset_id.is_empty());
    assert!((0.5..=4.0).contains(&rt.theme_state.borrow().output_scale));
    assert!(init.primary_output_name.is_none());

    assert!(primary_niri_output(&[], None).is_none());
    assert!(primary_niri_output(&[], Some("DP-1")).is_none());

    // Preferred name wins even when its `logical` is None.
    let outs = vec![mk_output("DP-1", Some(1.0)), mk_output("HDMI-A-1", None)];
    assert_eq!(primary_niri_output(&outs, Some("HDMI-A-1")).map(|o| o.name.as_str()), Some("HDMI-A-1"));

    // Unknown preferred name falls back to first logical-enabled output.
    let outs_disabled_first = vec![mk_output("DP-1", None), mk_output("eDP-1", Some(1.25))];
    assert_eq!(primary_niri_output(&outs_disabled_first, Some("MISSING")).map(|o| o.name.as_str()), Some("eDP-1"));
    assert_eq!(primary_niri_output(&outs_disabled_first, None).map(|o| o.name.as_str()), Some("eDP-1"));

    // When every output lacks `logical`, falls back to the first entry.
    let outs_all_disabled = vec![mk_output("DP-2", None), mk_output("DP-3", None)];
    assert_eq!(primary_niri_output(&outs_all_disabled, None).map(|o| o.name.as_str()), Some("DP-2"));
}

#[test]
fn build_fast_seed_wallpaper_library_filters_ext_size_and_preserves_favorite() {
    let sandbox = TempDirGuard::new("wp-seed");
    let valid_path = sandbox.path().join("wall.png");
    let tiny_path = sandbox.path().join("tiny.png");
    let bad_ext_path = sandbox.path().join("anim.gif");
    let missing_path = sandbox.path().join("missing.jpg");

    fs::write(&valid_path, vec![0xAB_u8; 4096]).unwrap();
    fs::write(&tiny_path, vec![0xAB_u8; 4095]).unwrap();
    fs::write(&bad_ext_path, vec![0xAB_u8; 8192]).unwrap();

    let mut wp_state = WallpaperStateFile::default();
    let valid_key = valid_path.to_string_lossy().into_owned();
    wp_state.favorites.push(valid_key.clone());

    let mut user_state = UserDesktopState::default();
    user_state.wallpaper.selection.path = valid_key.clone();
    user_state.wallpaper.selection.mode = "static".into();

    let snap = build_fast_seed_wallpaper_library(&wp_state, &user_state);
    assert_eq!(snap.items.len(), 1);
    assert_eq!(snap.items[0].canonical_key, valid_key);
    assert!(snap.items[0].favorite);
    assert_eq!(snap.items[0].file_size_bytes, 4096);

    for rejected in [&tiny_path, &bad_ext_path, &missing_path] {
        user_state.wallpaper.selection.path = rejected.to_string_lossy().into_owned();
        let empty = build_fast_seed_wallpaper_library(&wp_state, &user_state);
        assert!(empty.items.is_empty(), "expected rejection for {}", rejected.display());
    }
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
            preset, dark, eye_care, corner_profile, rail_edge, locale, opacity_override,
            font_scale, reduced_motion, clear_opacity_override, dynamic_palette, wallpaper_seed,
            dynamic_variant, optical_frost_ring, hue_nudge_deg, chroma_scale,
        } => {
            assert_eq!(preset.as_deref(), Some(default_preset().id));
            assert_eq!(dark, Some(false));
            assert_eq!(eye_care.as_deref(), Some(EyeCareMode::NightWarm.as_str()));
            assert_eq!(corner_profile.as_deref(), Some(CornerProfile::ArchitecturalCrisp.as_str()));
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
fn active_theme_config_handles_non_finite_and_exact_scale_boundaries() {
    let user_state = UserDesktopState::default();
    let lang_file = LanguageConfigFile::default();

    for bad_scale in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY, 0.49, 4.01, -2.0, 0.0] {
        let cfg = ActiveThemeConfig::from_files(&user_state, &AppearanceConfigFile::default(), &lang_file, bad_scale);
        assert!((cfg.output_scale - 1.25).abs() < f64::EPSILON, "scale {bad_scale}");
    }
    for ok_scale in [0.5, 4.0] {
        let cfg = ActiveThemeConfig::from_files(&user_state, &AppearanceConfigFile::default(), &lang_file, ok_scale);
        assert!((cfg.output_scale - ok_scale).abs() < f64::EPSILON);
    }

    for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
        let mut cfg = ActiveThemeConfig::from_files(
            &user_state,
            &AppearanceConfigFile { font_scale: bad, ..AppearanceConfigFile::default() },
            &lang_file,
            1.0,
        );
        assert!((cfg.font_scale - 1.0).abs() < f32::EPSILON);

        cfg.font_scale = bad;
        cfg.opacity_override = Some(bad);
        cfg.hue_nudge_deg = Some(bad);
        cfg.chroma_scale = Some(bad);
        cfg.preset_id = "bogus-id".into();
        cfg.recompute();

        assert!((cfg.font_scale - 1.0).abs() < f32::EPSILON);
        assert_eq!(cfg.opacity_override, None);
        assert_eq!(cfg.preset_id, default_preset().id);
        match cfg.build_reload_theme_request() {
            DaemonRequest::ReloadTheme { clear_opacity_override, hue_nudge_deg, chroma_scale, .. } => {
                assert!(clear_opacity_override);
                assert_eq!(hue_nudge_deg, None);
                assert_eq!(chroma_scale, None);
            }
            other => panic!("unexpected request: {other:?}"),
        }
    }
}

#[test]
fn active_theme_config_ignores_legacy_opaque_default_without_flag() {
    let user_state = UserDesktopState::default();
    let lang_file = LanguageConfigFile::default();

    for (opacity, custom_opacity, expected) in [
        (1.0, None, None),
        (0.82, None, Some(0.82)),
        // Explicit `custom_opacity: false` suppresses even a non-default hand-edited opacity.
        (0.82, Some(false), None),
        (1.0, Some(true), Some(1.0)),
    ] {
        let cfg = ActiveThemeConfig::from_files(
            &user_state,
            &AppearanceConfigFile { opacity, custom_opacity, ..AppearanceConfigFile::default() },
            &lang_file,
            1.0,
        );
        assert_eq!(cfg.opacity_override, expected, "opacity={opacity} custom={custom_opacity:?}");
    }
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

    let preset_defaults = default_preset().resolve_with_overrides(
        cfg.mode, cfg.eye_care, cfg.reduced_motion, cfg.opacity_override, Some(cfg.font_scale),
    );
    cfg.set_ui_font_override(None);
    cfg.set_mono_font_override(None, None);
    assert_eq!(cfg.resolved.ui_sans_family, preset_defaults.ui_sans_family);
    assert_eq!(cfg.resolved.cjk_fallback_family, preset_defaults.cjk_fallback_family);
    assert_eq!(cfg.resolved.mono_family, preset_defaults.mono_family);
    assert!((cfg.resolved.mono_size_pt - preset_defaults.mono_size_pt).abs() < 0.01);
}

#[test]
fn active_theme_config_font_override_edges_and_padding_bug_note() {
    let user_state = UserDesktopState::default();
    let lang_file = LanguageConfigFile::default();

    for (size, expected) in [
        (5.99, None),
        (6.0, Some(6.0_f32)),
        (11.5, None),
        (11.54, None),
        (11.56, Some(11.56_f32)),
        (48.0, Some(48.0_f32)),
        (48.01, None),
        (f64::NAN, None),
        (f64::INFINITY, None),
    ] {
        let cfg = ActiveThemeConfig::from_files(
            &user_state,
            &AppearanceConfigFile { mono_size: size, ..AppearanceConfigFile::default() },
            &lang_file,
            1.0,
        );
        assert_eq!(cfg.mono_size_override, expected, "mono_size={size}");
    }

    let mut cfg = ActiveThemeConfig::from_files(&user_state, &AppearanceConfigFile::default(), &lang_file, 1.0);
    cfg.set_ui_font_override(Some("  Noto Sans CJK SC  ".into()));
    cfg.set_mono_font_override(Some("  JetBrainsMono Nerd Font  ".into()), Some(11.5));
    assert_eq!(cfg.ui_font_override, None);
    assert_eq!(cfg.mono_font_override, None);
    assert_eq!(cfg.mono_size_override, None);

    // NOTE: In `theme_config.rs` (`from_files`), `app_file.font != "Noto Sans CJK SC"` and
    // `app_file.mono_font != "JetBrainsMono Nerd Font"` compare BEFORE `.trim()`, unlike
    // `set_ui_font_override` / `set_mono_font_override`, so padded default names leak as overrides.
    let padded_default = ActiveThemeConfig::from_files(
        &user_state,
        &AppearanceConfigFile {
            font: "  Noto Sans CJK SC  ".into(),
            mono_font: "  JetBrainsMono Nerd Font  ".into(),
            ..AppearanceConfigFile::default()
        },
        &lang_file,
        1.0,
    );
    assert_eq!(padded_default.ui_font_override.as_deref(), Some("Noto Sans CJK SC"));
    assert_eq!(padded_default.mono_font_override.as_deref(), Some("JetBrainsMono Nerd Font"));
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
        DaemonRequest::ReloadTheme { hue_nudge_deg, chroma_scale, dynamic_palette, .. } => {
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

    // Extreme finite values saturate to design bounds without overflow or panic.
    let extreme = ActiveThemeConfig::from_files(
        &user_state,
        &AppearanceConfigFile {
            dynamic_palette_active: true,
            hue_nudge_deg: Some(f32::MAX),
            chroma_scale: Some(f32::MIN),
            ..AppearanceConfigFile::default()
        },
        &lang_file,
        1.0,
    );
    assert_eq!(extreme.hue_nudge_deg, Some(MAX_HUE_NUDGE_DEG as f32));
    assert_eq!(extreme.chroma_scale, Some(MIN_CHROMA_SCALE as f32));

    let neg_extreme = ActiveThemeConfig::from_files(
        &user_state,
        &AppearanceConfigFile {
            dynamic_palette_active: true,
            hue_nudge_deg: Some(-9999.0),
            chroma_scale: Some(9999.0),
            ..AppearanceConfigFile::default()
        },
        &lang_file,
        1.0,
    );
    assert_eq!(neg_extreme.hue_nudge_deg, Some(MIN_HUE_NUDGE_DEG as f32));
    assert_eq!(neg_extreme.chroma_scale, Some(MAX_CHROMA_SCALE as f32));
}

#[test]
fn active_theme_config_parses_dynamic_preset_seed_fallbacks_and_frost_ring() {
    let mut user_state = UserDesktopState::default();
    user_state.appearance.dynamic_seeds = vec!["#ff5500".into()];

    let app_file = AppearanceConfigFile {
        preset: "dynamic:vibrant:11aa88".into(),
        wallpaper_seed: Some("not-a-hex".into()),
        dynamic_variant: Some("invalid-variant".into()),
        optical_frost_ring: None,
        ..AppearanceConfigFile::default()
    };
    let lang_file = LanguageConfigFile::default();
    let cfg = ActiveThemeConfig::from_files(&user_state, &app_file, &lang_file, 1.0);
    assert!(cfg.dynamic_palette_active);
    assert_eq!(cfg.dynamic_variant, DynamicVariant::Vibrant);
    assert_eq!(cfg.effective_seed_rgb(), Rgb::hex("#11aa88"));
    assert!(cfg.effective_optical_frost_ring());
    assert_eq!(cfg.dynamic_seeds, vec!["#ff5500".to_string()]);

    let mut static_cfg = ActiveThemeConfig::from_files(&user_state, &AppearanceConfigFile::default(), &lang_file, 1.0);
    assert!(!static_cfg.effective_optical_frost_ring());
    static_cfg.optical_frost_ring = Some(true);
    assert!(static_cfg.effective_optical_frost_ring());

    static_cfg.wallpaper_seed = None;
    assert_eq!(static_cfg.effective_seed_rgb(), Rgb::hex("#ff5500"));
    static_cfg.dynamic_seeds = vec!["bad".into()];
    assert_eq!(static_cfg.effective_seed_rgb(), Rgb::hex("#39c5bb"));
}

#[test]
fn active_theme_config_resists_bidi_controls_unicode_ws_and_keeps_locale_fallback() {
    let controls = all_c0_c1_controls();
    let ws: String = UNICODE_WS_18.iter().collect();
    let poison = format!("{BIDI_ALL_17}{controls}{ws}");

    let mut user_state = UserDesktopState::default();
    user_state.language.ui_language = "zh_CN".into();
    let app_file = AppearanceConfigFile {
        preset: poison.clone(),
        color_mode: format!("LIGHT{poison}"),
        eye_care: poison.clone(),
        corner_profile: Some(poison.clone()),
        wallpaper_seed: Some(poison.clone()),
        dynamic_variant: Some(poison.clone()),
        stage_ui_residence: poison.clone(),
        ui_gtk_renderer: poison.clone(),
        ..AppearanceConfigFile::default()
    };
    let lang_file = LanguageConfigFile {
        ui_language: poison,
        ..LanguageConfigFile::default()
    };

    let cfg = ActiveThemeConfig::from_files(&user_state, &app_file, &lang_file, 1.0);
    assert_eq!(cfg.preset_id, default_preset().id);
    assert_eq!(cfg.mode, ColorMode::Dark);
    assert_eq!(cfg.eye_care, EyeCareMode::Comfort);
    assert_eq!(cfg.corner_override, None);
    assert_eq!(cfg.wallpaper_seed, None);
    assert_eq!(cfg.dynamic_variant, DynamicVariant::TonalSpot);
    assert_eq!(cfg.stage_ui_residence, StageUiResidencePolicy::default());
    assert_eq!(cfg.ui_gtk_renderer, UiGtkRendererPreference::default());
    assert_eq!(cfg.locale, UiLocale::ZhCn);
}
