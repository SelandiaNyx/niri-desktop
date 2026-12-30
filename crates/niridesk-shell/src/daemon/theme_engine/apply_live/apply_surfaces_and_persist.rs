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

use niridesk_design::{StageUiResidencePolicy, tr};
use niridesk_ipc::OsdPayload;
use niridesk_ipc::stage::StageRequest;

use super::super::super::ShellCoordinator;
use super::super::preferences::{Desktop, Edits};
use super::super::solar_scheduler::notify_manual_polarity_change;
use super::ResolvedThemeUpdate;
use crate::state::BackendCommand;

impl ShellCoordinator {
    /// Commit only after the complete theme has been validated. Missing or
    /// invalid optional sources never overwrite their current projection.
    pub(super) fn apply_desktop_preferences(&mut self, desktop: Desktop) {
        if let Some((language, zone)) = desktop.language {
            self.preferences.system_clock.advance();
            self.model.snapshot.clock_sync_system_tz = zone.selected.is_none();
            self.model.snapshot.clock_timezone = zone.selected.clone();
            self.model.user_state.language.session_locale = language.session_locale;
            zone.install();
        }
        if let Some(night) = desktop.night {
            self.model.night_light_enabled = night.enabled;
            self.model.night_light_kelvin = u32::from(night.kelvin.clamp(2500, 6500));
            self.model.user_state.night_light = night;
            self.backend.send(BackendCommand::SetNightLight {
                enabled: night.enabled,
                kelvin: self.model.night_light_kelvin,
            });
        }
        if let Some(display) = desktop.wallpaper {
            self.model.wallpaper_display = display.clone();
            self.wallpaper.apply_display_prefs(display);
        }
        let mut projection = desktop.projection;
        if desktop.full_reload {
            self.model.audio.overamp_enabled = desktop.app.audio_overamp;
            self.backend
                .send(BackendCommand::SetOveramp(desktop.app.audio_overamp));
        } else {
            // Preserve the live audio preference as well as its backend.
            projection.audio_overamp = self.model.user_state.appearance.audio_overamp;
        }
        self.residence_policy =
            StageUiResidencePolicy::from_slug(&desktop.app.stage_ui_residence).unwrap_or_default();
        self.model.user_state.appearance = projection;
    }

    /// Compile/fetch CSS provider and commit validated theme, geometry, and locale state to `model`.
    pub(super) fn commit_theme_update_to_model(&mut self, u: &ResolvedThemeUpdate) {
        let mut edits = Edits::appearance();
        let mut locale = Edits::language();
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
            // Reloading a newly hand-edited palette counts as a manual
            // choice too. A following scheduler refresh must respect it.
            if !self.model.ephemeral && u.prev_dark != u.dark {
                notify_manual_polarity_change(u.dark);
            }
            // A reload already installed the exact stored projection. Resolving
            // opacity or corner defaults here would turn an absent key into
            // a different CAS baseline for the next shortcut or solar change.
            if !u.explicit_empty_reload {
                let appearance = &mut self.model.user_state.appearance;
                let request = &u.requested;
                if request.preset.is_some() && !u.target_dynamic {
                    edits.update("preset", &mut appearance.preset, u.preset_id.to_string());
                }
                if appearance.dynamic_palette_active != u.target_dynamic {
                    edits.update(
                        "wallpaper_colors",
                        &mut appearance.wallpaper_colors,
                        u.target_dynamic,
                    );
                }
                edits.update(
                    "dynamic_palette_active",
                    &mut appearance.dynamic_palette_active,
                    u.target_dynamic,
                );
                if u.store_seed {
                    edits.update(
                        "wallpaper_seed",
                        &mut appearance.wallpaper_seed,
                        Some(u.target_seed.to_hex()),
                    );
                }
                if u.store_variant {
                    edits.update(
                        "dynamic_variant",
                        &mut appearance.dynamic_variant,
                        Some(u.target_variant.as_str().to_string()),
                    );
                }
                if request.optical_frost_ring.is_some() {
                    edits.update(
                        "optical_frost_ring",
                        &mut appearance.optical_frost_ring,
                        u.stored_optical_frost,
                    );
                }
                if request.hue_nudge_deg.is_some() {
                    edits.update(
                        "hue_nudge_deg",
                        &mut appearance.hue_nudge_deg,
                        u.stored_hue_nudge,
                    );
                }
                if request.chroma_scale.is_some() {
                    edits.update(
                        "chroma_scale",
                        &mut appearance.chroma_scale,
                        u.stored_chroma_scale,
                    );
                }
                if request.dark.is_some() {
                    edits.update(
                        "color_mode",
                        &mut appearance.color_mode,
                        u.mode.as_str().to_string(),
                    );
                }
                if request.eye_care.is_some() {
                    edits.update(
                        "eye_care",
                        &mut appearance.eye_care,
                        u.target_eye_care.as_str().to_string(),
                    );
                }
                if request.reduced_motion.is_some() {
                    edits.update(
                        "reduced_motion",
                        &mut appearance.reduced_motion,
                        u.resolved.reduced_motion,
                    );
                }
                if request.font_scale.is_some() {
                    edits.update(
                        "font_scale",
                        &mut appearance.font_scale,
                        u.resolved.font_scale,
                    );
                }
                if request.corner_profile.is_some() || u.preset_switching {
                    let corner = (u.resolved.corner_profile != u.preset_corner_profile)
                        .then(|| u.resolved.corner_profile.as_str().to_string());
                    edits.update("corner_profile", &mut appearance.corner_profile, corner);
                }
                appearance.icon_theme = u.resolved.icon_theme_override.clone();
                if let Some(op) = u.target_opacity
                    && request.opacity_override.is_some()
                {
                    edits.update("opacity", &mut appearance.opacity, f64::from(op));
                    edits.update("custom_opacity", &mut appearance.custom_opacity, Some(true));
                } else if u.clear_opacity_override || u.preset_switching {
                    edits.update("opacity", &mut appearance.opacity, 0.95);
                    edits.update(
                        "custom_opacity",
                        &mut appearance.custom_opacity,
                        Some(false),
                    );
                }
            }
        }

        if u.edge_changed {
            self.model.snapshot.rail_edge = u.target_edge;
            edits.update(
                "rail_edge",
                &mut self.model.user_state.appearance.rail_edge,
                u.target_edge,
            );
        }
        if u.rail_style_changed {
            self.model.snapshot.rail_style = u.target_rail_style;
            self.model.snapshot.rail_show_telemetry = u.target_rail_telemetry;
            edits.update(
                "rail_style",
                &mut self.model.user_state.appearance.rail_style,
                u.target_rail_style,
            );
            edits.update(
                "rail_show_telemetry",
                &mut self.model.user_state.appearance.rail_show_telemetry,
                u.target_rail_telemetry,
            );
        }
        if u.locale_changed {
            self.model.snapshot.locale = u.target_locale;
            locale.update(
                "ui_language",
                &mut self.model.user_state.language.ui_language,
                u.target_locale.as_code().to_string(),
            );
            self.model.omni_data_gen = self.model.omni_data_gen.wrapping_add(1);
        }
        if !u.explicit_empty_reload {
            self.persist_preferences(edits);
            self.persist_preferences(locale);
        }
    }

    /// Flush/reclaim CSS, sync rail & drawer anchors, refresh procedural wallpaper, persist
    /// config files, broadcast Stage IPC updates, and present full-reload OSD.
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
            self.broadcast_theme_side_effects(u);
        }
    }

    fn sync_rail_and_drawer_anchors(&mut self, u: &ResolvedThemeUpdate) {
        // Reflow Spatial Rail (`debounce = false` when edge, rail style, or full reload runs).
        let rebuilt_strips = self.rail.apply_geometry_and_edge(
            &self.model,
            !(u.explicit_empty_reload || u.edge_changed || u.rail_style_changed),
        );
        self.sync_drawer_anchors(u.edge_changed || u.rail_style_changed);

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

    pub(super) fn sync_drawer_anchors(&mut self, placement_changed: bool) {
        self.sync_overlay_rail_clearance();
        if self.is_quick_deck_open() {
            self.quick_deck.update_anchor(&self.model);
            self.quick_deck_anchor_dirty = false;
        } else if placement_changed {
            self.quick_deck_anchor_dirty = true;
        }
        if self.is_dynamic_island_open() {
            self.dynamic_island.update_anchor(&self.model);
            self.dynamic_island_anchor_dirty = false;
        } else if placement_changed {
            self.dynamic_island_anchor_dirty = true;
        }
        if self.is_notif_drawer_open() {
            self.notif_drawer.update_anchor(&self.model);
            self.notif_anchor_dirty = false;
        } else if placement_changed {
            self.notif_anchor_dirty = true;
        }
        if self.is_ai_drawer_open() {
            self.ai_drawer.update_anchor(&self.model);
            self.ai_anchor_dirty = false;
        } else if placement_changed {
            self.ai_anchor_dirty = true;
        }
    }

    fn broadcast_theme_side_effects(&mut self, u: &ResolvedThemeUpdate) {
        if u.theme_changed || u.explicit_empty_reload {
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
        if u.full_reload {
            // Full `Super+Ctrl+R` desktop hot-reload: refresh wallpaper display prefs, Niri
            // KDL config, performance policy, idle power timers, and installed `.desktop` apps.
            self.backend.send(BackendCommand::WallpaperReloadDisplay { reply: None });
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
