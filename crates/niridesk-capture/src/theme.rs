//! Active `niridesk-design` theme & locale loader + Spatial Glass v2 GTK 4.24 CSS generator for
//! the `niridesk-capture` floating annotation toolbar, inline text popover, and toast controls.
//!
//! Reads `~/.local/state/niridesk/{language,appearance}.json` via XDG paths (falling back
//! gracefully to `niridesk_design::default_preset()` when absent) and layers warning-free GTK 4.24
//! Spatial Glass v2 styles onto `generate_shell_gtk4_css` (zero Web-only properties like `cursor:`
//! or `gap:`; pointer cursors are applied natively via `WidgetExt::set_cursor_from_name`).
//! Does NOT own Cairo canvas painting or interactive event handling (`overlay.rs`).

use std::env;
use std::path::PathBuf;

use niridesk_design::{
    ColorMode, CornerProfile, EyeCareMode, ResolvedTheme, Rgb, UiLocale, default_preset,
    find_preset, generate_shell_gtk4_css, resolve_opacity_override,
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
    custom_opacity: Option<bool>,
    font_scale: Option<f32>,
    font_size: Option<f32>,
    locale: Option<String>,
    ui_language: Option<String>,
}

/// Active visual configuration loaded from `~/.local/state/niridesk/`.
#[derive(Debug, Clone)]
pub struct CaptureTheme {
    pub theme: ResolvedTheme,
    pub locale: UiLocale,
}

impl CaptureTheme {
    pub fn is_zh(&self) -> bool {
        matches!(self.locale, UiLocale::ZhCn)
    }

    /// Load the active NiriDesk desktop theme & UI locale, gracefully falling back to
    /// `niridesk_design::default_preset()` when state JSON is absent.
    pub fn load_active() -> Self {
        let Some(dir) = state_dir() else {
            return Self {
                theme: default_preset().resolve(ColorMode::Dark, EyeCareMode::Comfort, false),
                locale: resolve_locale(&LanguageJson::default(), &AppearanceJson::default()),
            };
        };
        let lang_json: LanguageJson =
            crate::output::read_bytes_bounded(&dir.join("language.json"), 256 * 1024, true)
                .ok()
                .and_then(|bytes| String::from_utf8(bytes).ok())
                .and_then(|raw| serde_json::from_str(&raw).ok())
                .unwrap_or_default();
        let app_json: AppearanceJson =
            crate::output::read_bytes_bounded(&dir.join("appearance.json"), 256 * 1024, true)
                .ok()
                .and_then(|bytes| String::from_utf8(bytes).ok())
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
        if let Some(profile) = app_json
            .corner_profile
            .as_deref()
            .and_then(CornerProfile::from_slug)
        {
            theme = theme.with_corner_profile(profile);
        }

        Self { theme, locale }
    }

    /// Generate warning-free GTK 4.24 Spatial Glass v2 CSS combining `niridesk-design` shell
    /// tokens with dedicated `niridesk-capture` floating toolbar, swatch, toast, and popover
    /// styles.
    ///
    /// Optical invariants:
    /// - Honors `theme.elevation` (`deck_opacity`, `osd_opacity`, `niri_blur_enabled`, `shadow_alpha`)
    ///   and `theme.geometry` (`island_radius_px`, `card_radius_px`, `control_radius_px`,
    ///   `border_width_px`, `accent_spine_px`).
    /// - Applies polarity-aware Liquid Glass top specular rims (`inset 0 1px 0 ...`) matching
    ///   `niridesk-design::generate_shell_gtk4_css`.
    /// - Emits zero Web-only CSS properties forbidden by GTK 4.24 (never `cursor:` or `gap:`).
    pub fn build_gtk4_css(&self) -> String {
        let base_css = generate_shell_gtk4_css(&self.theme);
        let r = &self.theme.roles;
        let g = &self.theme.geometry;
        let e = &self.theme.elevation;
        let dark = self.theme.mode.is_dark();

        // When compositor blur is disabled, lift glass surface floor slightly so floating controls
        // stay effortlessly legible over busy desktop screenshots.
        let blur_floor_lift = if e.niri_blur_enabled { 0.0 } else { 0.06 };
        let toolbar_alpha = (e.deck_opacity + blur_floor_lift).clamp(0.76, 0.97);
        let toast_alpha = (e.osd_opacity + blur_floor_lift).clamp(0.82, 0.98);
        let pill_alpha = (e.osd_opacity - 0.04 + blur_floor_lift).clamp(0.74, 0.96);

        let toolbar_bg = r.surface_card.to_rgba_css(toolbar_alpha);
        let toast_bg = r.surface_highest.to_rgba_css(toast_alpha);
        let pill_bg = r.surface_high.to_rgba_css(pill_alpha);
        let border_w = g.border_width_px.max(1);
        let toolbar_radius = g.island_radius_px.clamp(4, 20);
        let card_radius = g.card_radius_px.clamp(4, 14);
        let ctrl_radius = g.control_radius_px.clamp(2, 10);
        let accent_hex = r.accent.to_hex();
        let on_accent_hex = r.on_accent.to_hex();
        let ink_hex = r.ink.to_hex();
        let muted_hex = r.ink_muted.to_hex();
        let success_hex = r.success.to_hex();
        let on_success_hex = r.on_success.to_hex();
        let error_hex = r.error.to_hex();
        let on_error_hex = r.on_error.to_hex();

        let glass_sheen = if dark {
            "linear-gradient(180deg, rgba(255, 255, 255, 0.075) 0%, rgba(255, 255, 255, 0.015) 38%, rgba(0, 0, 0, 0.05) 100%)"
        } else {
            "linear-gradient(180deg, rgba(255, 255, 255, 0.56) 0%, rgba(255, 255, 255, 0.14) 44%, rgba(15, 23, 32, 0.03) 100%)"
        };
        let drop_alpha = if dark {
            e.shadow_alpha.clamp(0.28, 0.52)
        } else {
            (e.shadow_alpha * 0.42).clamp(0.10, 0.20)
        };
        let drop_shadow = Rgb::BLACK.to_rgba_css(drop_alpha);
        let toolbar_shadow = if dark {
            format!(
                "0 12px 32px {drop_shadow}, inset 0 1px 0 rgba(255, 255, 255, 0.14), inset 0 -1px 0 rgba(0, 0, 0, 0.28)"
            )
        } else {
            format!(
                "0 10px 28px {drop_shadow}, inset 0 1px 0 rgba(255, 255, 255, 0.84), inset 0 -1px 0 rgba(15, 23, 32, 0.08)"
            )
        };
        let card_shadow = if dark {
            format!(
                "0 8px 24px {drop_shadow}, inset 0 1px 0 rgba(255, 255, 255, 0.14), inset 0 -1px 0 rgba(0, 0, 0, 0.26)"
            )
        } else {
            format!(
                "0 8px 22px {drop_shadow}, inset 0 1px 0 rgba(255, 255, 255, 0.82), inset 0 -1px 0 rgba(15, 23, 32, 0.07)"
            )
        };
        let ctrl_rim = if dark {
            "0 1px 2px rgba(0, 0, 0, 0.18), inset 0 1px 0 rgba(255, 255, 255, 0.08)"
        } else {
            "0 1px 2px rgba(15, 23, 32, 0.05), inset 0 1px 0 rgba(255, 255, 255, 0.72)"
        };
        // Matches `niridesk-design`'s `guard_semantic` danger tint (18% dark / 10% light) so
        // `--nd-danger` foreground ink preserves >= 4.5:1 contrast over the red hover wash.
        let danger_hover_pct = if dark { 20 } else { 12 };
        let spine_rule = if g.accent_spine_px > 0 {
            format!("border-left: {}px solid var(--nd-accent);", g.accent_spine_px)
        } else {
            String::new()
        };
        let motion_fast = if self.theme.reduced_motion {
            "transition: none;"
        } else {
            "transition: background-color 140ms ease, border-color 140ms ease, color 140ms ease, box-shadow 160ms cubic-bezier(0.22, 1, 0.36, 1);"
        };
        let meta_px = (self.theme.base_size_px * 0.78).clamp(10.0, 15.0).round();

        let _ = error_hex;
        let capture_extra = format!(
            r#"
/* === niridesk-capture Spatial Glass v2 overlay & annotation toolbar === */

window.nd-capture-window {{
  background-color: transparent;
}}

.nd-capture-toolbar {{
  background-color: {toolbar_bg};
  background-image: {glass_sheen};
  border: {border_w}px solid var(--nd-border-strong);
  border-radius: {toolbar_radius}px;
  padding: 6px 10px;
  box-shadow: {toolbar_shadow};
}}

.nd-capture-sep {{
  background-color: var(--nd-border-strong);
  min-width: 1px;
  margin: 4px 4px;
}}

button.nd-capture-tool {{
  min-width: 34px;
  min-height: 32px;
  padding: 4px 8px;
  border-radius: {ctrl_radius}px;
  border: {border_w}px solid transparent;
  background-image: none;
  background-color: transparent;
  color: {ink_hex};
  font-weight: 600;
  {motion_fast}
}}

button.nd-capture-tool:hover {{
  background-color: var(--nd-glass-hover);
  border-color: var(--nd-border-strong);
}}

button.nd-capture-tool:active {{
  background-color: var(--nd-glass-press);
}}

button.nd-capture-tool.active {{
  background-color: {accent_hex};
  color: {on_accent_hex};
  border-color: {accent_hex};
  box-shadow: {ctrl_rim};
}}

button.nd-capture-tool:focus-visible,
button.nd-capture-action:focus-visible,
button.nd-capture-swatch:focus-visible {{
  outline: 2px solid var(--nd-accent);
  outline-offset: -2px;
}}

button.nd-capture-action {{
  min-height: 32px;
  padding: 4px 12px;
  border-radius: {ctrl_radius}px;
  border: {border_w}px solid var(--nd-border-strong);
  background-image: none;
  background-color: {pill_bg};
  color: {ink_hex};
  box-shadow: {ctrl_rim};
  font-weight: 600;
  {motion_fast}
}}

button.nd-capture-action:hover {{
  background-color: var(--nd-glass-hover);
  border-color: var(--nd-hairline-strong);
}}

button.nd-capture-action:active {{
  background-color: var(--nd-glass-press);
}}

button.nd-capture-action.primary {{
  background-color: {accent_hex};
  color: {on_accent_hex};
  border-color: {accent_hex};
}}

button.nd-capture-action.primary:hover {{
  background-color: var(--nd-accent-hover);
  color: {on_accent_hex};
  border-color: var(--nd-accent-hover);
}}

button.nd-capture-action.success {{
  background-color: {success_hex};
  color: {on_success_hex};
  border-color: {success_hex};
}}

button.nd-capture-action.success:hover {{
  background-color: color-mix(in oklab, var(--nd-success) 86%, var(--nd-on-success));
  color: {on_success_hex};
  border-color: {success_hex};
}}

button.nd-capture-action.danger {{
  color: var(--nd-danger);
  border-color: color-mix(in oklab, var(--nd-danger) 48%, var(--nd-border-strong));
}}

button.nd-capture-action.danger:hover {{
  background-color: color-mix(in oklab, var(--nd-danger) {danger_hover_pct}%, var(--nd-surface-high));
  color: var(--nd-danger);
  border-color: var(--nd-danger);
}}

button.nd-capture-action.danger:active {{
  background-color: var(--nd-danger);
  color: {on_error_hex};
  border-color: var(--nd-danger);
}}

button.nd-capture-swatch {{
  min-width: 22px;
  min-height: 22px;
  padding: 0;
  border-radius: 999px;
  border: 2px solid var(--nd-border-subtle);
  {motion_fast}
}}

button.nd-capture-swatch:hover {{
  border-color: var(--nd-ink);
}}

button.nd-capture-swatch.active {{
  border-color: {ink_hex};
  box-shadow: 0 0 0 2px {accent_hex};
}}

.nd-capture-toast {{
  background-color: {toast_bg};
  background-image: {glass_sheen};
  border: {border_w}px solid var(--nd-border-strong);
  {spine_rule}
  border-radius: {card_radius}px;
  padding: 8px 14px;
  color: {ink_hex};
  font-weight: 600;
  box-shadow: {card_shadow};
}}

.nd-capture-text-box {{
  background-color: {toolbar_bg};
  background-image: {glass_sheen};
  border: {border_w}px solid {accent_hex};
  {spine_rule}
  border-radius: {card_radius}px;
  padding: 6px;
  box-shadow: {card_shadow};
}}

entry.nd-capture-text-entry {{
  min-width: 220px;
  color: {ink_hex};
  background-color: {pill_bg};
  border: {border_w}px solid var(--nd-border-strong);
  border-radius: {ctrl_radius}px;
  padding: 4px 8px;
}}

label.nd-capture-meta {{
  color: {muted_hex};
  font-size: {meta_px}px;
  font-weight: 600;
}}

/* === Pin-to-Screen floating sticker window (GTK 4.12 flattened) === */

window.nd-capture-pin-window {{
  background-color: transparent;
}}

.nd-capture-pin-frame {{
  border: {border_w}px solid var(--nd-border-strong);
  border-radius: {ctrl_radius}px;
  box-shadow: {card_shadow};
  background-color: transparent;
}}

.nd-capture-pin-hud {{
  background-color: {toolbar_bg};
  background-image: {glass_sheen};
  border: {border_w}px solid var(--nd-border-strong);
  border-radius: {card_radius}px;
  padding: 4px 6px;
  box-shadow: {card_shadow};
}}

button.nd-capture-pin-btn {{
  min-width: 28px;
  min-height: 26px;
  padding: 2px 8px;
  border-radius: {ctrl_radius}px;
  border: {border_w}px solid transparent;
  background-image: none;
  background-color: transparent;
  color: {ink_hex};
  font-size: {meta_px}px;
  font-weight: 600;
  {motion_fast}
}}

button.nd-capture-pin-btn:hover {{
  background-color: var(--nd-glass-hover);
  border-color: var(--nd-border-strong);
}}

button.nd-capture-pin-btn:active {{
  background-color: var(--nd-glass-press);
}}

button.nd-capture-pin-btn:focus-visible {{
  outline: 2px solid var(--nd-accent);
  outline-offset: -2px;
}}

button.nd-capture-pin-btn.danger {{
  color: var(--nd-danger);
}}

button.nd-capture-pin-btn.danger:hover {{
  background-color: color-mix(in oklab, var(--nd-danger) {danger_hover_pct}%, var(--nd-surface-high));
  color: var(--nd-danger);
  border-color: var(--nd-danger);
}}

label.nd-capture-pin-badge {{
  background-color: {toast_bg};
  background-image: {glass_sheen};
  border: {border_w}px solid var(--nd-border-strong);
  border-radius: {card_radius}px;
  padding: 4px 10px;
  color: {ink_hex};
  font-size: {meta_px}px;
  font-weight: 700;
  box-shadow: {ctrl_rim};
}}
"#
        );
        format!(
            "{base_css}\n{}",
            niridesk_design::flatten_niridesk_css(&capture_extra, &self.theme)
        )
    }
}

/// Resolve the user's private state directory strictly from `$XDG_STATE_HOME`, `$HOME`, or
/// reentrant `getpwuid_r` — never falling back to world-writable `/tmp/niridesk`.
fn state_dir() -> Option<PathBuf> {
    if let Some(xdg) = env::var_os("XDG_STATE_HOME").filter(|v| !v.is_empty()) {
        return Some(PathBuf::from(xdg).join("niridesk"));
    }
    if let Some(home) = env::var_os("HOME").filter(|v| !v.is_empty()) {
        return Some(PathBuf::from(home).join(".local/state/niridesk"));
    }
    crate::output::current_unix_home_dir().map(|h| h.join(".local/state/niridesk"))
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

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::rc::Rc;
    use std::sync::Mutex;

    use niridesk_design::{all_presets, default_preset};

    use super::*;

    /// GTK4 CSS property tables initialize lazily and are not thread-safe across parallel tests.
    static CAPTURE_CSS_LOCK: Mutex<()> = Mutex::new(());

    #[test]
    fn capture_spatial_glass_css_parses_cleanly_in_gtk4_across_all_presets_modes_and_profiles() {
        for preset in all_presets() {
            for mode in ColorMode::ALL {
                for profile in CornerProfile::ALL {
                    let theme = preset
                        .resolve(mode, EyeCareMode::Comfort, false)
                        .with_corner_profile(profile);
                    let ct = CaptureTheme {
                        theme,
                        locale: UiLocale::ZhCn,
                    };
                    let css = ct.build_gtk4_css();

                    // Must expose Spatial Glass specular rims, flattened concrete danger color, and zero forbidden props.
                    assert!(
                        niridesk_design::find_gtk416_css_tokens(&css).is_empty(),
                        "GTK 4.16+ syntax leaked for {}: {:?}",
                        preset.id,
                        niridesk_design::find_gtk416_css_tokens(&css)
                    );
                    assert!(css.contains(&format!("color: {};", ct.theme.roles.error)));
                    assert!(css.contains("button.nd-capture-action.danger:hover"));
                    assert!(css.contains(".nd-capture-pin-hud"));
                    assert!(css.contains("button.nd-capture-pin-btn"));
                    assert!(css.contains("inset 0 1px 0 rgba(255, 255, 255,"));
                    assert!(!css.contains("cursor:"), "GTK4 CSS must never emit Web-only `cursor:`");
                    assert!(!css.contains("\n  gap:"), "GTK4 CSS must never emit Web-only `gap:`");

                    let errors = {
                        let _guard = CAPTURE_CSS_LOCK.lock().unwrap();
                        let provider = gtk4::glib::Object::new::<gtk4::CssProvider>();
                        let collected: Rc<RefCell<Vec<String>>> = Rc::new(RefCell::new(Vec::new()));
                        let c_clone = Rc::clone(&collected);
                        provider.connect_parsing_error(move |_prov, section, err| {
                            c_clone.borrow_mut().push(format!(
                                "line {}: {}",
                                section.start_location().lines() + 1,
                                err
                            ));
                        });
                        provider.load_from_string(&css);
                        collected.borrow().clone()
                    };
                    assert!(
                        errors.is_empty(),
                        "GTK4 CSS parsing errors for preset={} mode={:?} profile={:?}: {:?}",
                        preset.id,
                        mode,
                        profile,
                        errors
                    );
                }
            }
        }

        // Verify CornerProfile geometry actually drives toolbar & control radii.
        let soft = CaptureTheme {
            theme: default_preset()
                .resolve(ColorMode::Dark, EyeCareMode::Comfort, false)
                .with_corner_profile(CornerProfile::SoftTactile),
            locale: UiLocale::EnUs,
        }
        .build_gtk4_css();
        let chamfer = CaptureTheme {
            theme: default_preset()
                .resolve(ColorMode::Dark, EyeCareMode::Comfort, false)
                .with_corner_profile(CornerProfile::TechnicalChamfer),
            locale: UiLocale::EnUs,
        }
        .build_gtk4_css();
        assert!(soft.contains("border-radius: 20px;"));
        assert!(chamfer.contains("border-radius: 6px;"));
    }
}
