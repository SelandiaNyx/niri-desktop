//! Atomic live theme, geometry, locale, and full desktop hot-reload application on
//! `ShellCoordinator`.
//!
//! Submodules:
//! - [`hydrate_and_resolve`]: Disk re-hydration, pure IPC error/float sanitizers, and
//!   preset/dynamic/geometry theme pair resolution.
//! - [`apply_surfaces_and_persist`]: CSS flush/reclaim, rail & drawer anchor sync, procedural
//!   wallpaper updates, `appearance.json`/`language.json` persistence, Stage/cross-app IPC
//!   broadcast, and full reload OSD.
//! - `tests`: Unit tests for numeric and error-token sanitizers.
//!
//! Does NOT own: Low-level CSS LRU provider compilation (`housekeeping`) or Day/Night solar
//! timer ticks (`solar_scheduler`).
//! Safety invariant: When `model.ephemeral` is `true`, host `~/.config/niridesk/` files are
//! never mutated; pure theme bursts defer display-wide CSS swaps onto `housekeeping`.

mod apply_surfaces_and_persist;
mod hydrate_and_resolve;
mod placement;

#[cfg(test)]
mod tests;

use niridesk_design::{ColorMode, CornerProfile, DynamicVariant, EyeCareMode, ResolvedTheme, Rgb};
use niridesk_ipc::{DaemonEvent, DockEdge, RailStyle, UiLocale};

use super::super::ShellCoordinator;
use super::preferences::{Desktop, Reply};
use super::types::ThemeUpdateParams;

/// Disk font and icon-theme overrides hydrated during explicit full reloads.
pub(super) struct DiskFontOverrides {
    pub(super) icon_theme: Option<String>,
    pub(super) ui_font: Option<String>,
    pub(super) mono_font: Option<String>,
    pub(super) mono_size: Option<f32>,
}

/// Validated and fully resolved theme, geometry, locale, and change-detection payload.
pub(super) struct ResolvedThemeUpdate {
    /// Carry the original intent independently from resolved defaults. A
    /// polarity toggle must not normalize another field back into the file.
    pub(super) requested: ThemeUpdateParams,
    pub(super) explicit_empty_reload: bool,
    pub(super) full_reload: bool,
    pub(super) preset_id: &'static str,
    pub(super) preset_corner_profile: CornerProfile,
    pub(super) resolved: ResolvedTheme,
    pub(super) target_dynamic: bool,
    pub(super) target_seed: Rgb,
    pub(super) target_variant: DynamicVariant,
    pub(super) store_seed: bool,
    pub(super) store_variant: bool,
    pub(super) stored_optical_frost: Option<bool>,
    pub(super) stored_hue_nudge: Option<f32>,
    pub(super) stored_chroma_scale: Option<f32>,
    pub(super) prev_dark: bool,
    pub(super) dark: bool,
    pub(super) mode: ColorMode,
    pub(super) target_eye_care: EyeCareMode,
    pub(super) preset_switching: bool,
    pub(super) clear_opacity_override: bool,
    pub(super) target_opacity: Option<f32>,
    pub(super) target_edge: DockEdge,
    pub(super) target_rail_style: RailStyle,
    pub(super) target_rail_telemetry: bool,
    pub(super) target_locale: UiLocale,
    pub(super) theme_changed: bool,
    pub(super) edge_changed: bool,
    pub(super) rail_style_changed: bool,
    pub(super) locale_changed: bool,
}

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
        if params.is_rail_only() {
            self.apply_rail_request(params);
            return Ok(());
        }
        if params.is_explicit_empty_reload() && !self.model.ephemeral {
            return self.queue_desktop_reload(Reply::default());
        }
        self.apply_prepared_theme(params, None)
    }

    pub(super) fn apply_prepared_theme(
        &mut self,
        params: ThemeUpdateParams,
        disk: Option<Desktop>,
    ) -> Result<(), String> {
        let explicit_empty_reload = params.is_explicit_empty_reload();
        let (effective_params, disk_fonts) =
            self.hydrate_theme_params(params, disk.as_ref());
        let appearance = disk.as_ref().map_or(&self.model.user_state.appearance, |d| &d.projection);
        let mut update = self.resolve_theme_update(
            effective_params, disk_fonts, explicit_empty_reload, appearance,
        )?;

        // Studio owns an explicit rules-refresh RPC. Palette and placement
        // changes must never queue SQLite reads ahead of actual notifications.
        if let Some(desktop) = disk {
            update.full_reload = desktop.full_reload;
            self.apply_desktop_preferences(desktop);
            if update.full_reload {
                self.model.reload_notification_rules();
            }
        } else if !self.model.ephemeral {
            // Even an idempotent explicit choice takes priority over an
            // outstanding disk read that may contain a different setting.
            self.preferences.reload.advance();
        }

        if !update.explicit_empty_reload
            && !update.theme_changed
            && !update.edge_changed
            && !update.rail_style_changed
            && !update.locale_changed
        {
            let _ = self.event_tx.send(DaemonEvent::ThemeReloaded {
                preset: self.model.snapshot.active_theme_preset.clone(),
                dark: update.dark,
            });
            return Ok(());
        }

        self.commit_theme_update_to_model(&update);
        self.apply_surfaces_and_persist(&update);

        if update.theme_changed || update.explicit_empty_reload {
            let _ = self.event_tx.send(DaemonEvent::ThemeReloaded {
                preset: self.model.snapshot.active_theme_preset.clone(),
                dark: update.dark,
            });
        }
        self.sync_snapshot_surfaces();
        let _ = self
            .event_tx
            .send(DaemonEvent::StateUpdated(Box::new(self.model.snapshot.clone())));
        Ok(())
    }
}
