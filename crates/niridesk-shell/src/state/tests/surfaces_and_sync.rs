//! Unit tests for `crate::state` theme catalog resolution, dynamic tuning, and wallpaper filtering:
//!
//! - **What this file owns**: Display-free verification of `theme_catalog` initial resolution,
//!   legacy opacity flags, hue/chroma clamping, appearance fallbacks, and raster image filtering.
//! - **Explicitly does NOT touch**: Never initializes GTK or touches host files (uses `PrivateStage`).

use niridesk_design::{
    ColorMode, CornerProfile, DynamicThemeRequest, DynamicVariant, EyeCareMode, MAX_CHROMA_SCALE,
    MAX_FONT_SCALE, MAX_HUE_NUDGE_DEG, MAX_OPACITY_OVERRIDE, MIN_CHROMA_SCALE, MIN_FONT_SCALE,
    MIN_HUE_NUDGE_DEG, MIN_OPACITY_OVERRIDE, Rgb, default_preset, format_dynamic_preset_id,
};
use niridesk_sys::UserDesktopState;
use niridesk_sys::apps_and_store::state_store::WallpaperPlaylistItem;

use niridesk_sys::fs_safe::transaction::PrivateStage;
use super::super::*;

#[test]
fn resolve_initial_theme_preserves_corner_profile_font_scale_and_icon_theme() {
    let mut user_state = UserDesktopState::default();
    user_state.appearance.preset = "niridesk_architectural".to_string();
    user_state.appearance.color_mode = "dark".to_string();
    user_state.appearance.eye_care = "standard".to_string();
    user_state.appearance.corner_profile = Some("soft_tactile".to_string());
    user_state.appearance.font_scale = 1.15;
    user_state.appearance.reduced_motion = true;
    user_state.appearance.icon_theme = Some("Tela-dark".to_string());
    user_state.appearance.opacity = 0.95;
    user_state.appearance.custom_opacity = Some(false);

    let resolved = resolve_initial_theme(&user_state);
    assert_eq!(resolved.preset_id, "niridesk_architectural");
    assert_eq!(resolved.corner_profile, CornerProfile::SoftTactile);
    assert!((resolved.font_scale - 1.15).abs() < 1e-4);
    assert!(resolved.reduced_motion);
    assert_eq!(resolved.opacity_override, None);
    assert_eq!(resolved.effective_icon_theme(), "Tela-dark");
}

#[test]
fn resolve_initial_theme_ignores_legacy_opaque_default_without_flag() {
    let mut user_state = UserDesktopState::default();
    user_state.appearance.preset = "niridesk_architectural".to_string();
    user_state.appearance.opacity = 1.0;
    user_state.appearance.custom_opacity = None;
    assert_eq!(resolve_initial_theme(&user_state).opacity_override, None);

    // Legacy non-default opacity without `custom_opacity` is preserved.
    user_state.appearance.opacity = 0.84;
    assert_eq!(
        resolve_initial_theme(&user_state).opacity_override,
        Some(0.84)
    );

    // Explicit `custom_opacity: Some(false)` overrides even a non-default opacity.
    user_state.appearance.custom_opacity = Some(false);
    assert_eq!(resolve_initial_theme(&user_state).opacity_override, None);

    // Explicit `custom_opacity: Some(true)` honors `1.0`.
    user_state.appearance.opacity = 1.0;
    user_state.appearance.custom_opacity = Some(true);
    assert_eq!(
        resolve_initial_theme(&user_state).opacity_override,
        Some(1.0)
    );
}

#[test]
fn dynamic_tuning_clamps_bounds_changes_palette_and_preserves_metadata() {
    assert_eq!(clamp_hue_nudge_deg(None), 0.0);
    assert_eq!(clamp_hue_nudge_deg(Some(f32::NAN)), 0.0);
    assert_eq!(clamp_hue_nudge_deg(Some(90.0)), MAX_HUE_NUDGE_DEG);
    assert_eq!(clamp_hue_nudge_deg(Some(-90.0)), MIN_HUE_NUDGE_DEG);
    assert_eq!(clamp_chroma_scale(None), 1.0);
    assert_eq!(clamp_chroma_scale(Some(f32::INFINITY)), 1.0);
    assert_eq!(clamp_chroma_scale(Some(3.0)), MAX_CHROMA_SCALE);
    assert_eq!(clamp_chroma_scale(Some(0.1)), MIN_CHROMA_SCALE);

    let mut base = UserDesktopState::default();
    base.appearance.dynamic_palette_active = true;
    base.appearance.wallpaper_seed = Some("#39c5bb".to_string());
    base.appearance.dynamic_variant = Some("tonal_spot".to_string());
    base.appearance.eye_care = "night_warm".to_string();
    base.appearance.reduced_motion = true;
    base.appearance.opacity = 0.88;
    base.appearance.custom_opacity = Some(true);
    base.appearance.font_scale = 1.15;

    let untuned = resolve_initial_theme(&base);

    let mut tuned = base.clone();
    tuned.appearance.hue_nudge_deg = Some(24.0);
    tuned.appearance.chroma_scale = Some(1.25);
    let resolved_tuned = resolve_initial_theme(&tuned);

    assert_ne!(
        resolved_tuned.roles.accent, untuned.roles.accent,
        "hue_nudge_deg + chroma_scale must change solved accent color"
    );
    assert_eq!(resolved_tuned.eye_care, EyeCareMode::NightWarm);
    assert!(resolved_tuned.reduced_motion);
    assert_eq!(resolved_tuned.opacity_override, Some(0.88));
    assert!((resolved_tuned.font_scale - 1.15).abs() < 1e-4);

    // Extreme out-of-range values clamp identically to MAX bounds.
    let mut max_tuned = base.clone();
    max_tuned.appearance.hue_nudge_deg = Some(MAX_HUE_NUDGE_DEG as f32);
    max_tuned.appearance.chroma_scale = Some(MAX_CHROMA_SCALE as f32);
    let mut over_tuned = base;
    over_tuned.appearance.hue_nudge_deg = Some(999.0);
    over_tuned.appearance.chroma_scale = Some(9.0);
    assert_eq!(
        resolve_initial_theme(&over_tuned).roles.accent,
        resolve_initial_theme(&max_tuned).roles.accent
    );
}

#[test]
fn theme_catalog_tuning_clamps_non_finite_and_negative_extremes() {
    assert_eq!(clamp_hue_nudge_deg(Some(f32::INFINITY)), 0.0);
    assert_eq!(clamp_hue_nudge_deg(Some(f32::NEG_INFINITY)), 0.0);
    assert_eq!(clamp_hue_nudge_deg(Some(-0.0)), 0.0);
    assert_eq!(clamp_hue_nudge_deg(Some(-1000.0)), MIN_HUE_NUDGE_DEG);
    assert_eq!(clamp_hue_nudge_deg(Some(1000.0)), MAX_HUE_NUDGE_DEG);
    assert_eq!(clamp_chroma_scale(Some(f32::NAN)), 1.0);
    assert_eq!(clamp_chroma_scale(Some(f32::NEG_INFINITY)), 1.0);
    assert_eq!(clamp_chroma_scale(Some(0.0)), MIN_CHROMA_SCALE);
    assert_eq!(clamp_chroma_scale(Some(-5.0)), MIN_CHROMA_SCALE);
    assert_eq!(clamp_chroma_scale(Some(100.0)), MAX_CHROMA_SCALE);

    let req_nan = DynamicThemeRequest {
        seed: Rgb::hex("#39c5bb"),
        variant: DynamicVariant::TonalSpot,
        mode: ColorMode::Dark,
        eye_care: EyeCareMode::Comfort,
        corner_profile: CornerProfile::ArchitecturalCrisp,
        reduced_motion: true,
        opacity_override: Some(f32::NAN),
        font_scale: Some(f32::NAN),
        optical_frost_ring: true,
    };
    let (dark_nan, light_nan) = resolve_dynamic_theme_pair_with_tuning(&req_nan, Some(15.0), Some(1.1));
    assert_eq!(dark_nan.opacity_override, None);
    assert_eq!(light_nan.opacity_override, None);
    assert!((dark_nan.font_scale - 1.0).abs() < 1e-4);
    assert!((light_nan.font_scale - 1.0).abs() < 1e-4);
    let base_preset = default_preset();
    let expected_base_px = (base_preset.typography.base_size_px * 10.0).round() / 10.0;
    assert!((dark_nan.base_size_px - expected_base_px).abs() < 1e-4);

    let req_clamped = DynamicThemeRequest {
        opacity_override: Some(0.1),
        font_scale: Some(5.0),
        ..req_nan
    };
    let (dark_clamped, _) =
        resolve_dynamic_theme_pair_with_tuning(&req_clamped, Some(-999.0), Some(-2.0));
    assert_eq!(dark_clamped.opacity_override, Some(MIN_OPACITY_OVERRIDE));
    assert!((dark_clamped.font_scale - MAX_FONT_SCALE).abs() < 1e-4);
    assert!(dark_clamped.reduced_motion);
    let expected_max_px =
        ((base_preset.typography.base_size_px * MAX_FONT_SCALE) * 10.0).round() / 10.0;
    assert!((dark_clamped.base_size_px - expected_max_px).abs() < 1e-4);

    let req_over_opacity = DynamicThemeRequest {
        opacity_override: Some(2.0),
        font_scale: Some(0.2),
        ..req_nan
    };
    let (dark_over, _) = resolve_dynamic_theme_pair_with_tuning(
        &req_over_opacity,
        Some(MIN_HUE_NUDGE_DEG as f32),
        Some(MIN_CHROMA_SCALE as f32),
    );
    assert_eq!(dark_over.opacity_override, Some(MAX_OPACITY_OVERRIDE));
    assert!((dark_over.font_scale - MIN_FONT_SCALE).abs() < 1e-4);
    assert_eq!(dark_clamped.roles.accent, dark_over.roles.accent);
}

#[test]
fn theme_catalog_appearance_fallbacks_and_raster_filter() {
    let mut user_state = UserDesktopState::default();
    user_state.appearance.preset = "nonexistent_preset_id".to_string();
    user_state.appearance.eye_care = "unknown_mode".to_string();
    user_state.appearance.font_scale = f32::NAN;
    user_state.appearance.font = "   ".to_string();
    user_state.appearance.mono_font = "JetBrainsMono Nerd Font".to_string();
    user_state.appearance.mono_size = 11.5;

    let (dark_fb, light_fb) = resolve_theme_pair_from_appearance(&user_state.appearance);
    assert_eq!(dark_fb.preset_id, default_preset().id);
    assert_eq!(light_fb.preset_id, default_preset().id);
    assert_eq!(dark_fb.eye_care, EyeCareMode::Comfort);
    assert!((dark_fb.font_scale - 1.0).abs() < 1e-4);
    assert_eq!(dark_fb.ui_sans_family, default_preset().typography.ui_sans_family);

    // Dynamic preset ID without `dynamic_palette_active` still triggers dynamic resolution.
    let dyn_id = format_dynamic_preset_id(DynamicVariant::TonalSpot, Rgb::hex("#ff5500"));
    user_state.appearance.dynamic_palette_active = false;
    user_state.appearance.preset = dyn_id;
    user_state.appearance.wallpaper_seed = Some("not-a-hex".to_string());
    user_state.appearance.dynamic_seeds = vec!["#00aaff".to_string()];
    user_state.appearance.font = "Inter".to_string();
    user_state.appearance.mono_font = "Fira Code".to_string();
    user_state.appearance.mono_size = 13.0;
    let (dyn_dark, dyn_light) = resolve_theme_pair_from_appearance(&user_state.appearance);
    assert_eq!(dyn_dark.ui_sans_family, "Inter");
    assert_eq!(dyn_dark.mono_family, "Fira Code");
    assert!((dyn_dark.mono_size_pt - 13.0).abs() < 1e-4);
    assert_eq!(dyn_light.ui_sans_family, "Inter");
    assert_ne!(dyn_dark.mode, dyn_light.mode);

    let temp = PrivateStage::in_runtime("raster_filter").unwrap();
    let png_path = temp.path().join("wall.png");
    let jpg_upper = temp.path().join("wall.JPG");
    let webp_mixed = temp.path().join("wall.WebP");
    let txt_path = temp.path().join("notes.txt");
    let svg_path = temp.path().join("icon.svg");
    let gif_path = temp.path().join("anim.gif");
    let no_ext = temp.path().join("wallpaper");
    let sub_dir = temp.path().join("subdir.png");
    for p in [&png_path, &jpg_upper, &webp_mixed, &txt_path, &svg_path, &gif_path, &no_ext] {
        assert!(std::fs::write(p, b"stub").is_ok());
    }
    assert!(std::fs::create_dir_all(&sub_dir).is_ok());

    assert!(is_supported_raster_image(&png_path));
    assert!(is_supported_raster_image(&jpg_upper));
    assert!(is_supported_raster_image(&webp_mixed));
    assert!(!is_supported_raster_image(&txt_path));
    assert!(!is_supported_raster_image(&svg_path));
    assert!(!is_supported_raster_image(&gif_path));
    assert!(!is_supported_raster_image(&no_ext));
    assert!(!is_supported_raster_image(&sub_dir));
    assert!(!is_supported_raster_image(&temp.path().join("missing.png")));

    let mut wp_state = UserDesktopState::default();
    wp_state.wallpaper.selection.path = png_path.display().to_string();
    wp_state.wallpaper.playlist.items = vec![
        WallpaperPlaylistItem {
            path: png_path.display().to_string(),
            mode: "static".to_string(),
        },
        WallpaperPlaylistItem {
            path: String::new(),
            mode: "static".to_string(),
        },
        WallpaperPlaylistItem {
            path: txt_path.display().to_string(),
            mode: "static".to_string(),
        },
        WallpaperPlaylistItem {
            path: jpg_upper.display().to_string(),
            mode: "static".to_string(),
        },
    ];
    let catalog = discover_wallpaper_catalog(&wp_state);
    assert_eq!(catalog.iter().filter(|p| *p == &png_path).count(), 1);
    assert_eq!(catalog.iter().filter(|p| *p == &jpg_upper).count(), 1);
    assert!(!catalog.contains(&txt_path));
}
