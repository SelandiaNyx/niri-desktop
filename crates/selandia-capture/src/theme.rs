//! Active `selandia-design` theme & locale loader + GTK 4.24 CSS generator for the
//! `selandia-capture` floating annotation toolbar and HUD controls.

use std::env;
use std::fs;
use std::path::PathBuf;

use selandia_design::{
    ColorMode, CornerProfile, EyeCareMode, ResolvedTheme, UiLocale, default_preset, find_preset,
    generate_shell_gtk4_css,
};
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
    font_scale: Option<f32>,
    font_size: Option<f32>,
    locale: Option<String>,
    ui_language: Option<String>,
}

/// Active visual configuration loaded from `~/.local/state/selandia-niri/`.
#[derive(Debug, Clone)]
pub struct CaptureTheme {
    pub theme: ResolvedTheme,
    pub locale: UiLocale,
}

impl CaptureTheme {
    pub fn is_zh(&self) -> bool {
        matches!(self.locale, UiLocale::ZhCn)
    }

    /// Load the active Selandia desktop theme & UI locale, gracefully falling back to
    /// `selandia_design::default_preset()` when state JSON is absent.
    pub fn load_active() -> Self {
        let dir = state_dir();
        let lang_json: LanguageJson = fs::read_to_string(dir.join("language.json"))
            .ok()
            .and_then(|raw| serde_json::from_str(&raw).ok())
            .unwrap_or_default();
        let app_json: AppearanceJson = fs::read_to_string(dir.join("appearance.json"))
            .ok()
            .and_then(|raw| serde_json::from_str(&raw).ok())
            .unwrap_or_default();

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
        let font_scale = app_json
            .font_scale
            .or_else(|| app_json.font_size.map(|px| px / 14.0));

        let mut theme = preset.resolve_with_overrides(
            mode,
            eye_care,
            reduced_motion,
            app_json.opacity,
            font_scale,
        );
        if let Some(profile) = app_json
            .corner_profile
            .as_deref()
            .and_then(CornerProfile::from_slug)
        {
            theme = theme.with_corner_profile(profile);
        }

        Self { theme, locale }
    }

    /// Generate warning-free GTK 4.24 CSS combining `selandia-design` shell tokens with
    /// dedicated `selandia-capture` floating toolbar, swatch, and popover styles.
    pub fn build_gtk4_css(&self) -> String {
        let base_css = generate_shell_gtk4_css(&self.theme);
        let r = &self.theme.roles;
        let g = &self.theme.geometry;
        let toolbar_bg = r.surface_card.to_rgba_css(0.94);
        let pill_bg = r.surface_highest.to_rgba_css(0.92);
        let hover_bg = r.surface_high.to_rgba_css(0.96);
        let border_col = r.hairline_strong.to_rgba_css(0.65);
        let accent_hex = r.accent.to_hex();
        let on_accent_hex = r.on_accent.to_hex();
        let ink_hex = r.ink.to_hex();
        let muted_hex = r.ink_muted.to_hex();
        let success_hex = r.success.to_hex();
        let on_success_hex = r.on_success.to_hex();
        let error_hex = r.error.to_hex();
        let radius = g.deck_radius_px.clamp(4, 16);
        let ctrl_radius = g.control_radius_px.clamp(3, 10);

        format!(
            r#"{base_css}

/* === selandia-capture native overlay & annotation toolbar === */
window.nyx-capture-window {{
  background-color: transparent;
}}

.nyx-capture-toolbar {{
  background-color: {toolbar_bg};
  border: 1px solid {border_col};
  border-radius: {radius}px;
  padding: 6px 10px;
  box-shadow: 0 10px 30px rgba(0, 0, 0, 0.45);
}}

.nyx-capture-sep {{
  background-color: {border_col};
  min-width: 1px;
  margin: 4px 4px;
}}

button.nyx-capture-tool {{
  min-width: 34px;
  min-height: 32px;
  padding: 4px 8px;
  border-radius: {ctrl_radius}px;
  border: 1px solid transparent;
  background-color: transparent;
  color: {ink_hex};
  font-weight: 600;
}}

button.nyx-capture-tool:hover {{
  background-color: {hover_bg};
  border-color: {border_col};
}}

button.nyx-capture-tool.active {{
  background-color: {accent_hex};
  color: {on_accent_hex};
  border-color: {accent_hex};
}}

button.nyx-capture-action {{
  min-height: 32px;
  padding: 4px 12px;
  border-radius: {ctrl_radius}px;
  border: 1px solid {border_col};
  background-color: {pill_bg};
  color: {ink_hex};
  font-weight: 600;
}}

button.nyx-capture-action:hover {{
  background-color: {hover_bg};
}}

button.nyx-capture-action.primary {{
  background-color: {accent_hex};
  color: {on_accent_hex};
  border-color: {accent_hex};
}}

button.nyx-capture-action.success {{
  background-color: {success_hex};
  color: {on_success_hex};
  border-color: {success_hex};
}}

button.nyx-capture-action.danger {{
  color: {error_hex};
}}

button.nyx-capture-swatch {{
  min-width: 22px;
  min-height: 22px;
  padding: 0;
  border-radius: 999px;
  border: 2px solid transparent;
}}

button.nyx-capture-swatch.active {{
  border-color: {ink_hex};
  box-shadow: 0 0 0 2px {accent_hex};
}}

.nyx-capture-toast {{
  background-color: {toolbar_bg};
  border: 1px solid {accent_hex};
  border-radius: {radius}px;
  padding: 8px 14px;
  color: {ink_hex};
  font-weight: 600;
  box-shadow: 0 8px 24px rgba(0, 0, 0, 0.42);
}}

.nyx-capture-text-box {{
  background-color: {toolbar_bg};
  border: 1px solid {accent_hex};
  border-radius: {ctrl_radius}px;
  padding: 6px;
  box-shadow: 0 8px 24px rgba(0, 0, 0, 0.45);
}}

entry.nyx-capture-text-entry {{
  min-width: 220px;
  color: {ink_hex};
  background-color: {pill_bg};
  border: 1px solid {border_col};
  border-radius: {ctrl_radius}px;
  padding: 4px 8px;
}}

label.nyx-capture-meta {{
  color: {muted_hex};
  font-size: 11px;
  font-weight: 600;
}}
"#
        )
    }
}

fn state_dir() -> PathBuf {
    if let Some(xdg) = env::var_os("XDG_STATE_HOME").filter(|v| !v.is_empty()) {
        return PathBuf::from(xdg).join("selandia-niri");
    }
    if let Some(home) = env::var_os("HOME").filter(|v| !v.is_empty()) {
        return PathBuf::from(home).join(".local/state/selandia-niri");
    }
    PathBuf::from("/tmp/selandia-niri")
}

fn resolve_locale(lang: &LanguageJson, app: &AppearanceJson) -> UiLocale {
    for candidate in [
        app.locale.as_deref(),
        app.ui_language.as_deref(),
        lang.ui_language.as_deref(),
        lang.session_locale.as_deref(),
    ]
    .into_iter()
    .flatten()
    {
        let trimmed = candidate.trim();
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
        .is_ok_and(|v| v.to_ascii_lowercase().starts_with("zh"))
    {
        UiLocale::ZhCn
    } else {
        UiLocale::EnUs
    }
}
