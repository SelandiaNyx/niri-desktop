//! Geometry reflow, incremental model synchronization, and section strip rebuilds
//! for [`SpatialRailSurface`].
//!
//! ## What This Module Owns
//! - Pure telemetry/tray island visibility helper [`telemetry_island_flags`].
//! - `apply_geometry_and_edge`: coordinates `DockEdge` / `RailStyle` reflow and conditional strip rebuilds.
//! - Fast-path updates: clock, custom capsules, notification badge, theme palette, tray, wireless
//!   batteries, telemetry cells, and recording pill.
//! - Full sync (`sync_from_model`) and non-strip sync (`sync_non_strip_from_model`) to avoid double
//!   rebuilds when geometry reflow already refreshed strips.
//! - Private strip rebuilders (`rebuild_workspaces`, `rebuild_running_apps`, `rebuild_tray`).
//!
//! ## What This Module Does Not Own
//! - Island window lifecycle, stage suspension, or popover/cast menu presentation
//!   (owned by `island_lifecycle` and `popover_host`).
//!
//! ## Performance Invariants
//! - `sync_theme_only` and `sync_notification_badge` never tear down widget strips.
//! - `sync_non_strip_from_model` skips workspace/app/tray rebuilds after `apply_geometry_and_edge`
//!   returns `true`.

use gtk4::prelude::*;
use niridesk_sys::SniItemStatus;

use super::SpatialRailSurface;
use super::layout_reflow::IslandUpdate;
use crate::state::ShellModel;

/// Compute `(show_telemetry, has_visible_tray, show_divider)` for the telemetry/tray island.
pub(super) fn telemetry_island_flags(
    rail_show_telemetry: bool,
    show_tray: bool,
    statuses: impl IntoIterator<Item = SniItemStatus>,
) -> (bool, bool, bool) {
    let has_tray = show_tray && statuses.into_iter().any(|s| s != SniItemStatus::Passive);
    (rail_show_telemetry, has_tray, rail_show_telemetry && has_tray)
}

impl SpatialRailSurface {
    /// A pure rail request has no new theme, workspace list or SNI data.
    /// Reparented app buttons do capture an owner window, so refresh that
    /// one strip on a style change. Edge flips retain the full geometry path.
    pub(crate) fn apply_rail_placement(&mut self, model: &ShellModel) {
        self.host.rail_visible.set(model.snapshot.rail_visible);
        if let Some(update) = self.layout.update_islands(model) {
            if update == IslandUpdate::Reparent {
                self.rebuild_running_apps(model);
            }
            if model.snapshot.rail_show_telemetry {
                self.sync_telemetry(model);
            }
            self.sync_telemetry_island_state(model);
            self.host.sync_dynamic_offsets();
            return;
        }
        self.apply_geometry_and_edge(model, false);
        self.sync_non_strip_from_model(model);
    }

    /// Re-apply `DockEdge` / `RailStyle` orientation, Layer-Shell anchoring, exclusive-zone setup,
    /// and unmap/remap when layout geometry changes so Niri immediately re-allocates bounds.
    ///
    /// Returns `true` when item strips (`workspaces`, `running_apps`, `tray`) were already rebuilt
    /// during this call so callers can follow up with [`Self::sync_non_strip_from_model`] instead
    /// of tearing down and rebuilding all three strips a second time in the same turn.
    pub fn apply_geometry_and_edge(&mut self, model: &ShellModel, debounce: bool) -> bool {
        self.host.rail_visible.set(model.snapshot.rail_visible);
        let outcome = self.layout.apply(model, debounce);
        if outcome.applied_immediately {
            self.refresh_clock();
            self.refresh_monitor_cells();
            if outcome.rebuild_strips {
                self.rebuild_workspaces(model);
                self.rebuild_running_apps(model);
                self.rebuild_tray(model);
            }
            self.sync_telemetry_island_state(model);
            self.center.sync_focus_timer_from_cache(
                self.layout.current_edge.get().is_horizontal(),
                self.layout.current_rail_w.get(),
                self.locale.get(),
            );
            self.host.sync_dynamic_offsets();
        }
        outcome.applied_immediately && outcome.rebuild_strips
    }

    /// Refresh tabular clock using the user's configured format and lunar display toggle.
    pub fn refresh_clock(&self) {
        self.center.refresh_clock(
            self.locale.get(),
            self.layout.current_edge.get().is_horizontal(),
            self.clock_format.get(),
            self.show_lunar_in_clock.get(),
        );
    }

    /// Update only the evaluated zero-script declarative status capsules without rebuilding strips.
    pub fn sync_custom_capsules(&self, model: &ShellModel) {
        self.center
            .sync_custom_capsules(model, self.layout.current_edge.get().is_horizontal());
        self.host.sync_dynamic_offsets();
    }

    /// Fast `O(1)` update of the notification unread counter, DND icon, and DND capsule indicator during high-rate D-Bus bursts.
    pub fn sync_notification_badge(&self, unread: u32, dnd_enabled: bool) {
        self.controls.sync_notification_badge(unread, dnd_enabled);
        self.center
            .sync_dnd_indicator(dnd_enabled, self.locale.get());
        self.host.sync_dynamic_offsets();
    }

    /// Lightweight `O(1)` alias to refresh only the notification unread badge & DND icon.
    pub fn sync_notification_badge_only(&self, model: &ShellModel) {
        self.sync_notification_badge(
            model.snapshot.unread_notifications,
            model.snapshot.dnd_enabled,
        );
    }

    /// Lightweight zero-rebuild theme palette sync for pure color/CSS hot-swaps.
    ///
    /// Updates Cairo telemetry ring colors and queues a repaint without tearing down or rebuilding
    /// workspace buttons, running-app groups, SNI tray entries, or control pods.
    pub fn sync_theme_only(&self, model: &ShellModel) {
        let r = &model.theme.roles;
        self.telemetry.sync_palette(
            r.accent,
            r.warning,
            r.error,
            r.ink,
            r.ink_secondary,
            model.theme.mode.is_dark(),
        );
        self.workspaces.sync_brand_graphic(
            !self.layout.current_edge.get().is_horizontal(),
            model.theme.mode.is_dark(),
        );
        self.controls.sync_bundled_icons(model);
        self.queue_draw_all();
    }

    /// Lightweight incremental sync for SNI tray updates without rebuilding workspaces, apps, or telemetry.
    pub fn sync_tray_only(&self, model: &ShellModel) {
        self.rebuild_tray(model);
        self.sync_telemetry_island_state(model);
    }

    /// Synchronize rail locale, titles, telemetry palette, clock, recording pill, controls,
    /// activity capsule, and dynamic offsets WITHOUT rebuilding workspace/app/tray widget strips.
    ///
    /// Used immediately after [`Self::apply_geometry_and_edge`] returns `true` (strips already
    /// rebuilt) so `SetDockEdge` and `SetRailStyle` never perform redundant double strip rebuilds.
    pub fn sync_non_strip_from_model(&self, model: &ShellModel) {
        let loc = model.locale();
        self.locale.set(loc);
        self.clock_format.set(model.rail_layout.clock_format);
        self.show_lunar_in_clock
            .set(model.rail_layout.show_lunar_in_clock);
        self.host.set_titles(loc);
        self.host.rail_visible.set(model.snapshot.rail_visible);
        self.workspaces
            .workspaces_box
            .set_visible(model.rail_layout.show_workspaces);
        self.workspaces
            .start_divider
            .set_visible(model.rail_layout.show_workspaces);

        let r = &model.theme.roles;
        self.telemetry.sync_palette(
            r.accent,
            r.warning,
            r.error,
            r.ink,
            r.ink_secondary,
            model.theme.mode.is_dark(),
        );

        self.workspaces.sync_brand_tooltip(loc);
        self.workspaces.sync_brand_graphic(
            !self.layout.current_edge.get().is_horizontal(),
            model.theme.mode.is_dark(),
        );
        self.refresh_clock();
        self.sync_recording_pill(model);
        self.center.sync_cast_pill(
            model,
            self.layout.current_edge.get().is_horizontal(),
            self.layout.current_rail_w.get(),
        );
        self.controls.sync_from_model(model, loc);
        self.center.sync_activity_capsule(
            model,
            loc,
            self.layout.current_edge.get().is_horizontal(),
        );
        self.center.sync_focus_timer_from_cache(
            self.layout.current_edge.get().is_horizontal(),
            self.layout.current_rail_w.get(),
            loc,
        );
        self.center
            .sync_custom_capsules(model, self.layout.current_edge.get().is_horizontal());
        self.sync_telemetry(model);
        self.sync_telemetry_island_state(model);
        self.host.sync_dynamic_offsets();
    }

    /// Synchronize workspaces, running apps dock, SNI tray, recording pill, and localized tooltips from `model`.
    pub fn sync_from_model(&self, model: &ShellModel) {
        let loc = model.locale();
        self.locale.set(loc);
        self.rebuild_workspaces(model);
        self.rebuild_running_apps(model);
        self.rebuild_tray(model);
        self.sync_non_strip_from_model(model);
    }

    /// Update the glanceable `Spatial Rail` wireless peripheral battery pill from `model`.
    pub fn sync_wireless_batteries(&self, model: &ShellModel) {
        self.controls.sync_wireless_batteries(model);
        self.host.sync_dynamic_offsets();
    }

    /// Fast `O(1)` update of the 4 live telemetry monitor cells (CPU / GPU / MEM / NET).
    pub fn sync_telemetry(&self, model: &ShellModel) {
        let loc = model.locale();
        self.locale.set(loc);
        let net_connected = model.network_status.as_ref().is_none_or(|st| st.connected);
        self.telemetry.sync(
            model.telemetry.as_ref(),
            net_connected,
            self.layout.current_edge.get().is_horizontal(),
            loc,
        );
    }

    pub(super) fn refresh_monitor_cells(&self) {
        self.telemetry.refresh(
            self.layout.current_edge.get().is_horizontal(),
            self.locale.get(),
        );
    }

    fn sync_telemetry_island_state(&self, model: &ShellModel) {
        self.reconcile_tray_request(model);
        let (show_tele, has_tray, show_divider) = telemetry_island_flags(
            model.snapshot.rail_show_telemetry,
            model.rail_layout.show_tray,
            model.tray_items.iter().map(|item| item.status),
        );
        self.telemetry.container.set_visible(show_tele);
        self.tray.tray_box.set_visible(has_tray);
        self.host.telemetry_tray_divider.set_visible(show_divider);
        self.host.has_telemetry_or_tray.set(show_tele || has_tray);
        self.host.sync_visibility();
    }

    pub fn sync_recording_pill(&self, model: &ShellModel) {
        self.locale.set(model.locale());
        self.center.sync_recording_pill(
            model,
            self.layout.current_edge.get().is_horizontal(),
            self.layout.current_rail_w.get(),
        );
    }

    fn rebuild_workspaces(&self, model: &ShellModel) {
        self.workspaces.rebuild(
            model,
            self.layout.current_edge.get().is_horizontal(),
            self.layout.current_rail_w.get(),
        );
        self.host.sync_dynamic_offsets();
    }

    fn rebuild_running_apps(&self, model: &ShellModel) {
        if !model.rail_layout.show_running_apps {
            self.running_apps.running_apps_box.set_visible(false);
            self.host.has_running_apps.set(false);
            self.host.sync_visibility();
            return;
        }
        self.running_apps.running_apps_box.set_visible(true);
        let horizontal = self.layout.current_edge.get().is_horizontal();
        let rail_w = self.layout.current_rail_w.get();
        let max_groups = self.host.max_visible_app_groups(horizontal, rail_w);
        let has_apps = self.running_apps.rebuild(
            model,
            horizontal,
            rail_w,
            max_groups,
            self.host.apps_popover_window(),
            &self.active_popover,
        );
        self.host.has_running_apps.set(has_apps);
        self.host.sync_visibility();
    }

    fn rebuild_tray(&self, model: &ShellModel) {
        self.tray.rebuild(
            model,
            self.layout.current_rail_w.get(),
            &self.active_popover,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::telemetry_island_flags;
    use niridesk_sys::SniItemStatus;

    #[test]
    fn telemetry_island_flags_hides_passive_only_tray_and_divider() {
        assert_eq!(
            telemetry_island_flags(true, true, [SniItemStatus::Passive]),
            (true, false, false)
        );
        assert_eq!(
            telemetry_island_flags(false, false, [SniItemStatus::Active]),
            (false, false, false)
        );
        assert_eq!(
            telemetry_island_flags(true, false, [SniItemStatus::NeedsAttention]),
            (true, false, false)
        );
    }

    #[test]
    fn telemetry_island_flags_enables_divider_only_when_both_visible() {
        assert_eq!(
            telemetry_island_flags(
                false,
                true,
                [SniItemStatus::Passive, SniItemStatus::Active]
            ),
            (false, true, false)
        );
        assert_eq!(
            telemetry_island_flags(
                true,
                true,
                [SniItemStatus::Passive, SniItemStatus::NeedsAttention]
            ),
            (true, true, true)
        );
    }
}
