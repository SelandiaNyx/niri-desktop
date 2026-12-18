//! Live GTK4 `CssProvider` cache, atomic theme/settings hot-swap engine, user theme config
//! persistence, and deferred 16ms display CSS cascade + glibc allocator housekeeping.
//!
//! ## What This Module Owns
//! - [`ThemeUpdateParams`] and [`CssCacheKey`] differentiating every CSS-affecting property
//!   (`preset_id`, `dark`, `eye_care`, `corner_profile`, `reduced_motion`, `opacity`, `font_scale`).
//! - [`ShellCoordinator::apply_theme_live`] & [`ShellCoordinator::apply_theme_and_settings_live`],
//!   including bounded LRU cache eviction (`MAX_DYNAMIC_CSS_CACHE_ENTRIES`), Layer-Shell edge reflow,
//!   `appearance.json` / `language.json` persistence, and `BackendCommand::WriteCrossAppTheme`.
//! - 16ms deferred housekeeping (`schedule_deferred_theme_housekeeping`,
//!   `flush_deferred_theme_housekeeping`, `trim_allocator_memory`).
//!
//! ## What This Module Does NOT Own
//! - Initial boot pre-warming of all preset providers (`ShellCoordinator::build` in `mod.rs`).
//! - Surface unmap state machines (`surfaces_lifecycle`) or RPC decoding (`ipc_dispatch`).
//!
//! ## Concurrency & Safety Invariants
//! - Cache eviction never drops either the currently active key or the incoming key.
//! - Pure theme/preset bursts (`in_theme_burst`) defer the display-wide `GtkCssProvider` swap onto
//!   a 16ms VSync coalescing timer so multi-preset sweeps never stall synchronous IPC calls, while
//!   `edge_changed` / `locale_changed` updates flush immediately.
//! - When `model.ephemeral` is `true`, host `~/.config/selandia-niri/` files are never touched.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::{Duration, Instant};

use selandia_design::{ColorMode, CornerProfile, EyeCareMode, find_preset, generate_shell_gtk4_css};
use selandia_ipc::{DaemonEvent, DockEdge, UiLocale};
use selandia_sys::{AppearanceConfigFile, LanguageConfigFile};

use super::ShellCoordinator;
use crate::state::BackendCommand;

/// Full theme & desktop customization parameters accepted by `ReloadTheme` / `SetDockEdge` / `SetLocale`.
#[derive(Debug, Clone, Default)]
pub struct ThemeUpdateParams {
    pub preset: Option<String>,
    pub dark: Option<bool>,
    pub eye_care: Option<String>,
    pub corner_profile: Option<String>,
    pub rail_edge: Option<DockEdge>,
    pub locale: Option<UiLocale>,
    pub opacity_override: Option<f32>,
    pub font_scale: Option<f32>,
}

/// Full cache key differentiating every CSS-affecting theme property so repeat theme,
/// eye-care, corner-profile, opacity, and font-scale swaps reuse pre-parsed `CssProvider`s.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct CssCacheKey {
    pub preset_id: String,
    pub dark: bool,
    pub eye_care: EyeCareMode,
    pub corner_profile: CornerProfile,
    pub reduced_motion: bool,
    pub opacity_bits: u32,
    pub font_scale_bits: u32,
}

impl CssCacheKey {
    pub fn from_theme(theme: &selandia_design::ResolvedTheme) -> Self {
        Self {
            preset_id: theme.preset_id.clone(),
            dark: theme.mode.is_dark(),
            eye_care: theme.eye_care,
            corner_profile: theme.corner_profile,
            reduced_motion: theme.reduced_motion,
            opacity_bits: theme.opacity_override.map_or(0, f32::to_bits),
            font_scale_bits: (theme.font_scale * 1000.0).round() as u32,
        }
    }
}

pub(super) const MAX_DYNAMIC_CSS_CACHE_ENTRIES: usize = 4;

pub(super) fn trim_allocator_memory() {
    // SAFETY: `malloc_trim(0)` is standard thread-safe glibc heap trimming on Arch Linux.
    unsafe {
        let _ = libc::malloc_trim(0);
    }
}

impl ShellCoordinator {
    fn flush_display_css_provider(&mut self) {
        if self.applied_display_css_provider != self.css_provider
            && let Some(display) = gdk4::Display::default()
        {
            gtk4::style_context_add_provider_for_display(
                &display,
                &self.css_provider,
                gtk4::STYLE_PROVIDER_PRIORITY_APPLICATION,
            );
            gtk4::style_context_remove_provider_for_display(
                &display,
                &self.applied_display_css_provider,
            );
            self.idle_theme_trim_scheduled = true;
        }
        self.applied_display_css_provider = self.css_provider.clone();
    }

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

    /// Apply live theme, `CornerProfile`, `EyeCareMode`, `DockEdge`, `UiLocale`, `opacity_override`,
    /// and `font_scale` updates atomically across GTK4 CSS, Layer-Shell anchors, and state files.
    pub fn apply_theme_and_settings_live(
        &mut self,
        params: ThemeUpdateParams,
    ) -> Result<(), String> {
        let target_id = params
            .preset
            .as_deref()
            .unwrap_or(&self.model.snapshot.active_theme_preset);
        let Some(preset) = find_preset(target_id) else {
            return Err(format!("unknown theme preset '{target_id}'"));
        };

        let dark = params.dark.unwrap_or(self.model.snapshot.dark_mode);
        let mode = if dark {
            ColorMode::Dark
        } else {
            ColorMode::Light
        };

        let target_eye_care = match params.eye_care.as_deref() {
            Some(s) if !s.trim().is_empty() => EyeCareMode::from_slug(s)
                .ok_or_else(|| format!("unknown eye_care mode '{s}'"))?,
            _ => self.model.theme.eye_care,
        };

        let explicit_corner = match params.corner_profile.as_deref() {
            Some(s) if !s.trim().is_empty() => Some(
                CornerProfile::from_slug(s)
                    .ok_or_else(|| format!("unknown corner_profile '{s}'"))?,
            ),
            _ => None,
        };

        let target_opacity = params
            .opacity_override
            .or(self.model.theme.opacity_override);
        let target_font_scale = params.font_scale.unwrap_or(self.model.theme.font_scale);
        let target_edge = params.rail_edge.unwrap_or(self.model.snapshot.rail_edge);
        let target_locale = params.locale.unwrap_or(self.model.snapshot.locale);

        let mut resolved = preset.resolve_with_overrides(
            mode,
            target_eye_care,
            self.model.theme.reduced_motion,
            target_opacity,
            Some(target_font_scale),
        );
        if let Some(cp) = explicit_corner {
            resolved = resolved.with_corner_profile(cp);
        }

        let theme_changed = resolved != self.model.theme;
        let edge_changed = target_edge != self.model.snapshot.rail_edge;
        let locale_changed = target_locale != self.model.snapshot.locale;

        // Also reload notification rules whenever Studio triggers a settings reload
        if !self.model.ephemeral {
            self.model.reload_notification_rules();
        }

        if !theme_changed && !edge_changed && !locale_changed {
            let _ = self.event_tx.send(DaemonEvent::ThemeReloaded {
                preset: self.model.snapshot.active_theme_preset.clone(),
                dark,
            });
            return Ok(());
        }

        if theme_changed {
            let cache_key = CssCacheKey::from_theme(&resolved);
            let rm = self.model.theme.reduced_motion;
            let mut reparsed_dynamic = false;
            let next_provider = if let Some(cached) = self.css_cache.get(&cache_key) {
                cached.clone()
            } else {
                reparsed_dynamic = true;
                while self.dynamic_css_order.len() >= MAX_DYNAMIC_CSS_CACHE_ENTRIES {
                    let Some(oldest_k) = self.dynamic_css_order.pop_front() else {
                        break;
                    };
                    let active_k = CssCacheKey::from_theme(&self.model.theme);
                    if oldest_k != active_k && oldest_k != cache_key {
                        self.css_cache.remove(&oldest_k);
                    }
                }
                let prov = gtk4::CssProvider::new();
                let errs_clone = Rc::clone(&self.css_errors);
                let pid = preset.id.to_string();
                prov.connect_parsing_error(move |_, section, err| {
                    errs_clone.borrow_mut().push(format!(
                        "CSS parse error in {pid} (dark={dark}, eye={target_eye_care:?}, reduced={rm}) lines {}..{}: {}",
                        section.start_location().lines() + 1,
                        section.end_location().lines() + 1,
                        err
                    ));
                });
                prov.load_from_string(&generate_shell_gtk4_css(&resolved));
                self.css_cache.insert(cache_key.clone(), prov.clone());
                self.dynamic_css_order.push_back(cache_key);
                prov
            };

            self.css_provider = next_provider;
            self.drain_css_errors();
            if reparsed_dynamic {
                self.idle_theme_trim_scheduled = true;
            }

            self.model.theme = resolved.clone();
            self.toast.set_reduced_motion(resolved.reduced_motion);
            self.osd.set_reduced_motion(resolved.reduced_motion);
            self.model.snapshot.active_theme_preset = preset.id.to_string();
            self.model.snapshot.dark_mode = dark;
            self.model.user_state.appearance.preset = preset.id.to_string();
            self.model.user_state.appearance.color_mode = mode.as_str().to_string();
            self.model.user_state.appearance.eye_care = target_eye_care.as_str().to_string();
            if let Some(op) = target_opacity {
                self.model.user_state.appearance.opacity = f64::from(op);
            }
        }

        if edge_changed {
            self.model.snapshot.rail_edge = target_edge;
            self.model.user_state.appearance.rail_edge = target_edge;
        }

        if locale_changed {
            self.model.snapshot.locale = target_locale;
            self.model.user_state.language.ui_language = target_locale.as_code().to_string();
            self.model.omni_data_gen = self.model.omni_data_gen.wrapping_add(1);
        }

        // Defer display-wide `GtkCssProvider` cascade onto the `16ms` coalesced housekeeping
        // timer when only theme/preset changed (edge/locale transitions apply immediately),
        // keeping single-click updates within one VSync frame while preventing multi-preset storms
        // from stalling synchronous RPCs for 35ms+ per swap.
        let in_theme_burst = theme_changed && !edge_changed && !locale_changed;
        if theme_changed && !in_theme_burst {
            self.flush_display_css_provider();
        }
        if theme_changed {
            self.last_theme_css_swap = Some(Instant::now());
        }

        if edge_changed || locale_changed || !in_theme_burst {
            // Reflow Nyx Rail (`debounce = false` when `edge_changed` so Niri unmap/remap happens immediately!)
            self.rail
                .apply_geometry_and_edge(&self.model, !edge_changed);
            if self.is_quick_deck_open() {
                self.quick_deck.update_anchor(&self.model);
                self.quick_deck_anchor_dirty = false;
            } else if edge_changed {
                self.quick_deck_anchor_dirty = true;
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

            if locale_changed {
                self.sync_visible_on_locale_change();
            } else if theme_changed || edge_changed {
                self.rail.sync_from_model(&self.model);
                if self.is_quick_deck_open() {
                    self.quick_deck.sync_theme_only(&self.model);
                }
            }
        }

        if theme_changed && self.wallpaper.is_using_procedural() {
            self.procedural_wallpaper_dirty = true;
        }
        if !in_theme_burst {
            self.sync_compositor_blur_all();
        }

        // Persist `appearance.json` and `language.json` in non-ephemeral sessions
        if !self.model.ephemeral {
            if theme_changed || edge_changed {
                let app_path = AppearanceConfigFile::default_path();
                let mut app_cfg = AppearanceConfigFile::load_from(&app_path);
                app_cfg.preset = self.model.snapshot.active_theme_preset.clone();
                app_cfg.color_mode = self.model.theme.mode.as_str().to_string();
                app_cfg.eye_care = self.model.theme.eye_care.as_str().to_string();
                if let Some(cp) = explicit_corner {
                    app_cfg.corner_profile = Some(cp.as_str().to_string());
                } else if params.preset.is_some() {
                    app_cfg.corner_profile = None;
                }
                if let Some(op) = target_opacity {
                    app_cfg.opacity = f64::from(op);
                }
                app_cfg.font_scale = self.model.theme.font_scale;
                app_cfg.rail_edge = self.model.snapshot.rail_edge;
                let _ = app_cfg.save_to(&app_path);
            }
            if locale_changed {
                let lang_path = LanguageConfigFile::default_path();
                let mut lang_cfg = LanguageConfigFile::load_from(&lang_path);
                lang_cfg.ui_language = target_locale.as_code().to_string();
                let _ = lang_cfg.save_to(&lang_path);
            }
            let explicit_empty_reload = params.preset.is_none()
                && params.dark.is_none()
                && params.eye_care.is_none()
                && params.corner_profile.is_none()
                && params.rail_edge.is_none()
                && params.locale.is_none()
                && params.opacity_override.is_none()
                && params.font_scale.is_none();
            if theme_changed || explicit_empty_reload {
                self.backend
                    .send(BackendCommand::WriteCrossAppTheme(Box::new(resolved)));
            }
        }

        if theme_changed {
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

    pub(super) fn has_pending_theme_housekeeping(&self) -> bool {
        self.applied_display_css_provider != self.css_provider
            || self.procedural_wallpaper_dirty
            || self.idle_theme_trim_scheduled
    }

    pub(super) fn flush_deferred_theme_housekeeping(&mut self) {
        if self.applied_display_css_provider != self.css_provider {
            self.flush_display_css_provider();
            self.rail.apply_geometry_and_edge(&self.model, true);
            self.rail.sync_from_model(&self.model);
            if self.open_interactive.contains("selandia-deck") {
                self.quick_deck.sync_theme_only(&self.model);
            }
            self.sync_compositor_blur_all();
        }
        if self.procedural_wallpaper_dirty {
            self.procedural_wallpaper_dirty = false;
            if self.wallpaper.is_using_procedural() {
                let theme = self.model.theme.clone();
                self.wallpaper.apply_wallpaper(None, &theme, false);
            }
        }
        if self.idle_theme_trim_scheduled {
            self.idle_theme_trim_scheduled = false;
            trim_allocator_memory();
        }
    }
}

pub(super) fn schedule_deferred_theme_housekeeping(rc_coord: &Rc<RefCell<ShellCoordinator>>) {
    if !rc_coord.borrow().has_pending_theme_housekeeping() {
        return;
    }
    if let Some(prev) = rc_coord.borrow_mut().css_apply_timer.take() {
        prev.remove();
    }
    let weak = Rc::downgrade(rc_coord);
    let src = glib::timeout_add_local_once(Duration::from_millis(16), move || {
        let Some(strong) = weak.upgrade() else {
            return;
        };
        let mut guard = strong.borrow_mut();
        guard.css_apply_timer = None;
        guard.flush_deferred_theme_housekeeping();
    });
    rc_coord.borrow_mut().css_apply_timer = Some(src);
}

#[cfg(test)]
mod tests {
    use selandia_design::default_preset;

    use super::*;

    #[test]
    fn css_cache_key_differentiates_all_visual_overrides() {
        let preset = default_preset();
        let base = preset.resolve_with_overrides(
            ColorMode::Dark,
            EyeCareMode::Comfort,
            false,
            Some(0.9),
            Some(1.0),
        );
        let alt_eye = preset.resolve_with_overrides(
            ColorMode::Dark,
            EyeCareMode::Standard,
            false,
            Some(0.9),
            Some(1.0),
        );
        let alt_scale = preset.resolve_with_overrides(
            ColorMode::Dark,
            EyeCareMode::Comfort,
            false,
            Some(0.9),
            Some(1.15),
        );
        let alt_corner = base
            .clone()
            .with_corner_profile(CornerProfile::TechnicalChamfer);

        let k_base = CssCacheKey::from_theme(&base);
        assert_ne!(k_base, CssCacheKey::from_theme(&alt_eye));
        assert_ne!(k_base, CssCacheKey::from_theme(&alt_scale));
        assert_ne!(k_base, CssCacheKey::from_theme(&alt_corner));
    }
}
