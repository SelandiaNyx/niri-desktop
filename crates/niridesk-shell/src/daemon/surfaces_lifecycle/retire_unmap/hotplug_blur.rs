//! GDK monitor hotplug / DPMS rebinding, Dynamic Island hover timer cancellation, and
//! compositor blur synchronization across rail and overlay windows.
//!
//! Does NOT own Layer-Shell presentation or deferred unmap scheduling ([`super::presentation`],
//! [`super::deferred_unmap`]).

use gtk4::prelude::*;

use crate::daemon::ShellCoordinator;
use crate::surfaces::{
    compute_rail_exclusive_zone_px, resolve_primary_gdk_monitor, sync_window_monitor,
};

impl ShellCoordinator {
    /// Active docked rail exclusive zone in logical pixels (`0` when hidden).
    pub(in crate::daemon) fn active_rail_exclusive_zone_px(&self) -> i32 {
        compute_rail_exclusive_zone_px(
            self.model.snapshot.rail_visible,
            self.model.snapshot.rail_style,
            self.model.theme.corner_profile,
            i32::from(self.model.theme.geometry.rail_width_px),
            i32::from(self.model.theme.geometry.island_margin_px),
        )
    }

    /// Synchronize centered `exclusive_zone = -1` overlays (`Omni-Ray` & GTK4 `Micro-OSD`)
    /// with the active docked rail's edge, visibility, and exclusive zone thickness.
    pub(in crate::daemon) fn sync_overlay_rail_clearance(&self) {
        let edge = self.model.snapshot.rail_edge;
        let vis = self.model.snapshot.rail_visible;
        let ez = self.active_rail_exclusive_zone_px();
        self.omniray.sync_rail_clearance(edge, vis, ez);
        self.osd.sync_rail_clearance(edge, vis, ez);
    }
    /// Rebind Layer-Shell surfaces after GDK monitor hotplug or DPMS wake without resurrecting an
    /// intentionally suspended static wallpaper while an external renderer owns the background.
    pub fn handle_monitors_changed(&mut self) {
        let target_mon = gdk4::Display::default().and_then(|d| resolve_primary_gdk_monitor(&d));
        if target_mon.is_some() {
            sync_window_monitor(&self.wallpaper.window, target_mon.as_ref());
            self.rail.sync_monitor(target_mon.as_ref());
            self.rail_tooltip.sync_monitor(target_mon.as_ref());
            // Rebind all secondary overlays/drawers on hotplug so none stay pinned to a vanished monitor.
            for win in [
                &self.quick_deck.window,
                &self.dynamic_island.window,
                &self.notif_drawer.window,
                &self.ai_drawer.window,
                &self.omniray.window,
                &self.osd.window,
                &self.toast.window,
                &self.power.window,
                &self.polkit.window,
            ] {
                sync_window_monitor(win, target_mon.as_ref());
            }
            if !self.wallpaper.renderer_active() {
                if !self.wallpaper.window.is_visible() {
                    self.wallpaper.window.set_visible(true);
                }
                self.wallpaper.window.queue_draw();
            }
            self.rail.set_rail_visible(self.model.snapshot.rail_visible);
            if self.rail.apply_geometry_and_edge(&self.model, false) {
                self.rail.sync_non_strip_from_model(&self.model);
            } else {
                self.rail.sync_from_model(&self.model);
            }
            self.rail.sync_dynamic_offsets();
        }
        self.sync_overlay_rail_clearance();
        if self.is_quick_deck_open() {
            self.quick_deck.update_anchor(&self.model);
            self.quick_deck_anchor_dirty = false;
        } else {
            self.quick_deck_anchor_dirty = true;
        }
        if self.is_dynamic_island_open() {
            self.dynamic_island.update_anchor(&self.model);
            self.dynamic_island_anchor_dirty = false;
        } else {
            self.dynamic_island_anchor_dirty = true;
        }
        if self.is_notif_drawer_open() {
            self.notif_drawer.update_anchor(&self.model);
            self.notif_anchor_dirty = false;
        } else {
            self.notif_anchor_dirty = true;
        }
        if self.is_ai_drawer_open() {
            self.ai_drawer.update_anchor(&self.model);
            self.ai_anchor_dirty = false;
        } else {
            self.ai_anchor_dirty = true;
        }
    }

    pub(in crate::daemon) fn cancel_island_hover_timers(&mut self) {
        let _ = crate::daemon::remove_source_if_live(&mut self.island_hover_open_timer);
        let _ = crate::daemon::remove_source_if_live(&mut self.island_hover_close_timer);
    }

    pub(in crate::daemon) fn sync_compositor_blur_all(&mut self) {
        let blur_on = self.model.theme.elevation.niri_blur_enabled;
        let rail_vis = self.is_rail_open();
        let deck_vis = self.is_quick_deck_open();
        let island_vis = self.is_dynamic_island_open();
        let omni_vis = self.is_omniray_open();
        let notif_vis = self.is_notif_drawer_open();
        let ai_vis = self.is_ai_drawer_open();
        let toast_vis = self.toast.is_active();
        let osd_vis = self.osd.is_active();
        let power_vis = self.is_power_open();
        let polkit_vis = self.is_polkit_open();
        let Some(ref mut mgr) = self.blur_mgr else {
            return;
        };
        let mut dirty = false;
        for win in self.rail.all_windows() {
            if rail_vis && win.is_visible() {
                dirty |= mgr.sync_window_blur_no_flush(win.upcast_ref(), blur_on);
            } else {
                dirty |= mgr.release_window_blur_no_flush(win.upcast_ref());
            }
        }
        for (win, vis) in [
            (&self.quick_deck.window, deck_vis),
            (&self.dynamic_island.window, island_vis),
            (&self.omniray.window, omni_vis),
            (&self.notif_drawer.window, notif_vis),
            (&self.ai_drawer.window, ai_vis),
            (&self.toast.window, toast_vis),
            (&self.osd.window, osd_vis),
            (&self.power.window, power_vis),
            (&self.polkit.window, polkit_vis),
        ] {
            if vis && win.is_visible() {
                dirty |= mgr.sync_window_blur_no_flush(win.upcast_ref(), blur_on);
            } else {
                dirty |= mgr.release_window_blur_no_flush(win.upcast_ref());
            }
        }
        if dirty {
            mgr.flush();
        }
    }
}
