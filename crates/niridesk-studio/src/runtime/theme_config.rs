//! `ActiveThemeConfig`: visual, structural, font-override, and locale state with clamping
//! and `DaemonRequest::ReloadTheme` conversion.

use niridesk_design::{
    ColorMode, CornerProfile, DynamicThemeRequest, DynamicVariant, EyeCareMode, MAX_CHROMA_SCALE,
    MAX_FONT_SCALE, MAX_HUE_NUDGE_DEG, MAX_OPACITY_OVERRIDE, MIN_CHROMA_SCALE, MIN_FONT_SCALE,
    MIN_HUE_NUDGE_DEG, MIN_OPACITY_OVERRIDE, ResolvedTheme, Rgb, StageUiResidencePolicy,
    UiGtkRendererPreference, default_preset, find_preset, parse_dynamic_preset_id,
    resolve_dynamic_theme_pair, resolve_opacity_override, solve_dynamic_theme_tuned,
};
use niridesk_ipc::{DockEdge, RailStyle, UiLocale};
#[cfg(test)]
use niridesk_ipc::DaemonRequest;
use niridesk_sys::{AppearanceConfigFile, LanguageConfigFile, UserDesktopState};

/// Active visual, structural, and single-language locale state inside Studio.
#[derive(Debug, Clone)]
pub struct ActiveThemeConfig {
    pub preset_id: String,
    pub mode: ColorMode,
    pub eye_care: EyeCareMode,
    pub corner_override: Option<CornerProfile>,
    pub reduced_motion: bool,
    pub rail_edge: DockEdge,
    pub rail_style: RailStyle,
    pub rail_show_telemetry: bool,
    pub locale: UiLocale,
    pub opacity_override: Option<f32>,
    pub font_scale: f32,
    pub output_scale: f64,
    pub ui_font_override: Option<String>,
    pub mono_font_override: Option<String>,
    pub mono_size_override: Option<f32>,
    pub dynamic_palette_active: bool,
    pub wallpaper_seed: Option<String>,
    pub dynamic_variant: DynamicVariant,
    pub dynamic_seeds: Vec<String>,
    pub optical_frost_ring: Option<bool>,
    pub hue_nudge_deg: Option<f32>,
    pub chroma_scale: Option<f32>,
    pub stage_ui_residence: StageUiResidencePolicy,
    pub ui_gtk_renderer: UiGtkRendererPreference,
    pub resolved: ResolvedTheme,
}

impl ActiveThemeConfig {
    pub fn from_files(
        state: &UserDesktopState,
        app_file: &AppearanceConfigFile,
        lang_file: &LanguageConfigFile,
        scale: f64,
    ) -> Self {
        let preset = find_preset(&app_file.preset)
            .or_else(|| find_preset(&state.appearance.preset))
            .unwrap_or_else(default_preset);
        let mode = if app_file.color_mode.eq_ignore_ascii_case("light") {
            ColorMode::Light
        } else {
            ColorMode::Dark
        };
        let eye_care =
            EyeCareMode::from_slug(&app_file.eye_care).unwrap_or(EyeCareMode::Comfort);
        let corner_override = app_file
            .corner_profile
            .as_deref()
            .and_then(CornerProfile::from_slug);
        let reduced_motion = app_file.reduced_motion;
        // Honor explicit `custom_opacity` AND genuine non-default legacy `opacity` values while
        // ignoring historical `0.95` / `1.0` defaults so frosted presets stay translucent.
        let opacity_override =
            resolve_opacity_override(app_file.opacity as f32, app_file.custom_opacity);
        let font_scale = if app_file.font_scale.is_finite() {
            app_file.font_scale.clamp(MIN_FONT_SCALE, MAX_FONT_SCALE)
        } else {
            1.0
        };
        let locale = UiLocale::try_from_code(&lang_file.ui_language)
            .or_else(|| UiLocale::try_from_code(&state.language.ui_language))
            .unwrap_or_else(UiLocale::from_env);

        let parsed_dyn = parse_dynamic_preset_id(&app_file.preset);
        let dynamic_palette_active = app_file.dynamic_palette_active || parsed_dyn.is_some();
        let dynamic_variant = app_file
            .dynamic_variant
            .as_deref()
            .and_then(DynamicVariant::from_slug)
            .or_else(|| parsed_dyn.map(|(v, _)| v))
            .unwrap_or(DynamicVariant::TonalSpot);
        let wallpaper_seed = app_file
            .wallpaper_seed
            .as_deref()
            .and_then(|s| Rgb::from_hex(s).ok())
            .or_else(|| parsed_dyn.map(|(_, c)| c))
            .map(|c| c.to_hex());
        let dynamic_seeds = if !app_file.dynamic_seeds.is_empty() {
            app_file.dynamic_seeds.clone()
        } else {
            state.appearance.dynamic_seeds.clone()
        };
        let optical_frost_ring = app_file.optical_frost_ring;
        let hue_nudge_deg = app_file
            .hue_nudge_deg
            .or(state.appearance.hue_nudge_deg)
            .filter(|v| v.is_finite())
            .map(|v| v.clamp(MIN_HUE_NUDGE_DEG as f32, MAX_HUE_NUDGE_DEG as f32));
        let chroma_scale = app_file
            .chroma_scale
            .or(state.appearance.chroma_scale)
            .filter(|v| v.is_finite())
            .map(|v| v.clamp(MIN_CHROMA_SCALE as f32, MAX_CHROMA_SCALE as f32));

        let ui_font = app_file.font.trim();
        let ui_font_ov =
            (!ui_font.is_empty() && ui_font != "Noto Sans CJK SC").then(|| ui_font.to_string());
        let mono_font = app_file.mono_font.trim();
        let mono_font_ov = (!mono_font.is_empty() && mono_font != "JetBrainsMono Nerd Font")
            .then(|| mono_font.to_string());
        let mono_sz_ov = ((app_file.mono_size - 11.5).abs() > 0.05
            && app_file.mono_size.is_finite()
            && (6.0..=48.0).contains(&app_file.mono_size))
        .then_some(app_file.mono_size as f32);

        let mut cfg = Self {
            preset_id: preset.id.to_string(),
            mode,
            eye_care,
            corner_override,
            reduced_motion,
            rail_edge: app_file.rail_edge,
            rail_style: app_file.rail_style,
            rail_show_telemetry: app_file.rail_show_telemetry,
            locale,
            opacity_override,
            font_scale,
            output_scale: if scale.is_finite() && (0.5..=4.0).contains(&scale) {
                scale
            } else {
                1.25
            },
            ui_font_override: ui_font_ov,
            mono_font_override: mono_font_ov,
            mono_size_override: mono_sz_ov,
            dynamic_palette_active,
            wallpaper_seed,
            dynamic_variant,
            dynamic_seeds,
            optical_frost_ring,
            hue_nudge_deg,
            chroma_scale,
            stage_ui_residence: StageUiResidencePolicy::from_slug(&app_file.stage_ui_residence)
                .unwrap_or_default(),
            ui_gtk_renderer: UiGtkRendererPreference::from_slug(&app_file.ui_gtk_renderer)
                .unwrap_or_default(),
            resolved: preset
                .resolve(mode, eye_care, reduced_motion)
                .with_icon_theme(app_file.icon_theme.clone()),
        };
        cfg.recompute();
        cfg
    }

    /// Update stored UI font override and recompute `self.resolved` (so clearing to `None`
    /// or the default family restores the active preset's font defaults immediately).
    pub fn set_ui_font_override(&mut self, family: Option<String>) {
        self.ui_font_override = family.and_then(|s| {
            let trimmed = s.trim();
            (!trimmed.is_empty() && trimmed != "Noto Sans CJK SC").then(|| trimmed.to_string())
        });
        self.recompute();
    }

    /// Update stored monospace font/size override and recompute `self.resolved` (so clearing
    /// to `None` or preset defaults restores the active preset's mono family/size immediately).
    pub fn set_mono_font_override(&mut self, family: Option<String>, size_pt: Option<f32>) {
        self.mono_font_override = family.and_then(|s| {
            let trimmed = s.trim();
            (!trimmed.is_empty() && trimmed != "JetBrainsMono Nerd Font")
                .then(|| trimmed.to_string())
        });
        self.mono_size_override = size_pt
            .filter(|v| v.is_finite() && (6.0..=48.0).contains(v) && (*v - 11.5).abs() > 0.05);
        self.recompute();
    }

    /// Return whether Optical Neutral Frost Ring is effectively active (defaults ON in dynamic
    /// mode, OFF in static preset mode unless explicitly toggled by the user).
    pub fn effective_optical_frost_ring(&self) -> bool {
        self.optical_frost_ring
            .unwrap_or(self.dynamic_palette_active)
    }

    /// Return the active dynamic seed color (`wallpaper_seed` -> first extracted seed -> default).
    pub fn effective_seed_rgb(&self) -> Rgb {
        self.wallpaper_seed
            .as_deref()
            .and_then(|s| Rgb::from_hex(s).ok())
            .or_else(|| {
                self.dynamic_seeds
                    .first()
                    .and_then(|s| Rgb::from_hex(s).ok())
            })
            .unwrap_or_else(|| Rgb::hex("#39c5bb"))
    }

    /// Compute both `(dark_theme, light_theme)` so cross-app writes never fall back to a default preset.
    pub fn resolve_theme_pair(&self) -> (ResolvedTheme, ResolvedTheme) {
        let preset = find_preset(&self.preset_id).unwrap_or_else(default_preset);
        let clamped_opacity = self
            .opacity_override
            .filter(|v| v.is_finite())
            .map(|v| v.clamp(MIN_OPACITY_OVERRIDE, MAX_OPACITY_OVERRIDE));
        let clamped_scale = if self.font_scale.is_finite() {
            self.font_scale.clamp(MIN_FONT_SCALE, MAX_FONT_SCALE)
        } else {
            1.0
        };
        let eff_frost = self.effective_optical_frost_ring();
        let prev_icon = self.resolved.icon_theme_override.clone();

        let (mut dark_theme, mut light_theme) = if self.dynamic_palette_active {
            let nudge = self
                .hue_nudge_deg
                .filter(|v| v.is_finite())
                .map_or(0.0, |v| f64::from(v).clamp(MIN_HUE_NUDGE_DEG, MAX_HUE_NUDGE_DEG));
            let c_scale = self
                .chroma_scale
                .filter(|v| v.is_finite())
                .map_or(1.0, |v| f64::from(v).clamp(MIN_CHROMA_SCALE, MAX_CHROMA_SCALE));
            if nudge.abs() < 1e-6 && (c_scale - 1.0).abs() < 1e-6 {
                resolve_dynamic_theme_pair(&DynamicThemeRequest {
                    seed: self.effective_seed_rgb(),
                    variant: self.dynamic_variant,
                    mode: self.mode,
                    eye_care: self.eye_care,
                    corner_profile: self.corner_override.unwrap_or(preset.corner_profile),
                    reduced_motion: self.reduced_motion,
                    opacity_override: clamped_opacity,
                    font_scale: Some(clamped_scale),
                    optical_frost_ring: eff_frost,
                })
            } else {
                let corner = self.corner_override.unwrap_or(preset.corner_profile);
                let apply_meta = |mut t: ResolvedTheme| -> ResolvedTheme {
                    t.eye_care = self.eye_care;
                    t.reduced_motion = self.reduced_motion;
                    t.opacity_override = clamped_opacity;
                    t.font_scale = clamped_scale;
                    t.base_size_px =
                        ((preset.typography.base_size_px * clamped_scale) * 10.0).round() / 10.0;
                    t.mono_size_pt =
                        ((preset.typography.mono_size_pt * clamped_scale) * 10.0).round() / 10.0;
                    t
                };
                (
                    apply_meta(solve_dynamic_theme_tuned(
                        self.effective_seed_rgb(),
                        self.dynamic_variant,
                        ColorMode::Dark,
                        self.eye_care,
                        corner,
                        nudge,
                        c_scale,
                        eff_frost,
                    )),
                    apply_meta(solve_dynamic_theme_tuned(
                        self.effective_seed_rgb(),
                        self.dynamic_variant,
                        ColorMode::Light,
                        self.eye_care,
                        corner,
                        nudge,
                        c_scale,
                        eff_frost,
                    )),
                )
            }
        } else {
            let mut dt = preset
                .resolve_with_overrides(
                    ColorMode::Dark,
                    self.eye_care,
                    self.reduced_motion,
                    clamped_opacity,
                    Some(clamped_scale),
                )
                .with_optical_frost_ring(eff_frost);
            let mut lt = preset
                .resolve_with_overrides(
                    ColorMode::Light,
                    self.eye_care,
                    self.reduced_motion,
                    clamped_opacity,
                    Some(clamped_scale),
                )
                .with_optical_frost_ring(eff_frost);
            if let Some(override_profile) = self.corner_override {
                dt = dt.with_corner_profile(override_profile);
                lt = lt.with_corner_profile(override_profile);
            }
            (dt, lt)
        };

        dark_theme = dark_theme
            .with_icon_theme(prev_icon.clone())
            .with_font_overrides(
                self.ui_font_override.as_deref(),
                self.mono_font_override.as_deref(),
                self.mono_size_override,
            );
        light_theme = light_theme.with_icon_theme(prev_icon).with_font_overrides(
            self.ui_font_override.as_deref(),
            self.mono_font_override.as_deref(),
            self.mono_size_override,
        );
        (dark_theme, light_theme)
    }

    pub fn recompute(&mut self) {
        let preset = find_preset(&self.preset_id).unwrap_or_else(default_preset);
        self.opacity_override = self
            .opacity_override
            .filter(|v| v.is_finite())
            .map(|v| v.clamp(MIN_OPACITY_OVERRIDE, MAX_OPACITY_OVERRIDE));
        self.font_scale = if self.font_scale.is_finite() {
            self.font_scale.clamp(MIN_FONT_SCALE, MAX_FONT_SCALE)
        } else {
            1.0
        };
        self.preset_id = preset.id.to_string();
        let (dark_theme, light_theme) = self.resolve_theme_pair();
        self.resolved = if self.mode.is_dark() {
            dark_theme
        } else {
            light_theme
        };
    }

    #[cfg(test)]
    pub fn build_reload_theme_request(&self) -> DaemonRequest {
        DaemonRequest::ReloadTheme {
            preset: Some(self.preset_id.clone()),
            dark: Some(self.mode.is_dark()),
            eye_care: Some(self.eye_care.as_str().to_string()),
            corner_profile: Some(self.resolved.corner_profile.as_str().to_string()),
            rail_edge: Some(self.rail_edge),
            // A theme-only update must never reapply an old language
            // after a CLI edit. Language changes have a dedicated reload.
            locale: None,
            opacity_override: self.opacity_override,
            font_scale: Some(self.font_scale),
            reduced_motion: Some(self.reduced_motion),
            clear_opacity_override: self.opacity_override.is_none(),
            dynamic_palette: Some(self.dynamic_palette_active),
            wallpaper_seed: self.dynamic_palette_active.then(|| self.effective_seed_rgb().to_hex()),
            dynamic_variant: Some(self.dynamic_variant.as_str().to_string()),
            optical_frost_ring: self.optical_frost_ring,
            hue_nudge_deg: self
                .hue_nudge_deg
                .filter(|v| v.is_finite())
                .map(|v| v.clamp(MIN_HUE_NUDGE_DEG as f32, MAX_HUE_NUDGE_DEG as f32)),
            chroma_scale: self
                .chroma_scale
                .filter(|v| v.is_finite())
                .map(|v| v.clamp(MIN_CHROMA_SCALE as f32, MAX_CHROMA_SCALE as f32)),
        }
    }
}
