//! Bounded, symlink-rejecting JSON visual/locale/privacy/wallpaper loader for `niridesk-lock`.

use std::env;
use std::path::{Component, Path, PathBuf};

use niridesk_design::{
    ColorMode, CornerProfile, EyeCareMode, ResolvedTheme, default_preset, find_preset,
    resolve_opacity_override,
};
use niridesk_ipc::UiLocale;
use serde::Deserialize;

#[derive(Debug, Default, Deserialize)]
struct LanguageJson {
    ui_language: Option<String>,
    session_locale: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
struct AppearanceJson {
    preset: Option<String>,
    color_mode: Option<String>,
    eye_care: Option<String>,
    corner_profile: Option<String>,
    reduced_motion: Option<bool>,
    opacity: Option<f32>,
    custom_opacity: Option<bool>,
    font_scale: Option<f32>,
    font_size: Option<f32>,
    locale: Option<String>,
    ui_language: Option<String>,
    hide_lock_media: Option<bool>,
}

#[derive(Debug, Default, Deserialize)]
struct LockJson {
    hide_media: Option<bool>,
    show_media: Option<bool>,
}

#[derive(Debug, Default, Deserialize)]
struct WallpaperSelectionJson {
    path: Option<String>,
    fallback: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
struct WallpaperJson {
    selection: Option<WallpaperSelectionJson>,
}

/// Resolved user visual and locale context for `niridesk-lock`.
#[derive(Debug, Clone)]
pub struct LockVisualConfig {
    pub theme: ResolvedTheme,
    pub wallpaper_path: Option<PathBuf>,
    pub locale: UiLocale,
    pub hide_media: bool,
}

/// Resolve the user's private state directory strictly from absolute `$XDG_STATE_HOME`,
/// absolute `$HOME`, or reentrant `getpwuid_r`. Never falls back to world-writable `/tmp/niridesk`
/// or relative env paths.
pub(super) fn state_dir() -> Option<PathBuf> {
    if let Some(xdg) = env::var_os("XDG_STATE_HOME")
        .filter(|v| !v.is_empty() && Path::new(v).is_absolute())
    {
        return Some(PathBuf::from(xdg).join("niridesk"));
    }
    if let Some(home) = env::var_os("HOME").filter(|v| !v.is_empty() && Path::new(v).is_absolute())
    {
        return Some(PathBuf::from(home).join(".local/state/niridesk"));
    }
    crate::security::current_unix_home_dir().map(|h| h.join(".local/state/niridesk"))
}

fn is_supported_image_file(path: &Path) -> bool {
    if path.to_str().is_some_and(|s| s.contains('\0')) || !path.is_file() {
        return false;
    }
    let Some(ext) = path.extension().and_then(|e| e.to_str()) else {
        return false;
    };
    matches!(
        ext.to_ascii_lowercase().as_str(),
        "png" | "jpg" | "jpeg" | "webp" | "bmp"
    )
}

fn is_safe_state_wallpaper_path(raw: &str) -> Option<&Path> {
    if raw.is_empty() || raw.contains('\0') {
        return None;
    }
    let p = Path::new(raw);
    if !p.is_absolute() || p.components().any(|c| matches!(c, Component::ParentDir)) {
        return None;
    }
    Some(p)
}

fn probe_workshop_preview(dir: &Path) -> Option<PathBuf> {
    if !dir.is_dir() {
        return None;
    }
    for candidate in ["preview.jpg", "preview.png", "preview.jpeg", "preview.webp"] {
        let p = dir.join(candidate);
        if p.is_file() {
            return Some(p);
        }
    }
    None
}

fn parse_explicit_locale(code: &str) -> Option<UiLocale> {
    if code.trim().eq_ignore_ascii_case("system") {
        None
    } else {
        UiLocale::try_from_code(code)
    }
}

fn resolve_locale_from_json(lang: &LanguageJson, app: &AppearanceJson) -> UiLocale {
    app.locale
        .as_deref()
        .and_then(parse_explicit_locale)
        .or_else(|| app.ui_language.as_deref().and_then(parse_explicit_locale))
        .or_else(|| lang.ui_language.as_deref().and_then(parse_explicit_locale))
        .or_else(|| {
            lang.session_locale
                .as_deref()
                .filter(|s| !s.trim().is_empty())
                .and_then(UiLocale::try_from_code)
        })
        .unwrap_or_else(UiLocale::from_env)
}

/// Load the user's active `ResolvedTheme`, `UiLocale`, and wallpaper image path.
pub fn load_visual_config(
    preset_override: Option<&str>,
    mode_override: Option<ColorMode>,
    wallpaper_override: Option<&Path>,
) -> LockVisualConfig {
    load_visual_config_with_locale(preset_override, mode_override, wallpaper_override, None)
}

/// Load visual & locale configuration with an optional explicit `UiLocale` override.
pub fn load_visual_config_with_locale(
    preset_override: Option<&str>,
    mode_override: Option<ColorMode>,
    wallpaper_override: Option<&Path>,
    locale_override: Option<UiLocale>,
) -> LockVisualConfig {
    load_visual_config_with_overrides(
        preset_override,
        mode_override,
        wallpaper_override,
        locale_override,
        None,
    )
}

/// Load visual & locale configuration with optional explicit `UiLocale` and `CornerProfile` overrides.
pub fn load_visual_config_with_overrides(
    preset_override: Option<&str>,
    mode_override: Option<ColorMode>,
    wallpaper_override: Option<&Path>,
    locale_override: Option<UiLocale>,
    corner_profile_override: Option<CornerProfile>,
) -> LockVisualConfig {
    let Some(dir) = state_dir() else {
        // Safe fail-closed default config when neither XDG_STATE_HOME, HOME, nor passwd dir exists.
        let preset = preset_override
            .and_then(find_preset)
            .unwrap_or_else(default_preset);
        let mode = mode_override.unwrap_or(ColorMode::Dark);
        let mut theme = preset.resolve(mode, EyeCareMode::Comfort, false);
        if let Some(profile) = corner_profile_override {
            theme = theme.with_corner_profile(profile);
        }
        return LockVisualConfig {
            theme,
            wallpaper_path: wallpaper_override
                .filter(|p| is_supported_image_file(p))
                .map(Path::to_path_buf),
            locale: locale_override.unwrap_or_else(UiLocale::from_env),
            hide_media: crate::media_status::is_media_hidden_from_env(false),
        };
    };
    let mut visual = load_visual_config_from_dir_with_corner_profile(
        &dir,
        preset_override,
        mode_override,
        wallpaper_override,
        locale_override,
        corner_profile_override,
    );
    // Only the session locker may discover a personal lock image. The greeter
    // shares the directory loader, but chooses its own public fallback. Letting
    // that loader probe HOME made login backgrounds depend on who ran it.
    if visual.wallpaper_path.is_none() {
        visual.wallpaper_path = local_lock_wallpaper(visual.theme.mode);
    }
    visual
}

/// Load visual & locale configuration from a specific state directory (`language.json`,
/// `appearance.json`, `wallpaper.json`).
pub fn load_visual_config_from_dir(
    dir: &Path,
    preset_override: Option<&str>,
    mode_override: Option<ColorMode>,
    wallpaper_override: Option<&Path>,
    locale_override: Option<UiLocale>,
) -> LockVisualConfig {
    load_visual_config_from_dir_with_corner_profile(
        dir,
        preset_override,
        mode_override,
        wallpaper_override,
        locale_override,
        None,
    )
}

/// Load visual & locale configuration from a specific state directory with an optional explicit
/// `CornerProfile` override. A missing wallpaper is left to the caller so
/// the login screen cannot silently inherit a session-only lock image.
pub fn load_visual_config_from_dir_with_corner_profile(
    dir: &Path,
    preset_override: Option<&str>,
    mode_override: Option<ColorMode>,
    wallpaper_override: Option<&Path>,
    locale_override: Option<UiLocale>,
    corner_profile_override: Option<CornerProfile>,
) -> LockVisualConfig {
    let lang_json: LanguageJson = niridesk_sys::fs_safe::read_string_bounded_strict(
        &dir.join("language.json"),
        256 * 1024,
        true,
    )
    .ok()
    .and_then(|raw| serde_json::from_str(&raw).ok())
    .unwrap_or_default();

    let app_json: AppearanceJson = niridesk_sys::fs_safe::read_string_bounded_strict(
        &dir.join("appearance.json"),
        256 * 1024,
        true,
    )
    .ok()
    .and_then(|raw| serde_json::from_str(&raw).ok())
    .unwrap_or_default();

    let locale = locale_override.unwrap_or_else(|| resolve_locale_from_json(&lang_json, &app_json));

    let preset = preset_override
        .and_then(find_preset)
        .or_else(|| app_json.preset.as_deref().and_then(find_preset))
        .unwrap_or_else(default_preset);

    let mode = mode_override.unwrap_or_else(|| {
        app_json
            .color_mode
            .as_deref()
            .and_then(ColorMode::from_slug)
            .unwrap_or(ColorMode::Dark)
    });

    let eye_care = app_json
        .eye_care
        .as_deref()
        .and_then(EyeCareMode::from_slug)
        .unwrap_or(EyeCareMode::Comfort);

    let reduced_motion = app_json.reduced_motion.unwrap_or(false);
    let font_scale = app_json
        .font_scale
        .filter(|s| s.is_finite())
        .map(|s| s.clamp(0.5, 2.0))
        .or_else(|| {
            app_json
                .font_size
                .filter(|px| px.is_finite() && (8.0..=36.0).contains(px))
                .map(|px| (px / 14.0).clamp(0.5, 2.0))
        });
    let opacity_override = app_json
        .opacity
        .filter(|op| op.is_finite())
        .and_then(|op| resolve_opacity_override(op, app_json.custom_opacity));
    let mut theme = preset.resolve_with_overrides(
        mode,
        eye_care,
        reduced_motion,
        opacity_override,
        font_scale,
    );
    if let Some(profile) = corner_profile_override.or_else(|| {
        if preset_override.is_none() {
            app_json
                .corner_profile
                .as_deref()
                .and_then(CornerProfile::from_slug)
        } else {
            None
        }
    }) {
        theme = theme.with_corner_profile(profile);
    }

    let wallpaper_path = wallpaper_override
        .filter(|p| is_supported_image_file(p))
        .map(Path::to_path_buf)
        .or_else(|| resolve_active_wallpaper(dir));

    let lock_json: LockJson =
        niridesk_sys::fs_safe::read_string_bounded_strict(&dir.join("lock.json"), 256 * 1024, true)
            .ok()
            .and_then(|raw| serde_json::from_str(&raw).ok())
            .unwrap_or_default();

    let cfg_hide_media = lock_json
        .hide_media
        .or_else(|| lock_json.show_media.map(|show| !show))
        .or(app_json.hide_lock_media);
    let env_hide_media = env::var(crate::media_status::ENV_HIDE_MEDIA).ok();
    let hide_media =
        crate::media_status::resolve_hide_media_setting(cfg_hide_media, env_hide_media.as_deref());

    LockVisualConfig {
        theme,
        wallpaper_path,
        locale,
        hide_media,
    }
}

fn resolve_active_wallpaper(state_dir: &Path) -> Option<PathBuf> {
    if let Ok(raw) = niridesk_sys::fs_safe::read_string_bounded_strict(
        &state_dir.join("wallpaper.json"),
        256 * 1024,
        true,
    ) && let Ok(wp) = serde_json::from_str::<WallpaperJson>(&raw)
        && let Some(sel) = wp.selection
    {
        if let Some(fb) = sel.fallback.as_deref()
            && let Some(fb_path) = is_safe_state_wallpaper_path(fb)
            && is_supported_image_file(fb_path)
        {
            return Some(fb_path.to_path_buf());
        }
        if let Some(primary) = sel.path.as_deref()
            && let Some(p) = is_safe_state_wallpaper_path(primary)
        {
            if is_supported_image_file(p) {
                return Some(p.to_path_buf());
            }
            if let Some(preview) = probe_workshop_preview(p) {
                return Some(preview);
            }
        }
    }

    None
}

fn local_lock_wallpaper(mode: ColorMode) -> Option<PathBuf> {
    let lock_basename = match mode {
        ColorMode::Dark => "miku-lock-dark.png",
        ColorMode::Light => "miku-lock-light.png",
    };
    if let Ok(home) = niridesk_sys::fs_safe::resolve_home_dir_trusted() {
        let local = home.join("Pictures/Wallpapers").join(lock_basename);
        if local.is_file() {
            return Some(local);
        }
    }

    let config =
        niridesk_sys::fs_safe::resolve_xdg_dir_strict("XDG_CONFIG_HOME", ".config").ok()?;
    let asset = config.join("niri/assets/miku").join(lock_basename);
    asset.is_file().then_some(asset)
}
