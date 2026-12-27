//! Strict-absolute XDG state directory resolution and `O_NOFOLLOW | O_NONBLOCK` bounded JSON
//! loader for `niridesk-capture` theme and UI locale preferences.
//!
//! # Responsibilities
//! - Resolves the private user state directory from `$XDG_STATE_HOME`, `$HOME`, or reentrant
//!   `getpwuid_r`, rejecting empty, relative, NUL-containing, or parent-traversing (`..`) paths.
//! - Reads `language.json` and `appearance.json` exclusively via
//!   [`crate::output::read_bytes_bounded`] with `O_NOFOLLOW | O_NONBLOCK` and a 256 KiB cap.
//! - Sanitizes non-finite or out-of-range `font_scale`, `font_size`, and `opacity` values before
//!   resolving the active [`niridesk_design::ResolvedTheme`].
//!
//! # Non-Responsibilities
//! - Does NOT generate CSS (`css.rs`) or fall back to world-writable `/tmp/niridesk`.

use std::env;
use std::ffi::OsStr;
use std::os::unix::ffi::OsStrExt;
use std::path::{Component, Path, PathBuf};

use niridesk_design::{
    ColorMode, CornerProfile, EyeCareMode, MAX_FONT_SCALE, MIN_FONT_SCALE, UiLocale,
    default_preset, find_preset, resolve_opacity_override,
};
use serde::Deserialize;
use serde::de::DeserializeOwned;

use super::CaptureTheme;

/// Hard upper bound for `language.json` and `appearance.json` reads (256 KiB).
pub(super) const MAX_STATE_JSON_BYTES: usize = 256 * 1024;

#[derive(Debug, Default, Deserialize)]
pub(super) struct LanguageJson {
    pub(super) ui_language: Option<String>,
    pub(super) session_locale: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
pub(super) struct AppearanceJson {
    pub(super) preset: Option<String>,
    pub(super) color_mode: Option<String>,
    pub(super) eye_care: Option<String>,
    pub(super) corner_profile: Option<String>,
    pub(super) reduced_motion: Option<bool>,
    pub(super) opacity: Option<f32>,
    pub(super) custom_opacity: Option<bool>,
    pub(super) font_scale: Option<f32>,
    pub(super) font_size: Option<f32>,
    pub(super) locale: Option<String>,
    pub(super) ui_language: Option<String>,
}

/// Validate that an environment-supplied path is non-empty, NUL-free, strictly absolute, and free
/// of `..` traversal components (per XDG Base Directory Specification).
fn strict_abs_path(raw: &OsStr) -> Option<PathBuf> {
    let bytes = raw.as_bytes();
    if bytes.is_empty() || bytes.contains(&0) {
        return None;
    }
    let path = Path::new(raw);
    if !path.is_absolute() {
        return None;
    }
    if path
        .components()
        .any(|component| matches!(component, Component::ParentDir))
    {
        return None;
    }
    Some(path.to_path_buf())
}

/// Pure env-injected resolver for the user's private NiriDesk state directory.
///
/// Never falls back to world-writable `/tmp/niridesk`; returns `None` when none of
/// `$XDG_STATE_HOME`, `$HOME`, or `getpwuid_r` home yields a strict absolute path.
pub(super) fn state_dir_from_env(
    xdg_state_home: Option<&OsStr>,
    home: Option<&OsStr>,
    passwd_home: Option<&Path>,
) -> Option<PathBuf> {
    if let Some(xdg) = xdg_state_home.and_then(strict_abs_path) {
        return Some(xdg.join("niridesk"));
    }
    if let Some(home_dir) = home.and_then(strict_abs_path) {
        return Some(home_dir.join(".local/state/niridesk"));
    }
    passwd_home
        .and_then(|p| strict_abs_path(p.as_os_str()))
        .map(|h| h.join(".local/state/niridesk"))
}

/// Resolve the user's private state directory strictly from `$XDG_STATE_HOME`, `$HOME`, or
/// reentrant `getpwuid_r`.
pub(super) fn state_dir() -> Option<PathBuf> {
    let xdg = env::var_os("XDG_STATE_HOME");
    let home = env::var_os("HOME");
    let passwd = crate::output::current_unix_home_dir();
    state_dir_from_env(xdg.as_deref(), home.as_deref(), passwd.as_deref())
}

/// Read and deserialize a single regular-file JSON document under `dir` using
/// `O_NOFOLLOW | O_NONBLOCK` and [`MAX_STATE_JSON_BYTES`] bounding.
fn read_state_json<T: DeserializeOwned + Default>(dir: &Path, file_name: &str) -> T {
    let mut components = Path::new(file_name).components();
    let is_single_normal = matches!(components.next(), Some(Component::Normal(_)))
        && components.next().is_none();
    if !is_single_normal || !dir.is_absolute() {
        return T::default();
    }
    crate::output::read_bytes_bounded(&dir.join(file_name), MAX_STATE_JSON_BYTES, true)
        .ok()
        .and_then(|bytes| String::from_utf8(bytes).ok())
        .and_then(|raw| serde_json::from_str(&raw).ok())
        .unwrap_or_default()
}

/// Sanitize persisted `font_scale` (falling back to `font_size / 14.0` when `font_scale` is
/// absent, non-finite, or non-positive) and clamp finite output to `MIN_FONT_SCALE..=MAX_FONT_SCALE`.
pub(super) fn sanitize_font_scale(font_scale: Option<f32>, font_size: Option<f32>) -> Option<f32> {
    font_scale
        .filter(|v| v.is_finite() && *v > 0.0)
        .or_else(|| {
            font_size
                .filter(|px| px.is_finite() && *px > 0.0)
                .map(|px| px / 14.0)
        })
        .filter(|v| v.is_finite())
        .map(|v| v.clamp(MIN_FONT_SCALE, MAX_FONT_SCALE))
}

/// Guard persisted `opacity` against non-finite floats before delegating to
/// [`niridesk_design::resolve_opacity_override`].
pub(super) fn sanitize_opacity_override(
    opacity: Option<f32>,
    custom_opacity: Option<bool>,
) -> Option<f32> {
    opacity
        .filter(|v| v.is_finite())
        .and_then(|op| resolve_opacity_override(op, custom_opacity))
}

/// Build the fallback default [`CaptureTheme`] using current locale hints.
fn default_capture_theme() -> CaptureTheme {
    CaptureTheme {
        theme: default_preset().resolve(ColorMode::Dark, EyeCareMode::Comfort, false),
        locale: resolve_locale(&LanguageJson::default(), &AppearanceJson::default()),
    }
}

/// Load [`CaptureTheme`] from an explicit state directory (unit-testable without mutating env).
pub(super) fn load_from_state_dir(dir: &Path) -> CaptureTheme {
    let lang_json: LanguageJson = read_state_json(dir, "language.json");
    let app_json: AppearanceJson = read_state_json(dir, "appearance.json");

    let locale = resolve_locale(&lang_json, &app_json);
    let preset = app_json
        .preset
        .as_deref()
        .and_then(find_preset)
        .unwrap_or_else(default_preset);
    let mode = app_json
        .color_mode
        .as_deref()
        .and_then(ColorMode::from_slug)
        .unwrap_or(ColorMode::Dark);
    let eye_care = app_json
        .eye_care
        .as_deref()
        .and_then(EyeCareMode::from_slug)
        .unwrap_or(EyeCareMode::Comfort);
    let reduced_motion = app_json.reduced_motion.unwrap_or(false);
    let font_scale = sanitize_font_scale(app_json.font_scale, app_json.font_size);
    let opacity_override = sanitize_opacity_override(app_json.opacity, app_json.custom_opacity);

    let mut theme = preset.resolve_with_overrides(
        mode,
        eye_care,
        reduced_motion,
        opacity_override,
        font_scale,
    );
    if let Some(profile) = app_json
        .corner_profile
        .as_deref()
        .and_then(CornerProfile::from_slug)
    {
        theme = theme.with_corner_profile(profile);
    }

    CaptureTheme { theme, locale }
}

/// Load the active NiriDesk desktop theme & UI locale from the user's private state directory.
pub(super) fn load_active() -> CaptureTheme {
    let Some(dir) = state_dir() else {
        return default_capture_theme();
    };
    load_from_state_dir(&dir)
}

/// Strip Bidi/invisible formatting characters and surrounding whitespace before locale matching.
fn strip_bidi_and_trim(raw: &str) -> String {
    raw.chars()
        .filter(|&ch| !crate::sanitize::is_bidi_or_invisible_format(ch))
        .collect::<String>()
        .trim()
        .to_string()
}

/// Resolve UI locale priority: `appearance.{locale,ui_language}` -> `language.{ui_language,session_locale}`
/// -> process `LC_ALL` / `LANG` -> `EnUs`.
pub(super) fn resolve_locale(lang: &LanguageJson, app: &AppearanceJson) -> UiLocale {
    for candidate in [
        app.locale.as_deref(),
        app.ui_language.as_deref(),
        lang.ui_language.as_deref(),
        lang.session_locale.as_deref(),
    ]
    .into_iter()
    .flatten()
    {
        let trimmed = strip_bidi_and_trim(candidate);
        if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("system") {
            continue;
        }
        let lower = trimmed.to_ascii_lowercase();
        if lower.starts_with("zh") {
            return UiLocale::ZhCn;
        }
        if lower.starts_with("en") {
            return UiLocale::EnUs;
        }
    }
    if env::var("LC_ALL")
        .or_else(|_| env::var("LANG"))
        .is_ok_and(|v| strip_bidi_and_trim(&v).to_ascii_lowercase().starts_with("zh"))
    {
        UiLocale::ZhCn
    } else {
        UiLocale::EnUs
    }
}
