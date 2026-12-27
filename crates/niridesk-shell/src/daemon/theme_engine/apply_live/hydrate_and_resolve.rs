//! Disk re-hydration, pure IPC sanitization helpers, and theme/geometry resolution for
//! `ShellCoordinator::apply_theme_and_settings_live`.
//!
//! - **Owns**: `sanitize_theme_err_token`, `sanitize_opacity_override`, `sanitize_font_scale`,
//!   `sanitize_mono_size`, `hydrate_theme_params`, and `resolve_theme_update`.
//! - **Does NOT own**: GTK CSS swaps, Layer-Shell anchor updates, persistence, or IPC fan-out
//!   (`apply_surfaces_and_persist`).
//! - **Safety invariant**: Non-finite/out-of-range IPC floats are rejected or clamped before
//!   reaching `model.theme`, `appearance.json`, or `StageRequest::SetTheme`; echoed error tokens
//!   strip C0/C1 controls and Unicode Bidi formatting marks and cap length at 64 chars.

use niridesk_design::{
    ColorMode, CornerProfile, DynamicThemeRequest, DynamicVariant, EyeCareMode, MAX_CHROMA_SCALE,
    MAX_FONT_SCALE, MAX_HUE_NUDGE_DEG, MIN_CHROMA_SCALE, MIN_FONT_SCALE, MIN_HUE_NUDGE_DEG, Rgb,
    StageUiResidencePolicy, default_preset, find_preset, parse_dynamic_preset_id,
    resolve_opacity_override,
};
use niridesk_ipc::UiLocale;
use niridesk_sys::text_sanitize::is_bidi_or_invisible_format;
use niridesk_sys::{AppearanceConfigFile, LanguageConfigFile, load_user_desktop_state};

use super::super::super::ShellCoordinator;
use super::super::types::{
    ThemeUpdateParams, resolve_font_overrides_from_appearance, sync_appearance_fonts_from_disk,
};
use super::{DiskFontOverrides, ResolvedThemeUpdate};
use crate::state::{BackendCommand, set_clock_timezone_override};

const MAX_THEME_ERR_TOKEN_CHARS: usize = 64;

fn truncate_with_ellipsis(out: String) -> String {
    let mut capped: String = out.chars().take(MAX_THEME_ERR_TOKEN_CHARS - 1).collect();
    while capped.ends_with(' ') {
        capped.pop();
    }
    capped.push('…');
    capped
}

#[derive(Clone, Copy)]
enum AnsiState {
    Normal,
    Esc,
    Csi,
    Osc,
    OscEsc,
}

/// Strip 7-bit/C1 ANSI CSI and OSC escape sequences, C0/C1 control chars, and Unicode Bidi
/// overrides/isolates/marks, collapse whitespace, trim, and cap at 64 Unicode scalar values with
/// `'…'` (trimming trailing space before `'…'`).
pub(super) fn sanitize_theme_err_token(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len().min(MAX_THEME_ERR_TOKEN_CHARS * 4));
    let (mut pending_space, mut count) = (false, 0usize);
    let mut state = AnsiState::Normal;
    for ch in raw.chars() {
        match state {
            AnsiState::Normal => {}
            AnsiState::Esc => match ch {
                '[' => {
                    state = AnsiState::Csi;
                    continue;
                }
                ']' => {
                    state = AnsiState::Osc;
                    continue;
                }
                _ => {
                    // Bare ESC without `[`/`]`: drop ESC and reprocess `ch` normally.
                    state = AnsiState::Normal;
                }
            },
            AnsiState::Csi => {
                // ECMA-48 CSI: parameter/intermediate bytes 0x20..=0x3F, final byte 0x40..=0x7E.
                if ('\u{0020}'..='\u{003F}').contains(&ch) {
                    continue;
                }
                state = AnsiState::Normal;
                if ('\u{0040}'..='\u{007E}').contains(&ch) {
                    continue;
                }
            }
            AnsiState::Osc => {
                // OSC terminated by BEL (0x07), C1 ST (U+009C), or 7-bit ST (`ESC \`).
                if ch == '\x07' || ch == '\u{009C}' {
                    state = AnsiState::Normal;
                } else if ch == '\x1B' {
                    state = AnsiState::OscEsc;
                }
                continue;
            }
            AnsiState::OscEsc => match ch {
                '\\' => {
                    state = AnsiState::Normal;
                    continue;
                }
                '[' => {
                    state = AnsiState::Csi;
                    continue;
                }
                ']' => {
                    state = AnsiState::Osc;
                    continue;
                }
                _ => {
                    state = AnsiState::Normal;
                }
            },
        }
        if ch == '\x1B' {
            state = AnsiState::Esc;
            continue;
        }
        if ch == '\u{009B}' {
            state = AnsiState::Csi;
            continue;
        }
        if ch == '\u{009D}' {
            state = AnsiState::Osc;
            continue;
        }
        if is_bidi_or_invisible_format(ch) {
            continue;
        }
        if ch.is_whitespace() {
            pending_space |= !out.is_empty();
            continue;
        }
        if ch.is_control() {
            continue;
        }
        if pending_space {
            if count == MAX_THEME_ERR_TOKEN_CHARS {
                return truncate_with_ellipsis(out);
            }
            out.push(' ');
            count += 1;
            pending_space = false;
        }
        if count == MAX_THEME_ERR_TOKEN_CHARS {
            return truncate_with_ellipsis(out);
        }
        out.push(ch);
        count += 1;
    }
    out
}

/// Reject non-finite IPC floats and clamp explicit opacity overrides to design bounds.
pub(super) fn sanitize_opacity_override(opt: Option<f32>) -> Option<f32> {
    opt.and_then(|v| resolve_opacity_override(v, Some(true)))
}

/// Clamp finite font scale to `0.85..=1.35`, defaulting non-finite values to clamped `fallback`
/// (or `1.0` when `fallback` itself is non-finite).
pub(super) fn sanitize_font_scale(opt: Option<f32>, fallback: f32) -> f32 {
    let safe_fallback = if fallback.is_finite() {
        fallback.clamp(MIN_FONT_SCALE, MAX_FONT_SCALE)
    } else {
        1.0
    };
    opt.filter(|v| v.is_finite())
        .map_or(safe_fallback, |v| v.clamp(MIN_FONT_SCALE, MAX_FONT_SCALE))
}

/// Accept finite non-default mono font sizes strictly within `6.0..=32.0`.
pub(super) fn sanitize_mono_size(raw: f64) -> Option<f32> {
    (raw.is_finite() && (6.0..=32.0).contains(&raw) && (raw - 11.5).abs() > 0.05)
        .then_some(raw as f32)
}

impl ShellCoordinator {
    /// Re-hydrate disk settings on explicit `Super+Ctrl+R` / `niridesk-ctl reload` (`!ephemeral`).
    pub(super) fn hydrate_theme_params(
        &mut self,
        params: ThemeUpdateParams,
        explicit_empty_reload: bool,
    ) -> (ThemeUpdateParams, DiskFontOverrides) {
        let mut fonts = DiskFontOverrides {
            icon_theme: self.model.theme.icon_theme_override.clone(),
            ui_font: None,
            mono_font: None,
            mono_size: None,
        };
        if !(explicit_empty_reload && !self.model.ephemeral) {
            return (params, fonts);
        }

        let app_cfg = AppearanceConfigFile::load_from(&AppearanceConfigFile::default_path());
        let lang_cfg = LanguageConfigFile::load_from(&LanguageConfigFile::default_path());
        let disk_state = load_user_desktop_state();

        let eff_tz = lang_cfg.effective_clock_timezone().map(str::to_string);
        self.model.snapshot.clock_sync_system_tz = eff_tz.is_none();
        self.model.snapshot.clock_timezone = eff_tz.clone();
        set_clock_timezone_override(eff_tz);

        self.model.night_light_enabled = disk_state.night_light.enabled;
        self.model.night_light_kelvin = u32::from(disk_state.night_light.kelvin.clamp(2500, 6500));
        self.model.user_state.night_light = disk_state.night_light;
        self.backend.send(BackendCommand::SetNightLight {
            enabled: self.model.night_light_enabled,
            kelvin: self.model.night_light_kelvin,
        });

        self.model.audio.overamp_enabled = app_cfg.audio_overamp;
        self.model.user_state.appearance.audio_overamp = app_cfg.audio_overamp;
        self.backend.send(BackendCommand::SetOveramp(app_cfg.audio_overamp));

        sync_appearance_fonts_from_disk(&mut self.model.user_state.appearance, &app_cfg);
        fonts.icon_theme = app_cfg.icon_theme.clone();
        fonts.ui_font = (!app_cfg.font.trim().is_empty() && app_cfg.font != "Noto Sans CJK SC")
            .then(|| app_cfg.font.clone());
        fonts.mono_font = (!app_cfg.mono_font.trim().is_empty()
            && app_cfg.mono_font != "JetBrainsMono Nerd Font")
            .then(|| app_cfg.mono_font.clone());
        fonts.mono_size = sanitize_mono_size(app_cfg.mono_size);

        let op_override = resolve_opacity_override(app_cfg.opacity as f32, app_cfg.custom_opacity);
        let appearance = &mut self.model.user_state.appearance;
        appearance.dynamic_seeds = app_cfg.dynamic_seeds.clone();
        appearance.optical_frost_ring = app_cfg.optical_frost_ring;
        appearance.hue_nudge_deg = app_cfg.hue_nudge_deg;
        appearance.chroma_scale = app_cfg.chroma_scale;
        appearance.stage_ui_residence = app_cfg.stage_ui_residence.clone();
        appearance.ui_gtk_renderer = app_cfg.ui_gtk_renderer.clone();
        self.residence_policy =
            StageUiResidencePolicy::from_slug(&app_cfg.stage_ui_residence).unwrap_or_default();

        let effective = ThemeUpdateParams {
            preset: find_preset(&app_cfg.preset).map(|p| p.id.to_string()),
            dark: Some(!app_cfg.color_mode.eq_ignore_ascii_case("light")),
            eye_care: EyeCareMode::from_slug(&app_cfg.eye_care).map(|e| e.as_str().to_string()),
            corner_profile: app_cfg
                .corner_profile
                .as_deref()
                .and_then(CornerProfile::from_slug)
                .map(|c| c.as_str().to_string()),
            rail_edge: Some(app_cfg.rail_edge),
            rail_style: Some(app_cfg.rail_style),
            rail_show_telemetry: Some(app_cfg.rail_show_telemetry),
            locale: UiLocale::try_from_code(&lang_cfg.ui_language),
            opacity_override: op_override,
            font_scale: (app_cfg.font_scale.is_finite()
                && (MIN_FONT_SCALE..=MAX_FONT_SCALE).contains(&app_cfg.font_scale))
                .then_some(app_cfg.font_scale),
            reduced_motion: Some(app_cfg.reduced_motion),
            clear_opacity_override: op_override.is_none(),
            dynamic_palette: Some(app_cfg.dynamic_palette_active),
            wallpaper_seed: app_cfg.wallpaper_seed.clone(),
            dynamic_variant: app_cfg.dynamic_variant.clone(),
            optical_frost_ring: app_cfg.optical_frost_ring,
            hue_nudge_deg: app_cfg.hue_nudge_deg,
            chroma_scale: app_cfg.chroma_scale,
        };
        (effective, fonts)
    }

    /// Validate and resolve target preset, dynamic seed/variant, geometry, locale, and theme pair.
    pub(super) fn resolve_theme_update(
        &self,
        params: ThemeUpdateParams,
        disk_fonts: DiskFontOverrides,
        explicit_empty_reload: bool,
    ) -> Result<ResolvedThemeUpdate, String> {
        let appearance = &self.model.user_state.appearance;
        let parsed_dynamic = params.preset.as_deref().and_then(parse_dynamic_preset_id);
        let target_dynamic = parsed_dynamic.is_some()
            || params
                .dynamic_palette
                .unwrap_or_else(|| params.preset.is_none() && appearance.dynamic_palette_active);

        let saved_preset = if find_preset(&appearance.preset).is_some() {
            appearance.preset.as_str()
        } else if !target_dynamic && find_preset(&self.model.snapshot.active_theme_preset).is_some() {
            self.model.snapshot.active_theme_preset.as_str()
        } else {
            default_preset().id
        };
        let fallback_id = if target_dynamic { saved_preset } else { params.preset.as_deref().unwrap_or(saved_preset) };
        let preset = find_preset(fallback_id)
            .ok_or_else(|| format!("unknown theme preset '{}'", sanitize_theme_err_token(fallback_id)))?;

        let target_variant = match params.dynamic_variant.as_deref() {
            Some(s) if !s.trim().is_empty() => DynamicVariant::from_slug(s)
                .ok_or_else(|| format!("unknown dynamic_variant '{}'", sanitize_theme_err_token(s)))?,
            _ => parsed_dynamic
                .map(|(v, _)| v)
                .or_else(|| appearance.dynamic_variant.as_deref().and_then(DynamicVariant::from_slug))
                .unwrap_or(DynamicVariant::TonalSpot),
        };
        let target_seed = match params.wallpaper_seed.as_deref() {
            Some(s) if !s.trim().is_empty() => Rgb::from_hex(s)
                .map_err(|_| format!("invalid wallpaper_seed hex '{}'", sanitize_theme_err_token(s)))?,
            _ => parsed_dynamic
                .map(|(_, c)| c)
                .or_else(|| appearance.wallpaper_seed.as_deref().and_then(|s| Rgb::from_hex(s).ok()))
                .or_else(|| appearance.dynamic_seeds.first().and_then(|s| Rgb::from_hex(s).ok()))
                .unwrap_or_else(|| Rgb::hex("#39c5bb")),
        };
        let stored_optical_frost = params.optical_frost_ring.or(appearance.optical_frost_ring);
        let effective_optical_frost = stored_optical_frost.unwrap_or(target_dynamic);
        let stored_hue_nudge = params
            .hue_nudge_deg
            .or(appearance.hue_nudge_deg)
            .filter(|v| v.is_finite())
            .map(|v| v.clamp(MIN_HUE_NUDGE_DEG as f32, MAX_HUE_NUDGE_DEG as f32));
        let stored_chroma_scale = params
            .chroma_scale
            .or(appearance.chroma_scale)
            .filter(|v| v.is_finite())
            .map(|v| v.clamp(MIN_CHROMA_SCALE as f32, MAX_CHROMA_SCALE as f32));

        let prev_dark = self.model.snapshot.dark_mode;
        let dark = params.dark.unwrap_or(prev_dark);
        let mode = if dark { ColorMode::Dark } else { ColorMode::Light };
        let target_eye_care = match params.eye_care.as_deref() {
            Some(s) if !s.trim().is_empty() => EyeCareMode::from_slug(s)
                .ok_or_else(|| format!("unknown eye_care mode '{}'", sanitize_theme_err_token(s)))?,
            _ => self.model.theme.eye_care,
        };
        let explicit_corner = match params.corner_profile.as_deref() {
            Some(s) if !s.trim().is_empty() => Some(CornerProfile::from_slug(s).ok_or_else(|| {
                format!("unknown corner_profile '{}'", sanitize_theme_err_token(s))
            })?),
            _ => None,
        };
        let target_reduced_motion = params.reduced_motion.unwrap_or(self.model.theme.reduced_motion);

        // Switching presets clears stale opacity overrides unless this request sets a valid new one.
        let preset_switching = !target_dynamic
            && params.preset.as_deref().is_some_and(|p| p != self.model.snapshot.active_theme_preset);
        let sanitized_req_opacity = sanitize_opacity_override(params.opacity_override);
        let target_opacity = if params.clear_opacity_override || (preset_switching && sanitized_req_opacity.is_none()) {
            None
        } else {
            sanitized_req_opacity.or_else(|| sanitize_opacity_override(self.model.theme.opacity_override))
        };
        let target_font_scale = sanitize_font_scale(params.font_scale, self.model.theme.font_scale);
        let target_edge = params.rail_edge.unwrap_or(self.model.snapshot.rail_edge);
        let target_rail_style = params.rail_style.unwrap_or(self.model.snapshot.rail_style);
        let target_rail_telemetry = params.rail_show_telemetry.unwrap_or(self.model.snapshot.rail_show_telemetry);
        let target_locale = params.locale.unwrap_or(self.model.snapshot.locale);
        let target_corner = explicit_corner.unwrap_or(if !preset_switching && !explicit_empty_reload {
            self.model.theme.corner_profile
        } else {
            preset.corner_profile
        });

        let (mut dark_theme, mut light_theme) = if target_dynamic {
            let req = DynamicThemeRequest {
                seed: target_seed, variant: target_variant, mode, eye_care: target_eye_care,
                corner_profile: target_corner, reduced_motion: target_reduced_motion,
                opacity_override: target_opacity, font_scale: Some(target_font_scale),
                optical_frost_ring: effective_optical_frost,
            };
            crate::state::resolve_dynamic_theme_pair_with_tuning(&req, stored_hue_nudge, stored_chroma_scale)
        } else {
            let mk = |m| preset
                .resolve_with_overrides(m, target_eye_care, target_reduced_motion, target_opacity, Some(target_font_scale))
                .with_corner_profile(target_corner)
                .with_optical_frost_ring(effective_optical_frost);
            (mk(ColorMode::Dark), mk(ColorMode::Light))
        };
        dark_theme = dark_theme.with_icon_theme(disk_fonts.icon_theme.clone());
        light_theme = light_theme.with_icon_theme(disk_fonts.icon_theme);
        let (ui_ov, mono_ov, sz_ov) = if explicit_empty_reload {
            (disk_fonts.ui_font, disk_fonts.mono_font, disk_fonts.mono_size)
        } else {
            resolve_font_overrides_from_appearance(appearance)
        };
        dark_theme = dark_theme.with_font_overrides(ui_ov.as_deref(), mono_ov.as_deref(), sz_ov);
        light_theme = light_theme.with_font_overrides(ui_ov.as_deref(), mono_ov.as_deref(), sz_ov);
        let resolved = if dark { dark_theme.clone() } else { light_theme.clone() };
        let theme_changed = resolved != self.model.theme;
        let edge_changed = target_edge != self.model.snapshot.rail_edge;
        let rail_style_changed = target_rail_style != self.model.snapshot.rail_style
            || target_rail_telemetry != self.model.snapshot.rail_show_telemetry;
        let locale_changed = target_locale != self.model.snapshot.locale;

        Ok(ResolvedThemeUpdate {
            explicit_empty_reload, preset_id: preset.id, preset_corner_profile: preset.corner_profile,
            dark_theme, light_theme, resolved, target_dynamic, target_seed, target_variant,
            stored_optical_frost, stored_hue_nudge, stored_chroma_scale, prev_dark, dark, mode,
            target_eye_care, preset_switching, clear_opacity_override: params.clear_opacity_override,
            target_opacity, target_edge, target_rail_style, target_rail_telemetry, target_locale,
            theme_changed, edge_changed, rail_style_changed, locale_changed,
        })
    }
}
