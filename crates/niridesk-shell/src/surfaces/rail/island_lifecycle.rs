//! Island window lifecycle, visibility queries, introspection, and menu presentation
//! for [`SpatialRailSurface`].
//!
//! ## What This Module Owns
//! - Pure island visibility predicate [`island_visibility_for_state`].
//! - Window enumeration (`all_windows`, `keyed_windows`), stage suspension handoff,
//!   monitor rebinding, visibility flags, redraw dispatch, and widget/copy audits.
//! - Orientation/edge queries (`root_orientation`, `is_inline_clock_visible`, `has_edge_class`).
//! - Tray `dbusmenu` and Cast quick overlay dispatch (`present_tray_menu`, `*_cast_menu`).
//!
//! ## What This Module Does Not Own
//! - Initial widget/island construction (owned by `mod.rs` and `islands/`).
//! - Incremental model sync, geometry reflow, and strip rebuilds (owned by `sync_ops`).
//!
//! ## Degradation & Isolation Boundaries
//! - While `niridesk-stage --role full` owns the optical rail, `stage_suspended` hides all GTK4
//!   islands (`widget_count() == 0`) and routes tray menus to the standalone Layer-Shell fallback.

use gtk4::prelude::*;
use niridesk_ipc::{DockEdge, RailStyle};

use super::SpatialRailSurface;
use super::popover_host::retire_existing_popover;
use crate::state::ShellModel;
use crate::surfaces::{collect_widget_copy_strings, count_real_widgets};

/// Pure visibility rule determining whether a named Layer-Shell island should be mapped.
pub(super) fn island_visibility_for_state(
    stage_suspended: bool,
    style: RailStyle,
    key: &str,
    has_running_apps: bool,
    has_telemetry_or_tray: bool,
) -> bool {
    if stage_suspended {
        return false;
    }
    match style {
        RailStyle::UnifiedSpine => key == "niridesk-rail",
        RailStyle::FloatingIslands => match key {
            "niridesk-rail" | "niridesk-rail-center" | "niridesk-rail-end" => true,
            "niridesk-rail-apps" => has_running_apps,
            "niridesk-rail-telemetry" => has_telemetry_or_tray,
            _ => false,
        },
    }
}

impl SpatialRailSurface {
    /// Borrow all 5 island windows (`nav`, `apps`, `center`, `telemetry`, `end`).
    pub fn all_windows(&self) -> [&gtk4::ApplicationWindow; 5] {
        self.host.all_windows()
    }

    /// Borrow all 5 island windows paired with their Layer-Shell namespace keys.
    pub fn keyed_windows(&self) -> [(&'static str, &gtk4::ApplicationWindow); 5] {
        [
            ("niridesk-rail", &self.host.nav_window),
            ("niridesk-rail-apps", &self.host.apps_window),
            ("niridesk-rail-center", &self.host.center_window),
            ("niridesk-rail-telemetry", &self.host.telemetry_window),
            ("niridesk-rail-end", &self.host.end_window),
        ]
    }

    /// Whether the named island window should be mapped while the rail itself is visible.
    pub fn island_should_be_visible(&self, key: &str) -> bool {
        island_visibility_for_state(
            self.host.stage_suspended.get(),
            self.host.active_style.get(),
            key,
            self.host.has_running_apps.get(),
            self.host.has_telemetry_or_tray.get(),
        )
    }

    /// Suspend or restore all 5 GTK4 Rail island windows when `niridesk-stage --role full`
    /// takes ownership of (or releases) the optical Spatial Rail.
    pub fn set_stage_suspended(&self, suspended: bool) {
        if suspended {
            self.retire_active_popover();
        } else {
            self.cancel_tray_request();
            self.tray.dismiss_standalone_menu();
            self.dismiss_cast_menu();
        }
        self.host.set_stage_suspended(suspended);
    }

    /// Return `true` while GTK4's Spatial Rail islands are suspended for `niridesk-stage --role full`.
    pub fn is_stage_suspended(&self) -> bool {
        self.host.stage_suspended.get()
    }

    /// Active rail layout style (`FloatingIslands` vs `UnifiedSpine`).
    pub fn rail_style(&self) -> RailStyle {
        self.host.active_style.get()
    }

    /// Rebind all rail island windows onto `target` monitor during display hotplug.
    pub fn sync_monitor(&self, target: Option<&gdk4::Monitor>) {
        self.host.sync_monitor(target);
    }

    /// Update the internal visibility flag without directly mutating window visibility
    /// (used by `BarToggle` so `ShellCoordinator` can run frame-clock-safe deferred unmap).
    pub fn set_rail_visible_flag(&self, visible: bool) {
        self.host.rail_visible.set(visible);
    }

    /// Dismiss all rail menus before hiding the rail or opening a sibling overlay.
    /// The cast menu never takes focus, so opening a sibling cannot dismiss it
    /// through focus loss. Retiring its window leaves the capture session alone.
    pub fn retire_active_popover(&self) {
        self.cancel_tray_request();
        retire_existing_popover(&self.active_popover);
        self.tray.dismiss_standalone_menu();
        self.dismiss_cast_menu();
    }

    /// Recompute dynamic sibling margins (`apps_window` / `telemetry_window`) after mapping.
    pub fn sync_dynamic_offsets(&self) {
        self.host.sync_dynamic_offsets();
    }

    /// Set overall rail visibility (`BarToggle` / startup), cleanly mapping or hiding all islands.
    pub fn set_rail_visible(&self, visible: bool) {
        self.host.rail_visible.set(visible);
        self.host.sync_visibility();
    }

    /// Queue a redraw across all visible rail island windows.
    pub fn queue_draw_all(&self) {
        for win in self.host.all_windows() {
            if win.is_visible() {
                win.queue_draw();
            }
        }
    }

    /// Count active GTK4 widgets across the primary navigation surface and all sibling islands.
    pub fn widget_count(&self) -> u32 {
        if self.host.stage_suspended.get() {
            return 0;
        }
        match self.host.active_style.get() {
            RailStyle::FloatingIslands => self
                .host
                .all_windows()
                .iter()
                .map(|w| count_real_widgets(*w))
                .fold(0u32, u32::saturating_add),
            RailStyle::UnifiedSpine => count_real_widgets(&self.window),
        }
    }

    /// Collect every user-facing copy string across all active rail islands for locale audits.
    pub fn collect_copy_strings(&self) -> Vec<(String, String)> {
        match self.host.active_style.get() {
            RailStyle::FloatingIslands => {
                let mut out = Vec::new();
                for win in self.host.all_windows() {
                    out.extend(collect_widget_copy_strings(win));
                }
                out
            }
            RailStyle::UnifiedSpine => collect_widget_copy_strings(&self.window),
        }
    }

    pub fn root_orientation(&self) -> gtk4::Orientation {
        match self.host.active_style.get() {
            RailStyle::FloatingIslands => self.host.nav_island.orientation(),
            RailStyle::UnifiedSpine => self.host.root_center.orientation(),
        }
    }

    pub fn is_inline_clock_visible(&self) -> bool {
        self.center.is_inline_clock_visible()
    }

    pub fn has_edge_class(&self, edge: DockEdge) -> bool {
        self.host.root_center.has_css_class(edge.css_class())
            && self.host.nav_island.has_css_class(edge.css_class())
    }

    /// Toggle or open the non-focus-stealing Cast quick control overlay (`KeyboardMode::None`).
    pub fn toggle_cast_menu(&self, model: &ShellModel) {
        if self.cast_menu.is_open() {
            self.cast_menu.dismiss();
        } else {
            self.retire_active_popover();
            self.cast_menu.present(model);
        }
    }

    /// Dismiss the Cast quick control overlay when casts stop or another surface opens.
    pub fn dismiss_cast_menu(&self) {
        self.cast_menu.dismiss();
    }

    /// Refresh the Cast quick menu in-place if it is currently visible and casts remain active.
    pub fn sync_cast_menu_if_open(&self, model: &ShellModel) {
        if self.cast_menu.is_open() {
            if !model.niri.casts.values().any(|c| c.is_active) {
                self.cast_menu.dismiss();
            } else {
                self.cast_menu.present(model);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::island_visibility_for_state;
    use niridesk_ipc::RailStyle;

    #[test]
    fn retiring_rail_menus_prevents_cast_refresh_from_reopening_the_overlay() {
        use super::{ShellModel, SpatialRailSurface};
        use gio::prelude::*;
        use niridesk_sys::{NiriCast, NiriCastKind, NiriCastTarget, StateStore, UserDesktopState};

        crate::run_on_gtk_test_thread(|| {
            if !crate::init_gtk_test_display() {
                return;
            }
            let app = gtk4::Application::builder()
                .application_id("org.niridesk.Shell.CastDismissTest")
                .flags(gio::ApplicationFlags::NON_UNIQUE)
                .build();
            app.register(None::<&gio::Cancellable>).unwrap();
            let mut model = ShellModel::new(
                true,
                StateStore::open_in_memory().unwrap(),
                UserDesktopState::default(),
            );
            model.snapshot.rail_visible = false;
            model.niri.casts.insert(
                7,
                NiriCast {
                    session_id: 1,
                    stream_id: 7,
                    kind: NiriCastKind::PipeWire,
                    target: NiriCastTarget::Nothing {},
                    is_dynamic_target: true,
                    is_active: true,
                    pid: None,
                    pw_node_id: None,
                },
            );
            let (tx, mut actions) = tokio::sync::mpsc::unbounded_channel();
            let rail = SpatialRailSurface::new(&app, &model, tx);
            rail.toggle_cast_menu(&model);
            assert!(rail.cast_menu.is_open());
            rail.retire_active_popover();
            rail.sync_cast_menu_if_open(&model);
            assert!(!rail.cast_menu.is_open());
            assert!(actions.try_recv().is_err());
        });
    }

    #[test]
    fn island_visibility_suspended_hides_all_islands() {
        for key in [
            "niridesk-rail",
            "niridesk-rail-apps",
            "niridesk-rail-center",
            "niridesk-rail-telemetry",
            "niridesk-rail-end",
        ] {
            assert!(!island_visibility_for_state(
                true,
                RailStyle::FloatingIslands,
                key,
                true,
                true
            ));
            assert!(!island_visibility_for_state(
                true,
                RailStyle::UnifiedSpine,
                key,
                true,
                true
            ));
        }
    }

    #[test]
    fn island_visibility_respects_style_and_dynamic_flags() {
        assert!(island_visibility_for_state(
            false,
            RailStyle::UnifiedSpine,
            "niridesk-rail",
            true,
            true
        ));
        assert!(!island_visibility_for_state(
            false,
            RailStyle::UnifiedSpine,
            "niridesk-rail-center",
            true,
            true
        ));
        assert!(island_visibility_for_state(
            false,
            RailStyle::FloatingIslands,
            "niridesk-rail-center",
            false,
            false
        ));
        assert!(!island_visibility_for_state(
            false,
            RailStyle::FloatingIslands,
            "niridesk-rail-apps",
            false,
            true
        ));
        assert!(island_visibility_for_state(
            false,
            RailStyle::FloatingIslands,
            "niridesk-rail-apps",
            true,
            false
        ));
        assert!(!island_visibility_for_state(
            false,
            RailStyle::FloatingIslands,
            "niridesk-rail-telemetry",
            true,
            false
        ));
        assert!(island_visibility_for_state(
            false,
            RailStyle::FloatingIslands,
            "niridesk-rail-telemetry",
            false,
            true
        ));
        assert!(!island_visibility_for_state(
            false,
            RailStyle::FloatingIslands,
            "niridesk-rail-unknown",
            true,
            true
        ));
    }
}
