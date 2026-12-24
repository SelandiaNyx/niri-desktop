//! User theme, language, privacy & wallpaper state reader
//! (`~/.local/state/niridesk/{language,appearance,wallpaper,lock}.json`)
//! and zero-dependency POSIX wall-clock / strict single-language date formatter.

use std::env;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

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

/// Resolve the user's private state directory strictly from `$XDG_STATE_HOME`, `$HOME`, or
/// reentrant `getpwuid_r`. Never falls back to world-writable `/tmp/niridesk` because
/// another local user could poison theme/locale/wallpaper state in a shared temp directory.
fn state_dir() -> Option<PathBuf> {
    if let Some(xdg) = env::var_os("XDG_STATE_HOME").filter(|v| !v.is_empty()) {
        return Some(PathBuf::from(xdg).join("niridesk"));
    }
    if let Some(home) = env::var_os("HOME").filter(|v| !v.is_empty()) {
        return Some(PathBuf::from(home).join(".local/state/niridesk"));
    }
    crate::security::current_unix_home_dir().map(|h| h.join(".local/state/niridesk"))
}

fn is_supported_image_file(path: &Path) -> bool {
    if !path.is_file() {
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

fn resolve_locale_from_json(lang: &LanguageJson, app: &AppearanceJson) -> UiLocale {
    if let Some(code) = app.locale.as_deref().or(app.ui_language.as_deref())
        && !code.trim().eq_ignore_ascii_case("system")
        && let Some(parsed) = UiLocale::try_from_code(code)
    {
        return parsed;
    }
    if let Some(code) = lang.ui_language.as_deref()
        && !code.trim().eq_ignore_ascii_case("system")
        && let Some(parsed) = UiLocale::try_from_code(code)
    {
        return parsed;
    }
    if let Some(sess) = lang.session_locale.as_deref()
        && !sess.trim().is_empty()
        && let Some(parsed) = UiLocale::try_from_code(sess)
    {
        return parsed;
    }
    UiLocale::from_env()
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
    load_visual_config_from_dir_with_corner_profile(
        &dir,
        preset_override,
        mode_override,
        wallpaper_override,
        locale_override,
        corner_profile_override,
    )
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
/// `CornerProfile` override.
pub fn load_visual_config_from_dir_with_corner_profile(
    dir: &Path,
    preset_override: Option<&str>,
    mode_override: Option<ColorMode>,
    wallpaper_override: Option<&Path>,
    locale_override: Option<UiLocale>,
    corner_profile_override: Option<CornerProfile>,
) -> LockVisualConfig {
    let lang_json: LanguageJson =
        niridesk_sys::fs_safe::read_string_bounded_strict(&dir.join("language.json"), 256 * 1024, true)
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
        .or_else(|| app_json.font_size.map(|px| px / 14.0));
    let opacity_override = app_json
        .opacity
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
        .or_else(|| resolve_active_wallpaper(dir, mode));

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
    let hide_media = crate::media_status::resolve_hide_media_setting(
        cfg_hide_media,
        env_hide_media.as_deref(),
    );

    LockVisualConfig {
        theme,
        wallpaper_path,
        locale,
        hide_media,
    }
}

fn resolve_active_wallpaper(state_dir: &Path, mode: ColorMode) -> Option<PathBuf> {
    if let Ok(raw) = niridesk_sys::fs_safe::read_string_bounded_strict(
        &state_dir.join("wallpaper.json"),
        256 * 1024,
        true,
    ) && let Ok(wp) = serde_json::from_str::<WallpaperJson>(&raw)
        && let Some(sel) = wp.selection
    {
        if let Some(fb) = sel.fallback.as_deref() {
            let fb_path = Path::new(fb);
            if is_supported_image_file(fb_path) {
                return Some(fb_path.to_path_buf());
            }
        }
        if let Some(primary) = sel.path.as_deref() {
            let p = Path::new(primary);
            if is_supported_image_file(p) {
                return Some(p.to_path_buf());
            }
            if let Some(preview) = probe_workshop_preview(p) {
                return Some(preview);
            }
        }
    }

    let lock_basename = match mode {
        ColorMode::Dark => "miku-lock-dark.png",
        ColorMode::Light => "miku-lock-light.png",
    };
    let fixed_local = niridesk_sys::default_local_wallpapers_dir().join(lock_basename);
    if fixed_local.is_file() {
        return Some(fixed_local);
    }

    let asset_filename = format!("niri/assets/miku/{lock_basename}");
    if let Some(home) = env::var_os("HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(crate::security::current_unix_home_dir)
    {
        let cfg_asset = home.join(".config").join(&asset_filename);
        if cfg_asset.is_file() {
            return Some(cfg_asset);
        }
    }
    let repo_asset = PathBuf::from(&asset_filename);
    if repo_asset.is_file() {
        return Some(repo_asset);
    }

    None
}

/// Formatted local wall-clock & strict single-language date string (`12月08日 星期二` vs `Tue, Dec 08`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClockSnapshot {
    pub hh_mm: String,
    pub seconds: u8,
    pub date_subtitle: String,
}

impl ClockSnapshot {
    /// Capture current local wall-clock time formatted in pure Chinese (`UiLocale::ZhCn`).
    pub fn now() -> Self {
        Self::now_for_locale(UiLocale::ZhCn)
    }

    /// Capture current local wall-clock time formatted strictly in `locale`.
    pub fn now_for_locale(locale: UiLocale) -> Self {
        let epoch_secs = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs() as libc::time_t)
            .unwrap_or(0);
        Self::from_unix_timestamp_for_locale(epoch_secs, locale)
    }

    /// Format an explicit Unix timestamp in local timezone (`UiLocale::ZhCn`).
    pub fn from_unix_timestamp(epoch_secs: libc::time_t) -> Self {
        Self::from_unix_timestamp_for_locale(epoch_secs, UiLocale::ZhCn)
    }

    /// Format an explicit Unix timestamp strictly in `locale` (`ZhCn` = pure Chinese, `EnUs` = pure English).
    pub fn from_unix_timestamp_for_locale(epoch_secs: libc::time_t, locale: UiLocale) -> Self {
        // SAFETY: `libc::tm` is a plain C struct where all-zero bytes are valid before `localtime_r`.
        let mut tm = unsafe { std::mem::zeroed::<libc::tm>() };
        // SAFETY: `epoch_secs` and `tm` are valid stack variables for reentrant `localtime_r`.
        let ptr = unsafe { libc::localtime_r(&raw const epoch_secs, &raw mut tm) };
        if ptr.is_null() {
            return Self {
                hh_mm: "00:00".to_string(),
                seconds: 0,
                date_subtitle: match locale {
                    UiLocale::ZhCn => "01月01日 星期四".to_string(),
                    UiLocale::EnUs => "Thu, Jan 01".to_string(),
                },
            };
        }

        let hour = tm.tm_hour.clamp(0, 23);
        let min = tm.tm_min.clamp(0, 59);
        let sec = tm.tm_sec.clamp(0, 59) as u8;
        let month = (tm.tm_mon + 1).clamp(1, 12);
        let mday = tm.tm_mday.clamp(1, 31);
        let wday = tm.tm_wday.clamp(0, 6) as usize;

        const ZH_WDAYS: [&str; 7] = [
            "星期日", "星期一", "星期二", "星期三", "星期四", "星期五", "星期六",
        ];
        const EN_WDAYS: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
        const EN_MONTHS: [&str; 12] = [
            "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
        ];

        let date_subtitle = match locale {
            UiLocale::ZhCn => format!("{month:02}月{mday:02}日 {}", ZH_WDAYS[wday]),
            UiLocale::EnUs => format!(
                "{}, {} {mday:02}",
                EN_WDAYS[wday],
                EN_MONTHS[(month - 1) as usize]
            ),
        };

        Self {
            hh_mm: format!("{hour:02}:{min:02}"),
            seconds: sec,
            date_subtitle,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use niridesk_design::validate_single_language_copy;

    use super::*;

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

        let tmp = std::env::temp_dir().join(format!(
            "niridesk-lock-locale-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&tmp).unwrap();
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
        let tmp = std::env::temp_dir().join(format!(
            "niridesk-lock-preset-corner-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&tmp).unwrap();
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
        let tmp = std::env::temp_dir().join(format!(
            "niridesk-lock-opacity-flag-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&tmp).unwrap();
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
        let tmp = std::env::temp_dir().join(format!(
            "niridesk-lock-privacy-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&tmp).unwrap();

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
        let tmp = std::env::temp_dir().join(format!(
            "niridesk-lock-bounds-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&tmp).unwrap();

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
}
