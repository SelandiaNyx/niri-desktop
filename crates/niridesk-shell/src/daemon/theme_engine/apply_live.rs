//! Atomic live theme, geometry, locale, and full desktop hot-reload application on
//! `ShellCoordinator`.
//!
//! - **What this file owns**: `ShellCoordinator::{apply_theme_live, apply_theme_and_settings_live}`.
//! - **Does NOT own**: Low-level CSS LRU provider compilation (`housekeeping`), Day/Night solar
//!   timer ticks (`solar_scheduler`), or deferred housekeeping timers (`housekeeping`).
//! - **Safety invariant**: When `model.ephemeral` is `true`, host `~/.config/niridesk/` files
//!   are never mutated; pure theme bursts defer display-wide CSS swaps onto `housekeeping`.

use std::time::Instant;

use niridesk_design::{
    ColorMode, CornerProfile, DynamicThemeRequest, DynamicVariant, EyeCareMode, Rgb,
    default_preset, find_preset, parse_dynamic_preset_id, resolve_opacity_override, tr,
};
use niridesk_ipc::{DaemonEvent, OsdPayload, UiLocale};
use niridesk_sys::{AppearanceConfigFile, LanguageConfigFile, load_user_desktop_state};

use super::super::ShellCoordinator;
use super::solar_scheduler::{
    notify_manual_polarity_change, sync_day_night_scheduler_from_disk_deferred,
};
use super::types::{
    ThemeUpdateParams, resolve_font_overrides_from_appearance, sync_appearance_fonts_from_disk,
};
use crate::state::{BackendCommand, set_clock_timezone_override};

impl ShellCoordinator {
    /// Convenience wrapper for simple `(preset, dark)` hot-swaps.
    pub fn apply_theme_live(
        &mut self,
        preset_id: Option<&str>,
        dark_opt: Option<bool>,
    ) -> Result<(), String> {
        self.apply_theme_and_settings_live(ThemeUpdateParams {
            preset: preset_id.map(str::to_string),
            dark: dark_opt,
            ..ThemeUpdateParams::default()
        })
    }

    /// Apply live theme, `CornerProfile`, `EyeCareMode`, `DockEdge`, `RailStyle`, `UiLocale`,
    /// `opacity_override`, `font_scale`, and `reduced_motion` updates atomically across GTK4 CSS,
    /// Layer-Shell anchors, and state files.
    ///
    /// When `params.is_explicit_empty_reload()` is `true` (triggered by `Super+Ctrl+R` /
    /// `niridesk-ctl reload` / Omni-Ray "Reload Theme"), performs a **full desktop hot-reload**:
    /// re-reads `appearance.json`, `language.json`, `night-light.json`, and notification rules
    /// from disk, forces fresh GTK4 CSS provider recompilation + display cascade, refreshes all
    /// surfaces & compositor blur, re-syncs cross-app themes + Niri config + wallpaper + idle
    /// timers + performance policy + `.desktop` apps, and shows Micro-OSD confirmation.
    pub fn apply_theme_and_settings_live(
        &mut self,
        params: ThemeUpdateParams,
    ) -> Result<(), String> {
        let explicit_empty_reload = params.is_explicit_empty_reload();

        // Full disk re-hydration on `Super+Ctrl+R` / `niridesk-ctl reload` (`!ephemeral`).
        let mut disk_icon_theme: Option<String> = self.model.theme.icon_theme_override.clone();
        let mut disk_ui_font: Option<String> = None;
        let mut disk_mono_font: Option<String> = None;
        let mut disk_mono_size: Option<f32> = None;

        let effective_params = if explicit_empty_reload && !self.model.ephemeral {
            let app_cfg = AppearanceConfigFile::load_from(&AppearanceConfigFile::default_path());
            let lang_cfg = LanguageConfigFile::load_from(&LanguageConfigFile::default_path());
            let disk_state = load_user_desktop_state();

            let eff_tz = lang_cfg.effective_clock_timezone().map(str::to_string);
            let sync_tz = eff_tz.is_none();
            set_clock_timezone_override(eff_tz.clone());
            self.model.snapshot.clock_sync_system_tz = sync_tz;
            self.model.snapshot.clock_timezone = eff_tz;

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
            disk_icon_theme = app_cfg.icon_theme.clone();
            disk_ui_font = (!app_cfg.font.trim().is_empty() && app_cfg.font != "Noto Sans CJK SC")
                .then(|| app_cfg.font.clone());
            disk_mono_font = (!app_cfg.mono_font.trim().is_empty()
                && app_cfg.mono_font != "JetBrainsMono Nerd Font")
                .then(|| app_cfg.mono_font.clone());
            disk_mono_size = ((app_cfg.mono_size - 11.5).abs() > 0.05).then_some(app_cfg.mono_size as f32);

            let op_override =
                resolve_opacity_override(app_cfg.opacity as f32, app_cfg.custom_opacity);
            let disk_locale = UiLocale::try_from_code(&lang_cfg.ui_language);

            self.model.user_state.appearance.dynamic_seeds = app_cfg.dynamic_seeds.clone();
            self.model.user_state.appearance.optical_frost_ring = app_cfg.optical_frost_ring;
            self.model.user_state.appearance.hue_nudge_deg = app_cfg.hue_nudge_deg;
            self.model.user_state.appearance.chroma_scale = app_cfg.chroma_scale;
            self.model.user_state.appearance.stage_ui_residence = app_cfg.stage_ui_residence.clone();
            self.model.user_state.appearance.ui_gtk_renderer = app_cfg.ui_gtk_renderer.clone();
            self.residence_policy = niridesk_design::StageUiResidencePolicy::from_slug(
                &app_cfg.stage_ui_residence,
            )
            .unwrap_or_default();

            ThemeUpdateParams {
                preset: find_preset(&app_cfg.preset).map(|p| p.id.to_string()),
                dark: Some(!app_cfg.color_mode.eq_ignore_ascii_case("light")),
                eye_care: EyeCareMode::from_slug(&app_cfg.eye_care)
                    .map(|e| e.as_str().to_string()),
                corner_profile: app_cfg
                    .corner_profile
                    .as_deref()
                    .and_then(CornerProfile::from_slug)
                    .map(|c| c.as_str().to_string()),
                rail_edge: Some(app_cfg.rail_edge),
                rail_style: Some(app_cfg.rail_style),
                rail_show_telemetry: Some(app_cfg.rail_show_telemetry),
                locale: disk_locale,
                opacity_override: op_override,
                font_scale: (app_cfg.font_scale.is_finite()
                    && (0.85..=1.35).contains(&app_cfg.font_scale))
                    .then_some(app_cfg.font_scale),
                reduced_motion: Some(app_cfg.reduced_motion),
                clear_opacity_override: op_override.is_none(),
                dynamic_palette: Some(app_cfg.dynamic_palette_active),
                wallpaper_seed: app_cfg.wallpaper_seed.clone(),
                dynamic_variant: app_cfg.dynamic_variant.clone(),
                optical_frost_ring: app_cfg.optical_frost_ring,
                hue_nudge_deg: app_cfg.hue_nudge_deg,
                chroma_scale: app_cfg.chroma_scale,
            }
        } else {
            params
        };

        let parsed_dynamic_preset = effective_params
            .preset
            .as_deref()
            .and_then(parse_dynamic_preset_id);
        let target_dynamic = if parsed_dynamic_preset.is_some() {
            true
        } else if let Some(explicit_dyn) = effective_params.dynamic_palette {
            explicit_dyn
        } else if effective_params.preset.is_some() {
            false
        } else {
            self.model.user_state.appearance.dynamic_palette_active
        };

        let static_fallback_id = if !target_dynamic {
            effective_params
                .preset
                .as_deref()
                .unwrap_or_else(|| {
                    if find_preset(&self.model.user_state.appearance.preset).is_some() {
                        &self.model.user_state.appearance.preset
                    } else if find_preset(&self.model.snapshot.active_theme_preset).is_some() {
                        &self.model.snapshot.active_theme_preset
                    } else {
                        default_preset().id
                    }
                })
        } else if find_preset(&self.model.user_state.appearance.preset).is_some() {
            &self.model.user_state.appearance.preset
        } else {
            default_preset().id
        };
        let Some(preset) = find_preset(static_fallback_id) else {
            return Err(format!("unknown theme preset '{static_fallback_id}'"));
        };

        let target_variant = match effective_params.dynamic_variant.as_deref() {
            Some(s) if !s.trim().is_empty() => DynamicVariant::from_slug(s)
                .ok_or_else(|| format!("unknown dynamic_variant '{s}'"))?,
            _ => parsed_dynamic_preset
                .map(|(v, _)| v)
                .or_else(|| {
                    self.model
                        .user_state
                        .appearance
                        .dynamic_variant
                        .as_deref()
                        .and_then(DynamicVariant::from_slug)
                })
                .unwrap_or(DynamicVariant::TonalSpot),
        };
        let target_seed = match effective_params.wallpaper_seed.as_deref() {
            Some(s) if !s.trim().is_empty() => Rgb::from_hex(s)
                .map_err(|_| format!("invalid wallpaper_seed hex '{s}'"))?,
            _ => parsed_dynamic_preset
                .map(|(_, c)| c)
                .or_else(|| {
                    self.model
                        .user_state
                        .appearance
                        .wallpaper_seed
                        .as_deref()
                        .and_then(|s| Rgb::from_hex(s).ok())
                })
                .or_else(|| {
                    self.model
                        .user_state
                        .appearance
                        .dynamic_seeds
                        .first()
                        .and_then(|s| Rgb::from_hex(s).ok())
                })
                .unwrap_or_else(|| Rgb::hex("#39c5bb")),
        };
        let stored_optical_frost = if effective_params.optical_frost_ring.is_some() {
            effective_params.optical_frost_ring
        } else {
            self.model.user_state.appearance.optical_frost_ring
        };
        let effective_optical_frost = stored_optical_frost.unwrap_or(target_dynamic);
        let stored_hue_nudge = effective_params
            .hue_nudge_deg
            .or(self.model.user_state.appearance.hue_nudge_deg)
            .filter(|v| v.is_finite())
            .map(|v| {
                v.clamp(
                    niridesk_design::MIN_HUE_NUDGE_DEG as f32,
                    niridesk_design::MAX_HUE_NUDGE_DEG as f32,
                )
            });
        let stored_chroma_scale = effective_params
            .chroma_scale
            .or(self.model.user_state.appearance.chroma_scale)
            .filter(|v| v.is_finite())
            .map(|v| {
                v.clamp(
                    niridesk_design::MIN_CHROMA_SCALE as f32,
                    niridesk_design::MAX_CHROMA_SCALE as f32,
                )
            });

        let prev_dark = self.model.snapshot.dark_mode;
        let dark = effective_params.dark.unwrap_or(prev_dark);
        let mode = if dark {
            ColorMode::Dark
        } else {
            ColorMode::Light
        };

        let target_eye_care = match effective_params.eye_care.as_deref() {
            Some(s) if !s.trim().is_empty() => EyeCareMode::from_slug(s)
                .ok_or_else(|| format!("unknown eye_care mode '{s}'"))?,
            _ => self.model.theme.eye_care,
        };

        let explicit_corner = match effective_params.corner_profile.as_deref() {
            Some(s) if !s.trim().is_empty() => Some(
                CornerProfile::from_slug(s)
                    .ok_or_else(|| format!("unknown corner_profile '{s}'"))?,
            ),
            _ => None,
        };

        let target_reduced_motion = effective_params
            .reduced_motion
            .unwrap_or(self.model.theme.reduced_motion);

        // Switching to a different preset clears a stale opacity override unless this request
        // explicitly sets a new `opacity_override`, preserving each preset's calibrated glass tier.
        let preset_switching = !target_dynamic
            && effective_params
                .preset
                .as_deref()
                .is_some_and(|p| p != self.model.snapshot.active_theme_preset);
        let target_opacity = if effective_params.clear_opacity_override {
            None
        } else if effective_params.opacity_override.is_some() {
            effective_params.opacity_override
        } else if preset_switching {
            None
        } else {
            self.model.theme.opacity_override
        };
        let target_font_scale = effective_params
            .font_scale
            .unwrap_or(self.model.theme.font_scale);
        let target_edge = effective_params
            .rail_edge
            .unwrap_or(self.model.snapshot.rail_edge);
        let target_rail_style = effective_params
            .rail_style
            .unwrap_or(self.model.snapshot.rail_style);
        let target_rail_telemetry = effective_params
            .rail_show_telemetry
            .unwrap_or(self.model.snapshot.rail_show_telemetry);
        let target_locale = effective_params
            .locale
            .unwrap_or(self.model.snapshot.locale);

        let target_corner = if let Some(cp) = explicit_corner {
            cp
        } else if !preset_switching && !explicit_empty_reload {
            self.model.theme.corner_profile
        } else {
            preset.corner_profile
        };

        let (mut dark_theme, mut light_theme) = if target_dynamic {
            crate::state::resolve_dynamic_theme_pair_with_tuning(
                &DynamicThemeRequest {
                    seed: target_seed,
                    variant: target_variant,
                    mode,
                    eye_care: target_eye_care,
                    corner_profile: target_corner,
                    reduced_motion: target_reduced_motion,
                    opacity_override: target_opacity,
                    font_scale: Some(target_font_scale),
                    optical_frost_ring: effective_optical_frost,
                },
                stored_hue_nudge,
                stored_chroma_scale,
            )
        } else {
            let dt = preset
                .resolve_with_overrides(
                    ColorMode::Dark,
                    target_eye_care,
                    target_reduced_motion,
                    target_opacity,
                    Some(target_font_scale),
                )
                .with_corner_profile(target_corner)
                .with_optical_frost_ring(effective_optical_frost);
            let lt = preset
                .resolve_with_overrides(
                    ColorMode::Light,
                    target_eye_care,
                    target_reduced_motion,
                    target_opacity,
                    Some(target_font_scale),
                )
                .with_corner_profile(target_corner)
                .with_optical_frost_ring(effective_optical_frost);
            (dt, lt)
        };
        dark_theme = dark_theme.with_icon_theme(disk_icon_theme.clone());
        light_theme = light_theme.with_icon_theme(disk_icon_theme);
        if explicit_empty_reload {
            dark_theme = dark_theme.with_font_overrides(
                disk_ui_font.as_deref(),
                disk_mono_font.as_deref(),
                disk_mono_size,
            );
            light_theme = light_theme.with_font_overrides(
                disk_ui_font.as_deref(),
                disk_mono_font.as_deref(),
                disk_mono_size,
            );
        } else {
            let (ui_override, mono_override, mono_size_override) =
                resolve_font_overrides_from_appearance(&self.model.user_state.appearance);
            dark_theme = dark_theme.with_font_overrides(ui_override, mono_override, mono_size_override);
            light_theme = light_theme.with_font_overrides(ui_override, mono_override, mono_size_override);
        }
        let resolved = if dark {
            dark_theme.clone()
        } else {
            light_theme.clone()
        };

        let theme_changed = resolved != self.model.theme;
        let edge_changed = target_edge != self.model.snapshot.rail_edge;
        let rail_style_changed = target_rail_style != self.model.snapshot.rail_style
            || target_rail_telemetry != self.model.snapshot.rail_show_telemetry;
        let locale_changed = target_locale != self.model.snapshot.locale;

        // Also reload notification rules whenever Studio or hot-reload triggers a settings reload
        if !self.model.ephemeral {
            self.model.reload_notification_rules();
            if explicit_empty_reload {
                sync_day_night_scheduler_from_disk_deferred(dark);
            }
        }

        if !explicit_empty_reload
            && !theme_changed
            && !edge_changed
            && !rail_style_changed
            && !locale_changed
        {
            let _ = self.event_tx.send(DaemonEvent::ThemeReloaded {
                preset: self.model.snapshot.active_theme_preset.clone(),
                dark,
            });
            return Ok(());
        }

        if theme_changed || explicit_empty_reload {
            self.compile_or_fetch_css_provider(&resolved, explicit_empty_reload, dark, target_eye_care);

            self.model.theme = resolved.clone();
            self.toast.set_reduced_motion(resolved.reduced_motion);
            self.osd.set_reduced_motion(resolved.reduced_motion);
            self.model.snapshot.active_theme_preset = resolved.preset_id.clone();
            self.model.snapshot.dark_mode = dark;
            if !self.model.ephemeral && !explicit_empty_reload && prev_dark != dark {
                notify_manual_polarity_change(dark);
            }
            self.model.user_state.appearance.preset = preset.id.to_string();
            self.model.user_state.appearance.dynamic_palette_active = target_dynamic;
            self.model.user_state.appearance.wallpaper_colors = target_dynamic;
            self.model.user_state.appearance.wallpaper_seed = Some(target_seed.to_hex());
            self.model.user_state.appearance.dynamic_variant = Some(target_variant.as_str().to_string());
            self.model.user_state.appearance.optical_frost_ring = stored_optical_frost;
            self.model.user_state.appearance.hue_nudge_deg = stored_hue_nudge;
            self.model.user_state.appearance.chroma_scale = stored_chroma_scale;
            self.model.user_state.appearance.color_mode = mode.as_str().to_string();
            self.model.user_state.appearance.eye_care = target_eye_care.as_str().to_string();
            self.model.user_state.appearance.reduced_motion = resolved.reduced_motion;
            self.model.user_state.appearance.font_scale = resolved.font_scale;
            self.model.user_state.appearance.corner_profile =
                (resolved.corner_profile != preset.corner_profile)
                    .then(|| resolved.corner_profile.as_str().to_string());
            self.model.user_state.appearance.icon_theme = resolved.icon_theme_override.clone();
            if let Some(op) = target_opacity {
                self.model.user_state.appearance.opacity = f64::from(op);
                self.model.user_state.appearance.custom_opacity = Some(true);
            } else if effective_params.clear_opacity_override || preset_switching {
                self.model.user_state.appearance.opacity = 0.95;
                self.model.user_state.appearance.custom_opacity = Some(false);
            }
        }

        if edge_changed {
            self.model.snapshot.rail_edge = target_edge;
            self.model.user_state.appearance.rail_edge = target_edge;
        }
        if rail_style_changed {
            self.model.snapshot.rail_style = target_rail_style;
            self.model.snapshot.rail_show_telemetry = target_rail_telemetry;
            self.model.user_state.appearance.rail_style = target_rail_style;
            self.model.user_state.appearance.rail_show_telemetry = target_rail_telemetry;
        }

        if locale_changed {
            self.model.snapshot.locale = target_locale;
            self.model.user_state.language.ui_language = target_locale.as_code().to_string();
            self.model.omni_data_gen = self.model.omni_data_gen.wrapping_add(1);
        }

        // Defer display-wide `GtkCssProvider` cascade onto the `24ms` coalesced housekeeping
        // timer when only theme/preset changed (explicit full reloads and edge/style/locale
        // transitions apply immediately), keeping single-click updates within one VSync window
        // while preventing multi-preset storms from stalling synchronous RPCs.
        let in_theme_burst = theme_changed
            && !explicit_empty_reload
            && !edge_changed
            && !rail_style_changed
            && !locale_changed;
        if (theme_changed || explicit_empty_reload) && !in_theme_burst {
            self.flush_display_css_provider();
        }
        if theme_changed || explicit_empty_reload {
            crate::wayland_bridge::cancel_pending_gl_dmabuf_reclaim();
            self.last_theme_css_swap = Some(Instant::now());
        } else if (edge_changed || rail_style_changed || locale_changed)
            && crate::wayland_bridge::window_uses_gl_renderer(&self.rail.window)
        {
            crate::wayland_bridge::schedule_gl_dmabuf_reclaim();
        }

        if explicit_empty_reload
            || edge_changed
            || rail_style_changed
            || locale_changed
            || !in_theme_burst
        {
            // Reflow Spatial Rail (`debounce = false` when edge, rail style, or full reload runs!)
            let rebuilt_strips = self.rail.apply_geometry_and_edge(
                &self.model,
                !(explicit_empty_reload || edge_changed || rail_style_changed),
            );
            if self.is_quick_deck_open() {
                self.quick_deck.update_anchor(&self.model);
                self.quick_deck_anchor_dirty = false;
            } else if edge_changed {
                self.quick_deck_anchor_dirty = true;
            }
            if self.is_dynamic_island_open() {
                self.dynamic_island.update_anchor(&self.model);
                self.dynamic_island_anchor_dirty = false;
            } else if edge_changed {
                self.dynamic_island_anchor_dirty = true;
            }
            if self.is_notif_drawer_open() {
                self.notif_drawer.update_anchor(&self.model);
                self.notif_anchor_dirty = false;
            } else if edge_changed {
                self.notif_anchor_dirty = true;
            }
            if self.is_ai_drawer_open() {
                self.ai_drawer.update_anchor(&self.model);
                self.ai_anchor_dirty = false;
            } else if edge_changed {
                self.ai_anchor_dirty = true;
            }

            if explicit_empty_reload {
                self.refresh_all_surfaces();
                self.rail.sync_dynamic_offsets();
                self.rail.queue_draw_all();
            } else if locale_changed {
                self.sync_visible_on_locale_change();
            } else if theme_changed || edge_changed || rail_style_changed {
                if rebuilt_strips {
                    self.rail.sync_non_strip_from_model(&self.model);
                } else {
                    self.rail.sync_from_model(&self.model);
                }
                if self.is_quick_deck_open() {
                    self.quick_deck.sync_theme_only(&self.model);
                }
            }
        }

        if (theme_changed || explicit_empty_reload) && self.wallpaper.is_using_procedural() {
            self.procedural_wallpaper_dirty = true;
            if explicit_empty_reload {
                let theme_clone = self.model.theme.clone();
                self.wallpaper.apply_wallpaper(None, &theme_clone, false);
                self.procedural_wallpaper_dirty = false;
            }
        }
        if !in_theme_burst {
            self.sync_compositor_blur_all();
        }

        // Persist `appearance.json` and `language.json` in non-ephemeral sessions (skip writing
        // back on `explicit_empty_reload` since we just hydrated from disk).
        if !self.model.ephemeral {
            if !explicit_empty_reload && (theme_changed || edge_changed || rail_style_changed) {
                let app_path = AppearanceConfigFile::default_path();
                let mut app_cfg = AppearanceConfigFile::load_from(&app_path);
                app_cfg.preset = preset.id.to_string();
                app_cfg.dynamic_palette_active = target_dynamic;
                app_cfg.wallpaper_colors = target_dynamic;
                app_cfg.wallpaper_seed = Some(target_seed.to_hex());
                app_cfg.dynamic_variant = Some(target_variant.as_str().to_string());
                app_cfg.optical_frost_ring = stored_optical_frost;
                app_cfg.hue_nudge_deg = stored_hue_nudge;
                app_cfg.chroma_scale = stored_chroma_scale;
                app_cfg.color_mode = self.model.theme.mode.as_str().to_string();
                app_cfg.eye_care = self.model.theme.eye_care.as_str().to_string();
                // Only pin `corner_profile` when it diverges from the active preset's native
                // default so factory defaults & preset switches never stick as manual overrides.
                app_cfg.corner_profile = (resolved.corner_profile != preset.corner_profile)
                    .then(|| resolved.corner_profile.as_str().to_string());
                app_cfg.reduced_motion = self.model.theme.reduced_motion;
                if let Some(op) = target_opacity {
                    app_cfg.opacity = f64::from(op);
                    app_cfg.custom_opacity = Some(true);
                } else if effective_params.clear_opacity_override || preset_switching {
                    app_cfg.opacity = 0.95;
                    app_cfg.custom_opacity = Some(false);
                }
                app_cfg.font_scale = self.model.theme.font_scale;
                app_cfg.rail_edge = self.model.snapshot.rail_edge;
                app_cfg.rail_style = self.model.snapshot.rail_style;
                app_cfg.rail_show_telemetry = self.model.snapshot.rail_show_telemetry;
                let _ = app_cfg.save_to(&app_path);
            }
            if !explicit_empty_reload && locale_changed {
                let lang_path = LanguageConfigFile::default_path();
                let mut lang_cfg = LanguageConfigFile::load_from(&lang_path);
                lang_cfg.ui_language = target_locale.as_code().to_string();
                let _ = lang_cfg.save_to(&lang_path);
            }
            if theme_changed || explicit_empty_reload {
                self.backend.send(BackendCommand::WriteCrossAppThemePair {
                    dark: Box::new(dark_theme),
                    light: Box::new(light_theme),
                    active_is_dark: dark,
                });
                self.backend.send(BackendCommand::StageSyncTheme(Box::new(
                    niridesk_ipc::stage::StageRequest::SetTheme {
                        preset_id: resolved.preset_id.clone(),
                        dark,
                        eye_care: Some(resolved.eye_care.as_str().to_string()),
                        corner_profile: Some(resolved.corner_profile.as_str().to_string()),
                        reduced_motion: resolved.reduced_motion,
                        opacity_override: resolved.opacity_override,
                        optical_frost_ring: resolved.optical_frost_ring,
                        dynamic_seed_hex: target_dynamic.then(|| target_seed.to_hex()),
                        dynamic_variant: target_dynamic
                            .then(|| target_variant.as_str().to_string()),
                        hue_nudge_deg: stored_hue_nudge.unwrap_or(0.0),
                        chroma_scale: stored_chroma_scale.unwrap_or(1.0),
                    },
                )));
            }
            if edge_changed || explicit_empty_reload {
                self.backend.send(BackendCommand::StageSyncTheme(Box::new(
                    niridesk_ipc::stage::StageRequest::SetRailEdge {
                        edge: target_edge.as_slug().to_string(),
                    },
                )));
            }
            self.sync_stage_rail_if_changed();
            if explicit_empty_reload {
                // Full `Super+Ctrl+R` desktop hot-reload: refresh wallpaper display prefs, Niri
                // KDL config, performance policy, idle power timers, and installed `.desktop` apps.
                let st = niridesk_sys::WallpaperStateFile::load_default();
                let key = st
                    .selection
                    .as_ref()
                    .map(|s| s.path.as_str())
                    .or(self.model.snapshot.wallpaper_path.as_deref());
                let eff_wp = st.effective_display_for(key);
                self.model.wallpaper_display = eff_wp.clone();
                self.wallpaper.apply_display_prefs(eff_wp);
                self.backend.send(BackendCommand::WallpaperReloadDisplay);
                self.backend.send(BackendCommand::ReloadPerformancePolicy);
                self.backend.send(BackendCommand::ReloadPowerTimers);
                self.backend.send(BackendCommand::RefreshDesktopApps);
                self.backend.send(BackendCommand::ReloadNiriConfig);

                let loc = self.model.locale();
                self.present_osd(&OsdPayload::Custom {
                    icon: "view-refresh-symbolic".to_string(),
                    label: tr(loc, "桌面组件与配置已重载", "Desktop Components Reloaded")
                        .to_string(),
                    progress: None,
                });
            }
        }

        if theme_changed || explicit_empty_reload {
            let _ = self.event_tx.send(DaemonEvent::ThemeReloaded {
                preset: self.model.snapshot.active_theme_preset.clone(),
                dark,
            });
        }
        self.sync_snapshot_surfaces();
        let _ = self
            .event_tx
            .send(DaemonEvent::StateUpdated(Box::new(self.model.snapshot.clone())));
        Ok(())
    }
}
