//! Safe system-fallback theme, locale, wallpaper, and greeter configuration loader.
//!
//! Designed to work seamlessly both when running as the unprivileged `greeter` user (without
//! readable `$HOME/.local/state/niridesk` files) and when pointed at a synced config dir
//! (`/etc/niridesk-greeter` or `--config-dir <path>`).

use std::env;
use std::fs::File;
use std::path::{Path, PathBuf};

use niridesk_design::{
    ColorMode, CornerProfile, EyeCareMode, ResolvedTheme, default_preset, find_preset,
};
use niridesk_ipc::UiLocale;
use niridesk_lock::state_loader::load_visual_config_from_dir_with_corner_profile;
use serde::Deserialize;

/// Default system-wide configuration directory readable by the `greeter` user.
pub const SYSTEM_GREETER_CONFIG_DIRS: [&str; 2] =
    ["/etc/niridesk-greeter", "/var/lib/niridesk-greeter"];

/// Default system-wide wallpaper probe paths readable by the `greeter` user.
const SYSTEM_WALLPAPER_BASES: [&str; 4] = [
    "/etc/niridesk-greeter/wallpaper",
    "/usr/share/niridesk-greeter/wallpaper",
    "/usr/share/backgrounds/niridesk-greeter",
    "/usr/share/backgrounds/niridesk-greeter-bg",
];

const SUPPORTED_IMAGE_EXTS: [&str; 5] = ["png", "jpg", "jpeg", "webp", "bmp"];

/// Optional greeter-specific overrides (`<config-dir>/greeter.json`).
#[derive(Debug, Default, Deserialize)]
struct GreeterJson {
    default_user: Option<String>,
    default_session: Option<String>,
    preset: Option<String>,
    color_mode: Option<String>,
    corner_profile: Option<String>,
    locale: Option<String>,
    wallpaper: Option<String>,
}

/// CLI and caller-supplied overrides for loading [`GreeterVisualConfig`].
#[derive(Debug, Default, Clone)]
pub struct GreeterConfigOptions {
    pub config_dir: Option<PathBuf>,
    pub preset_override: Option<String>,
    pub mode_override: Option<ColorMode>,
    pub corner_profile_override: Option<CornerProfile>,
    pub locale_override: Option<UiLocale>,
    pub wallpaper_override: Option<PathBuf>,
}

/// Resolved visual theme, locale, wallpaper, and default login preferences for `niridesk-greeter`.
#[derive(Debug, Clone)]
pub struct GreeterVisualConfig {
    pub theme: ResolvedTheme,
    pub wallpaper_path: Option<PathBuf>,
    pub locale: UiLocale,
    pub default_user: Option<String>,
    pub default_session: Option<String>,
    pub source_dir: Option<PathBuf>,
}

fn is_readable_image_file(path: &Path) -> bool {
    let Some(ext) = path.extension().and_then(|e| e.to_str()) else {
        return false;
    };
    if !SUPPORTED_IMAGE_EXTS
        .iter()
        .any(|allowed| ext.eq_ignore_ascii_case(allowed))
    {
        return false;
    }
    path.is_file() && File::open(path).is_ok()
}

fn has_any_state_file(dir: &Path) -> bool {
    if !dir.is_dir() {
        return false;
    }
    [
        "appearance.json",
        "language.json",
        "wallpaper.json",
        "greeter.json",
    ]
    .iter()
    .any(|name| File::open(dir.join(name)).is_ok())
}

fn user_state_dir() -> Option<PathBuf> {
    if let Some(xdg) = env::var_os("XDG_STATE_HOME").filter(|v| !v.is_empty()) {
        return Some(PathBuf::from(xdg).join("niridesk"));
    }
    env::var_os("HOME")
        .filter(|v| !v.is_empty())
        .map(|home| PathBuf::from(home).join(".local/state/niridesk"))
}

fn resolve_candidate_config_dir(explicit: Option<&Path>) -> Option<PathBuf> {
    if let Some(dir) = explicit {
        return dir.is_dir().then(|| dir.to_path_buf());
    }
    for sys in SYSTEM_GREETER_CONFIG_DIRS {
        let p = Path::new(sys);
        if has_any_state_file(p) {
            return Some(p.to_path_buf());
        }
    }
    if let Some(user_dir) = user_state_dir()
        && has_any_state_file(&user_dir)
    {
        return Some(user_dir);
    }
    None
}

fn probe_wallpaper_in_dir(dir: &Path) -> Option<PathBuf> {
    for stem in ["wallpaper", "greeter-wallpaper", "background"] {
        for ext in SUPPORTED_IMAGE_EXTS {
            let candidate = dir.join(format!("{stem}.{ext}"));
            if is_readable_image_file(&candidate) {
                return Some(candidate);
            }
        }
    }
    None
}

fn probe_system_wallpaper() -> Option<PathBuf> {
    for base in SYSTEM_WALLPAPER_BASES {
        for ext in SUPPORTED_IMAGE_EXTS {
            let candidate = PathBuf::from(format!("{base}.{ext}"));
            if is_readable_image_file(&candidate) {
                return Some(candidate);
            }
        }
    }
    None
}

/// Load greeter theme, locale, and wallpaper with guaranteed safe fallback when running without
/// readable user state files (such as under the unprivileged `greeter` account).
pub fn load_greeter_config(opts: &GreeterConfigOptions) -> GreeterVisualConfig {
    let source_dir = resolve_candidate_config_dir(opts.config_dir.as_deref());

    let greeter_json: GreeterJson = source_dir
        .as_deref()
        .and_then(|dir| {
            niridesk_sys::fs_safe::read_string_bounded_strict(
                &dir.join("greeter.json"),
                256 * 1024,
                true,
            )
            .ok()
        })
        .and_then(|raw| serde_json::from_str(&raw).ok())
        .unwrap_or_default();

    let effective_preset = opts
        .preset_override
        .as_deref()
        .or(greeter_json.preset.as_deref());
    let effective_mode = opts.mode_override.or_else(|| {
        greeter_json
            .color_mode
            .as_deref()
            .and_then(ColorMode::from_slug)
    });
    let effective_corner = opts.corner_profile_override.or_else(|| {
        greeter_json
            .corner_profile
            .as_deref()
            .and_then(CornerProfile::from_slug)
    });
    let effective_locale = opts.locale_override.or_else(|| {
        greeter_json
            .locale
            .as_deref()
            .filter(|s| !s.trim().eq_ignore_ascii_case("system"))
            .and_then(UiLocale::try_from_code)
    });
    let explicit_wallpaper = opts
        .wallpaper_override
        .as_deref()
        .filter(|p| is_readable_image_file(p))
        .map(Path::to_path_buf)
        .or_else(|| {
            greeter_json
                .wallpaper
                .as_deref()
                .map(Path::new)
                .filter(|p| is_readable_image_file(p))
                .map(Path::to_path_buf)
        });

    let (theme, locale, mut wallpaper_path) = if let Some(dir) = source_dir.as_deref() {
        let loaded = load_visual_config_from_dir_with_corner_profile(
            dir,
            effective_preset,
            effective_mode,
            explicit_wallpaper.as_deref(),
            effective_locale,
            effective_corner,
        );
        // Verify readability (an unprivileged `greeter` user cannot open 0700 home wallpapers).
        let readable_wp = loaded.wallpaper_path.filter(|p| is_readable_image_file(p));
        (loaded.theme, loaded.locale, readable_wp)
    } else {
        // Pure zero-state fallback when running as `greeter` user without state files.
        let preset = effective_preset
            .and_then(find_preset)
            .unwrap_or_else(default_preset);
        let mode = effective_mode.unwrap_or(ColorMode::Dark);
        let mut theme = preset.resolve(mode, EyeCareMode::Comfort, false);
        if let Some(profile) = effective_corner {
            theme = theme.with_corner_profile(profile);
        }
        let locale = effective_locale.unwrap_or_else(UiLocale::from_env);
        (theme, locale, explicit_wallpaper)
    };

    if wallpaper_path.is_none() {
        wallpaper_path = source_dir
            .as_deref()
            .and_then(probe_wallpaper_in_dir)
            .or_else(probe_system_wallpaper);
    }

    GreeterVisualConfig {
        theme,
        wallpaper_path,
        locale,
        default_user: greeter_json.default_user.filter(|s| !s.trim().is_empty()),
        default_session: greeter_json
            .default_session
            .filter(|s| !s.trim().is_empty()),
        source_dir,
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::time::{SystemTime, UNIX_EPOCH};

    use niridesk_design::WCAG_AAA_NORMAL;

    use super::*;

    #[test]
    fn missing_config_dir_falls_back_safely_to_wcag_aaa_default_theme() {
        let missing = env::temp_dir().join(format!(
            "niridesk-greeter-nonexistent-{}",
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let cfg = load_greeter_config(&GreeterConfigOptions {
            config_dir: Some(missing),
            locale_override: Some(UiLocale::EnUs),
            ..Default::default()
        });
        assert!(cfg.source_dir.is_none());
        assert_eq!(cfg.theme.preset_id, default_preset().id);
        assert_eq!(cfg.theme.mode, ColorMode::Dark);
        assert_eq!(cfg.locale, UiLocale::EnUs);
        assert!(
            cfg.theme
                .roles
                .ink
                .contrast_ratio(cfg.theme.roles.surface_card)
                >= WCAG_AAA_NORMAL
        );
    }

    #[test]
    fn custom_config_dir_loads_synced_appearance_language_and_greeter_json() {
        let dir = env::temp_dir().join(format!(
            "niridesk-greeter-cfg-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&dir).unwrap();
        fs::write(
            dir.join("appearance.json"),
            r#"{"preset":"niridesk_architectural","color_mode":"dark","opacity":0.90}"#,
        )
        .unwrap();
        fs::write(dir.join("language.json"), r#"{"ui_language":"zh_CN"}"#).unwrap();
        fs::write(
            dir.join("greeter.json"),
            r#"{"default_user":"alice","default_session":"niri-session"}"#,
        )
        .unwrap();

        let cfg = load_greeter_config(&GreeterConfigOptions {
            config_dir: Some(dir.clone()),
            ..Default::default()
        });
        assert_eq!(cfg.source_dir.as_deref(), Some(dir.as_path()));
        assert_eq!(cfg.theme.preset_id, "niridesk_architectural");
        assert_eq!(cfg.theme.mode, ColorMode::Dark);
        assert_eq!(cfg.locale, UiLocale::ZhCn);
        assert_eq!(cfg.default_user.as_deref(), Some("alice"));
        assert_eq!(cfg.default_session.as_deref(), Some("niri-session"));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn studio_background_is_a_real_fallback_but_explicit_images_win() {
        use niridesk_sys::greeter_wallpaper::{Bitmap, GREETER_BG_TARGET_PATH, Size};

        assert_eq!(
            format!("{}.bmp", SYSTEM_WALLPAPER_BASES[0]),
            GREETER_BG_TARGET_PATH
        );
        assert_eq!(SUPPORTED_IMAGE_EXTS.last(), Some(&"bmp"));
        let dir = env::temp_dir().join(format!(
            "greeter-fallback-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir(&dir).unwrap();
        let managed = dir.join(Path::new(GREETER_BG_TARGET_PATH).file_name().unwrap());
        let image = Bitmap::from_pixels(Size::new(1, 1).unwrap(), &[1, 2, 3], 3, 3).unwrap();
        fs::write(&managed, image.bytes()).unwrap();
        let mut options = GreeterConfigOptions {
            config_dir: Some(dir.clone()),
            ..Default::default()
        };
        assert_eq!(load_greeter_config(&options).wallpaper_path, Some(managed));
        let ordinary = dir.join("wallpaper.png");
        fs::write(&ordinary, b"readable").unwrap();
        assert_eq!(
            load_greeter_config(&options).wallpaper_path.as_ref(),
            Some(&ordinary)
        );
        let explicit = dir.join("explicit.jpg");
        fs::write(&explicit, b"readable").unwrap();
        options.wallpaper_override = Some(explicit.clone());
        assert_eq!(load_greeter_config(&options).wallpaper_path, Some(explicit));
        fs::remove_dir_all(dir).unwrap();
    }
}
