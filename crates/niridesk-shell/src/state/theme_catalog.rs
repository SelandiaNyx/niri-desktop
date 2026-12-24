//! Wallpaper catalog discovery, brand SVG lookup, archetype cycling, and dynamic theme solving.
//!
//! - **What this file owns**: `discover_wallpaper_catalog`, `is_supported_raster_image`,
//!   `resolve_brand_svg_path`, `next_archetype_preset_id`, `clamp_hue_nudge_deg`,
//!   `clamp_chroma_scale`, `resolve_dynamic_theme_pair_with_tuning`,
//!   `resolve_theme_pair_from_appearance`, and `resolve_initial_theme`.
//! - **Explicitly does NOT touch**: Never mutates GTK CSS providers or persists theme state.

use std::env;
use std::fs;
use std::path::{Path, PathBuf};

use niridesk_design::{
    ColorMode, CornerProfile, DynamicThemeRequest, DynamicVariant, EyeCareMode, MAX_CHROMA_SCALE,
    MAX_FONT_SCALE, MAX_HUE_NUDGE_DEG, MAX_OPACITY_OVERRIDE, MIN_CHROMA_SCALE, MIN_FONT_SCALE,
    MIN_HUE_NUDGE_DEG, MIN_OPACITY_OVERRIDE, ResolvedTheme, Rgb, all_presets, default_preset,
    find_preset, parse_dynamic_preset_id, resolve_dynamic_theme_pair, resolve_opacity_override,
    solve_dynamic_theme_tuned,
};
use niridesk_sys::UserDesktopState;

/// Discover available static wallpaper images from `UserDesktopState` + repository/config `niri/assets/`
/// so `WallpaperCycle` always has a rich deterministic rotation list.
pub fn discover_wallpaper_catalog(user_state: &UserDesktopState) -> Vec<PathBuf> {
    let mut paths: Vec<PathBuf> = Vec::new();
    let mut push_if_image = |candidate: PathBuf| {
        if is_supported_raster_image(&candidate) && !paths.contains(&candidate) {
            paths.push(candidate);
        }
    };

    if let Some(primary) = user_state.wallpaper.resolved_static_backdrop() {
        push_if_image(primary);
    }

    for item in &user_state.wallpaper.playlist.items {
        if !item.path.is_empty() {
            push_if_image(PathBuf::from(&item.path));
        }
    }

    collect_images_shallow(
        &niridesk_sys::default_local_wallpapers_dir(),
        &mut push_if_image,
    );

    paths
}

fn collect_images_shallow(dir: &Path, push: &mut impl FnMut(PathBuf)) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let mut files: Vec<PathBuf> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| is_supported_raster_image(p))
        .collect();
    files.sort();
    for f in files.into_iter().take(24) {
        push(f);
    }
}

pub fn is_supported_raster_image(path: &Path) -> bool {
    if !path.is_file() {
        return false;
    }
    let Some(ext) = path.extension().and_then(|s| s.to_str()) else {
        return false;
    };
    matches!(
        ext.to_ascii_lowercase().as_str(),
        "png" | "jpg" | "jpeg" | "webp"
    )
}

/// Resolve an emblem/logo SVG path from `niri/assets/` if present on disk.
pub fn resolve_brand_svg_path() -> Option<PathBuf> {
    let mut candidates = Vec::new();
    if let Ok(cwd) = env::current_dir() {
        candidates.push(cwd.join("niri/assets/miku/miku-01-mark.svg"));
        candidates.push(cwd.join("niri/assets/niridesk-glass.svg"));
    }
    if let Some(cfg) = env::var_os("XDG_CONFIG_HOME").map(PathBuf::from) {
        candidates.push(cfg.join("niri/assets/miku/miku-01-mark.svg"));
        candidates.push(cfg.join("niri/assets/niridesk-glass.svg"));
    } else if let Some(home) = env::var_os("HOME").map(PathBuf::from) {
        candidates.push(home.join(".config/niri/assets/miku/miku-01-mark.svg"));
        candidates.push(home.join(".config/niri/assets/niridesk-glass.svg"));
    }
    candidates.into_iter().find(|p| p.is_file())
}

/// Cycle to the next representative preset whose `CornerProfile` differs (`ArchitecturalCrisp` -> `SoftTactile` -> `TechnicalChamfer`).
pub fn next_archetype_preset_id(current_profile: CornerProfile) -> &'static str {
    let target_profile = match current_profile {
        CornerProfile::ArchitecturalCrisp => CornerProfile::SoftTactile,
        CornerProfile::SoftTactile => CornerProfile::TechnicalChamfer,
        CornerProfile::TechnicalChamfer => CornerProfile::ArchitecturalCrisp,
    };
    all_presets()
        .iter()
        .find(|p| p.corner_profile == target_profile)
        .map_or(default_preset().id, |p| p.id)
}

/// Clamp optional OKLCH hue nudge degrees to `MIN_HUE_NUDGE_DEG..=MAX_HUE_NUDGE_DEG` (`0.0` on non-finite/`None`).
pub fn clamp_hue_nudge_deg(raw: Option<f32>) -> f64 {
    raw.map_or(0.0, |v| {
        let f = f64::from(v);
        if f.is_finite() {
            f.clamp(MIN_HUE_NUDGE_DEG, MAX_HUE_NUDGE_DEG)
        } else {
            0.0
        }
    })
}

/// Clamp optional OKLCH chroma multiplier to `MIN_CHROMA_SCALE..=MAX_CHROMA_SCALE` (`1.0` on non-finite/`None`).
pub fn clamp_chroma_scale(raw: Option<f32>) -> f64 {
    raw.map_or(1.0, |v| {
        let f = f64::from(v);
        if f.is_finite() {
            f.clamp(MIN_CHROMA_SCALE, MAX_CHROMA_SCALE)
        } else {
            1.0
        }
    })
}

/// Resolve a `(dark, light)` dynamic theme pair applying optional hue nudge and chroma scale via
/// [`solve_dynamic_theme_tuned`] while preserving `eye_care`, `reduced_motion`, `opacity_override`,
/// and `font_scale`.
pub fn resolve_dynamic_theme_pair_with_tuning(
    req: &DynamicThemeRequest,
    hue_nudge_deg: Option<f32>,
    chroma_scale: Option<f32>,
) -> (ResolvedTheme, ResolvedTheme) {
    let nudge = clamp_hue_nudge_deg(hue_nudge_deg);
    let scale = clamp_chroma_scale(chroma_scale);
    if nudge.abs() < 1e-6 && (scale - 1.0).abs() < 1e-6 {
        return resolve_dynamic_theme_pair(req);
    }
    let apply_meta = |mut t: ResolvedTheme| -> ResolvedTheme {
        t.eye_care = req.eye_care;
        t.reduced_motion = req.reduced_motion;
        t.opacity_override = req
            .opacity_override
            .filter(|v| v.is_finite())
            .map(|v| v.clamp(MIN_OPACITY_OVERRIDE, MAX_OPACITY_OVERRIDE));
        let sanitized_scale = req
            .font_scale
            .filter(|v| v.is_finite())
            .map(|v| v.clamp(MIN_FONT_SCALE, MAX_FONT_SCALE))
            .unwrap_or(1.0);
        t.font_scale = sanitized_scale;
        let base_preset = default_preset();
        t.base_size_px =
            ((base_preset.typography.base_size_px * sanitized_scale) * 10.0).round() / 10.0;
        t.mono_size_pt =
            ((base_preset.typography.mono_size_pt * sanitized_scale) * 10.0).round() / 10.0;
        t
    };
    let dt = apply_meta(solve_dynamic_theme_tuned(
        req.seed,
        req.variant,
        ColorMode::Dark,
        req.eye_care,
        req.corner_profile,
        nudge,
        scale,
        req.optical_frost_ring,
    ));
    let lt = apply_meta(solve_dynamic_theme_tuned(
        req.seed,
        req.variant,
        ColorMode::Light,
        req.eye_care,
        req.corner_profile,
        nudge,
        scale,
        req.optical_frost_ring,
    ));
    (dt, lt)
}

/// Resolve both `(dark, light)` [`ResolvedTheme`] instances from `MigratedAppearanceState`
/// supporting both static presets and Phase 1B Dynamic Wallpaper palettes.
pub fn resolve_theme_pair_from_appearance(
    appearance: &niridesk_sys::apps_and_store::state_store::MigratedAppearanceState,
) -> (ResolvedTheme, ResolvedTheme) {
    let eye_care = EyeCareMode::from_slug(&appearance.eye_care).unwrap_or(EyeCareMode::Comfort);
    let opacity_override =
        resolve_opacity_override(appearance.opacity as f32, appearance.custom_opacity);
    let font_scale = appearance.font_scale;
    let valid_scale =
        (font_scale.is_finite() && (0.85..=1.35).contains(&font_scale)).then_some(font_scale);
    let corner_override = appearance
        .corner_profile
        .as_deref()
        .and_then(CornerProfile::from_slug);

    let (mut dark_theme, mut light_theme) = if appearance.dynamic_palette_active
        || parse_dynamic_preset_id(&appearance.preset).is_some()
    {
        let parsed = parse_dynamic_preset_id(&appearance.preset);
        let variant = appearance
            .dynamic_variant
            .as_deref()
            .and_then(DynamicVariant::from_slug)
            .or_else(|| parsed.map(|(v, _)| v))
            .unwrap_or(DynamicVariant::TonalSpot);
        let seed = appearance
            .wallpaper_seed
            .as_deref()
            .and_then(|s| Rgb::from_hex(s).ok())
            .or_else(|| parsed.map(|(_, s)| s))
            .or_else(|| {
                appearance
                    .dynamic_seeds
                    .first()
                    .and_then(|s| Rgb::from_hex(s).ok())
            })
            .unwrap_or_else(|| Rgb::hex("#39c5bb"));
        let base_preset = find_preset(&appearance.preset).unwrap_or_else(default_preset);
        let optical_frost_ring = appearance.optical_frost_ring.unwrap_or(true);
        let req = DynamicThemeRequest {
            seed,
            variant,
            mode: ColorMode::Dark,
            eye_care,
            corner_profile: corner_override.unwrap_or(base_preset.corner_profile),
            reduced_motion: appearance.reduced_motion,
            opacity_override,
            font_scale: valid_scale,
            optical_frost_ring,
        };
        resolve_dynamic_theme_pair_with_tuning(
            &req,
            appearance.hue_nudge_deg,
            appearance.chroma_scale,
        )
    } else {
        let preset = find_preset(&appearance.preset).unwrap_or_else(default_preset);
        let optical_frost_ring = appearance.optical_frost_ring.unwrap_or(false);
        let mut dt = preset
            .resolve_with_overrides(
                ColorMode::Dark,
                eye_care,
                appearance.reduced_motion,
                opacity_override,
                valid_scale,
            )
            .with_optical_frost_ring(optical_frost_ring);
        let mut lt = preset
            .resolve_with_overrides(
                ColorMode::Light,
                eye_care,
                appearance.reduced_motion,
                opacity_override,
                valid_scale,
            )
            .with_optical_frost_ring(optical_frost_ring);
        if let Some(cp) = corner_override {
            dt = dt.with_corner_profile(cp);
            lt = lt.with_corner_profile(cp);
        }
        (dt, lt)
    };

    let ui_font_override = (!appearance.font.trim().is_empty()
        && appearance.font != "Noto Sans CJK SC")
        .then_some(appearance.font.as_str());
    let mono_font_override = (!appearance.mono_font.trim().is_empty()
        && appearance.mono_font != "JetBrainsMono Nerd Font")
        .then_some(appearance.mono_font.as_str());
    let mono_size_override =
        ((appearance.mono_size - 11.5).abs() > 0.05).then_some(appearance.mono_size as f32);

    dark_theme = dark_theme
        .with_icon_theme(appearance.icon_theme.clone())
        .with_font_overrides(ui_font_override, mono_font_override, mono_size_override);
    light_theme = light_theme
        .with_icon_theme(appearance.icon_theme.clone())
        .with_font_overrides(ui_font_override, mono_font_override, mono_size_override);
    (dark_theme, light_theme)
}

/// Resolve initial `ResolvedTheme` from migrated `UserDesktopState`.
pub fn resolve_initial_theme(user_state: &UserDesktopState) -> ResolvedTheme {
    let (dark_theme, light_theme) = resolve_theme_pair_from_appearance(&user_state.appearance);
    if user_state.appearance.is_dark() {
        dark_theme
    } else {
        light_theme
    }
}
