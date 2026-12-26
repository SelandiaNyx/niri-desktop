//! Model commit, CSS flush/reclaim, rail & drawer anchor sync, procedural wallpaper refresh,
//! config persistence, cross-app/Stage IPC fan-out, and full reload OSD presentation.
//!
//! - **What this file owns**: `commit_theme_update_to_model` and `apply_surfaces_and_persist`
//!   for `ShellCoordinator`.
//! - **Does NOT own**: Disk re-hydration or request validation (`hydrate_and_resolve`).
//! - **Performance invariant**: Pure theme bursts (`in_theme_burst == true`) defer display-wide
//!   `GtkCssProvider` swaps onto the coalesced `24ms` housekeeping timer to prevent multi-preset
//!   storms from stalling synchronous RPCs.
//! - **Safety invariant**: Ephemeral sessions never write `appearance.json` or `language.json`
//!   and never emit cross-app/Stage side-effect commands.

use std::time::Instant;

use niridesk_design::tr;
use niridesk_ipc::OsdPayload;
use niridesk_ipc::stage::StageRequest;
use niridesk_sys::{AppearanceConfigFile, LanguageConfigFile, WallpaperStateFile};

use super::super::super::ShellCoordinator;
use super::super::solar_scheduler::notify_manual_polarity_change;
use super::ResolvedThemeUpdate;
use crate::state::BackendCommand;

impl ShellCoordinator {
    /// Compile/fetch CSS provider and commit validated theme, geometry, and locale state to `model`.
    pub(super) fn commit_theme_update_to_model(&mut self, u: &ResolvedThemeUpdate) {
        if u.theme_changed || u.explicit_empty_reload {
            self.compile_or_fetch_css_provider(
                &u.resolved,
                u.explicit_empty_reload,
                u.dark,
                u.target_eye_care,
            );

            self.model.theme = u.resolved.clone();
            self.toast.set_reduced_motion(u.resolved.reduced_motion);
            self.osd.set_reduced_motion(u.resolved.reduced_motion);
            self.model.snapshot.active_theme_preset = u.resolved.preset_id.clone();
            self.model.snapshot.dark_mode = u.dark;
            if !self.model.ephemeral && !u.explicit_empty_reload && u.prev_dark != u.dark {
                notify_manual_polarity_change(u.dark);
            }
            let appearance = &mut self.model.user_state.appearance;
            appearance.preset = u.preset_id.to_string();
            appearance.dynamic_palette_active = u.target_dynamic;
            appearance.wallpaper_colors = u.target_dynamic;
            appearance.wallpaper_seed = Some(u.target_seed.to_hex());
            appearance.dynamic_variant = Some(u.target_variant.as_str().to_string());
            appearance.optical_frost_ring = u.stored_optical_frost;
            appearance.hue_nudge_deg = u.stored_hue_nudge;
            appearance.chroma_scale = u.stored_chroma_scale;
            appearance.color_mode = u.mode.as_str().to_string();
            appearance.eye_care = u.target_eye_care.as_str().to_string();
            appearance.reduced_motion = u.resolved.reduced_motion;
            appearance.font_scale = u.resolved.font_scale;
            appearance.corner_profile = (u.resolved.corner_profile != u.preset_corner_profile)
                .then(|| u.resolved.corner_profile.as_str().to_string());
            appearance.icon_theme = u.resolved.icon_theme_override.clone();
            if let Some(op) = u.target_opacity {
                appearance.opacity = f64::from(op);
                appearance.custom_opacity = Some(true);
            } else if u.clear_opacity_override || u.preset_switching {
                appearance.opacity = 0.95;
                appearance.custom_opacity = Some(false);
            }
        }

        if u.edge_changed {
            self.model.snapshot.rail_edge = u.target_edge;
            self.model.user_state.appearance.rail_edge = u.target_edge;
        }
        if u.rail_style_changed {
            self.model.snapshot.rail_style = u.target_rail_style;
            self.model.snapshot.rail_show_telemetry = u.target_rail_telemetry;
            self.model.user_state.appearance.rail_style = u.target_rail_style;
            self.model.user_state.appearance.rail_show_telemetry = u.target_rail_telemetry;
        }
        if u.locale_changed {
            self.model.snapshot.locale = u.target_locale;
            self.model.user_state.language.ui_language = u.target_locale.as_code().to_string();
            self.model.omni_data_gen = self.model.omni_data_gen.wrapping_add(1);
        }
    }

    /// Flush/reclaim CSS, sync rail & drawer anchors, refresh procedural wallpaper, persist
    /// config files, broadcast Stage/cross-app IPC updates, and present full-reload OSD.
    pub(super) fn apply_surfaces_and_persist(&mut self, u: &ResolvedThemeUpdate) {
        // Defer display-wide `GtkCssProvider` cascade onto the `24ms` coalesced housekeeping
        // timer when only theme/preset changed (explicit full reloads and edge/style/locale
        // transitions apply immediately), keeping single-click updates within one VSync window
        // while preventing multi-preset storms from stalling synchronous RPCs.
        let in_theme_burst = u.theme_changed
            && !u.explicit_empty_reload
            && !u.edge_changed
            && !u.rail_style_changed
            && !u.locale_changed;
        if (u.theme_changed || u.explicit_empty_reload) && !in_theme_burst {
            self.flush_display_css_provider();
        }
        if u.theme_changed || u.explicit_empty_reload {
            crate::wayland_bridge::cancel_pending_gl_dmabuf_reclaim();
            self.last_theme_css_swap = Some(Instant::now());
        } else if (u.edge_changed || u.rail_style_changed || u.locale_changed)
            && crate::wayland_bridge::window_uses_gl_renderer(&self.rail.window)
        {
            crate::wayland_bridge::schedule_gl_dmabuf_reclaim();
        }

        if u.explicit_empty_reload
            || u.edge_changed
            || u.rail_style_changed
            || u.locale_changed
            || !in_theme_burst
        {
            self.sync_rail_and_drawer_anchors(u);
        }

        if (u.theme_changed || u.explicit_empty_reload) && self.wallpaper.is_using_procedural() {
            self.procedural_wallpaper_dirty = true;
            if u.explicit_empty_reload {
                let theme_clone = self.model.theme.clone();
                self.wallpaper.apply_wallpaper(None, &theme_clone, false);
                self.procedural_wallpaper_dirty = false;
            }
        }
        if !in_theme_burst {
            self.sync_compositor_blur_all();
        }

        if !self.model.ephemeral {
            self.persist_theme_and_locale_configs(u);
            self.broadcast_theme_side_effects(u);
        }
    }

    fn sync_rail_and_drawer_anchors(&mut self, u: &ResolvedThemeUpdate) {
        // Reflow Spatial Rail (`debounce = false` when edge, rail style, or full reload runs).
        let rebuilt_strips = self.rail.apply_geometry_and_edge(
            &self.model,
            !(u.explicit_empty_reload || u.edge_changed || u.rail_style_changed),
        );
        self.sync_overlay_rail_clearance();
        if self.is_quick_deck_open() {
            self.quick_deck.update_anchor(&self.model);
            self.quick_deck_anchor_dirty = false;
        } else if u.edge_changed {
            self.quick_deck_anchor_dirty = true;
        }
        if self.is_dynamic_island_open() {
            self.dynamic_island.update_anchor(&self.model);
            self.dynamic_island_anchor_dirty = false;
        } else if u.edge_changed {
            self.dynamic_island_anchor_dirty = true;
        }
        if self.is_notif_drawer_open() {
            self.notif_drawer.update_anchor(&self.model);
            self.notif_anchor_dirty = false;
        } else if u.edge_changed {
            self.notif_anchor_dirty = true;
        }
        if self.is_ai_drawer_open() {
            self.ai_drawer.update_anchor(&self.model);
            self.ai_anchor_dirty = false;
        } else if u.edge_changed {
            self.ai_anchor_dirty = true;
        }

        if u.explicit_empty_reload {
            self.refresh_all_surfaces();
            self.rail.sync_dynamic_offsets();
            self.rail.queue_draw_all();
        } else if u.locale_changed {
            self.sync_visible_on_locale_change();
        } else if u.theme_changed || u.edge_changed || u.rail_style_changed {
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

    fn persist_theme_and_locale_configs(&self, u: &ResolvedThemeUpdate) {
        if !u.explicit_empty_reload && (u.theme_changed || u.edge_changed || u.rail_style_changed) {
            let app_path = AppearanceConfigFile::default_path();
            let mut app_cfg = AppearanceConfigFile::load_from(&app_path);
            app_cfg.preset = u.preset_id.to_string();
            app_cfg.dynamic_palette_active = u.target_dynamic;
            app_cfg.wallpaper_colors = u.target_dynamic;
            app_cfg.wallpaper_seed = Some(u.target_seed.to_hex());
            app_cfg.dynamic_variant = Some(u.target_variant.as_str().to_string());
            app_cfg.optical_frost_ring = u.stored_optical_frost;
            app_cfg.hue_nudge_deg = u.stored_hue_nudge;
            app_cfg.chroma_scale = u.stored_chroma_scale;
            app_cfg.color_mode = self.model.theme.mode.as_str().to_string();
            app_cfg.eye_care = self.model.theme.eye_care.as_str().to_string();
            // Only pin `corner_profile` when it diverges from the active preset's native default
            // so factory defaults and preset switches never stick as manual overrides.
            app_cfg.corner_profile = (u.resolved.corner_profile != u.preset_corner_profile)
                .then(|| u.resolved.corner_profile.as_str().to_string());
            app_cfg.reduced_motion = self.model.theme.reduced_motion;
            if let Some(op) = u.target_opacity {
                app_cfg.opacity = f64::from(op);
                app_cfg.custom_opacity = Some(true);
            } else if u.clear_opacity_override || u.preset_switching {
                app_cfg.opacity = 0.95;
                app_cfg.custom_opacity = Some(false);
            }
            app_cfg.font_scale = self.model.theme.font_scale;
            app_cfg.rail_edge = self.model.snapshot.rail_edge;
            app_cfg.rail_style = self.model.snapshot.rail_style;
            app_cfg.rail_show_telemetry = self.model.snapshot.rail_show_telemetry;
            if let Err(err) = app_cfg.save_to(&app_path) {
                tracing::warn!(path = %app_path.display(), error = %err, "failed to persist appearance.json");
            }
        }
        if !u.explicit_empty_reload && u.locale_changed {
            let lang_path = LanguageConfigFile::default_path();
            let mut lang_cfg = LanguageConfigFile::load_from(&lang_path);
            lang_cfg.ui_language = u.target_locale.as_code().to_string();
            if let Err(err) = lang_cfg.save_to(&lang_path) {
                tracing::warn!(path = %lang_path.display(), error = %err, "failed to persist language.json");
            }
        }
    }

    fn broadcast_theme_side_effects(&mut self, u: &ResolvedThemeUpdate) {
        if u.theme_changed || u.explicit_empty_reload {
            self.backend.send(BackendCommand::WriteCrossAppThemePair {
                dark: Box::new(u.dark_theme.clone()),
                light: Box::new(u.light_theme.clone()),
                active_is_dark: u.dark,
            });
            self.backend.send(BackendCommand::StageSyncTheme(Box::new(
                StageRequest::SetTheme {
                    preset_id: u.resolved.preset_id.clone(),
                    dark: u.dark,
                    eye_care: Some(u.resolved.eye_care.as_str().to_string()),
                    corner_profile: Some(u.resolved.corner_profile.as_str().to_string()),
                    reduced_motion: u.resolved.reduced_motion,
                    opacity_override: u.resolved.opacity_override,
                    optical_frost_ring: u.resolved.optical_frost_ring,
                    dynamic_seed_hex: u.target_dynamic.then(|| u.target_seed.to_hex()),
                    dynamic_variant: u
                        .target_dynamic
                        .then(|| u.target_variant.as_str().to_string()),
                    hue_nudge_deg: u.stored_hue_nudge.unwrap_or(0.0),
                    chroma_scale: u.stored_chroma_scale.unwrap_or(1.0),
                },
            )));
        }
        if u.edge_changed || u.explicit_empty_reload {
            self.backend.send(BackendCommand::StageSyncTheme(Box::new(
                StageRequest::SetRailEdge {
                    edge: u.target_edge.as_slug().to_string(),
                },
            )));
        }
        self.sync_stage_rail_if_changed();
        if u.explicit_empty_reload {
            // Full `Super+Ctrl+R` desktop hot-reload: refresh wallpaper display prefs, Niri
            // KDL config, performance policy, idle power timers, and installed `.desktop` apps.
            let st = WallpaperStateFile::load_default();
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
                label: tr(loc, "桌面组件与配置已重载", "Desktop Components Reloaded").to_string(),
                progress: None,
            });
        }
    }
}
