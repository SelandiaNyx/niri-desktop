//! Layer-Shell hotplug binding, double-buffered `KeyboardMode` coalescing, frame-clock-aware
//! deferred offscreen unmap, sibling overlay exclusion, and compositor blur synchronization.
//!
//! Does NOT own `set_surface_visibility` / Studio `Mod+I` ([`super::studio_visibility`]) or
//! polling timers ([`super::timers_and_flush`]).

use std::cell::RefCell;
use std::rc::Rc;
use std::time::{Duration, Instant};

use gtk4::prelude::*;
use gtk4_layer_shell::{KeyboardMode, LayerShell};
use niridesk_ipc::DaemonEvent;

use crate::daemon::ShellCoordinator;
use crate::daemon::reclaim_budget::schedule_coalesced_allocator_trim;
use crate::daemon::stage_rail_bridge::{
    overlay_retire_unrealize_delay, should_unrealize_overlay_on_retire,
};
use crate::surfaces::{
    resolve_primary_gdk_monitor, surface_has_incomplete_frame, surface_is_frame_preparing,
    sync_window_monitor,
};
use crate::wayland_bridge::apply_empty_input_region;

/// Maximum burst-deferral retries (`32 × 96 ms ≈ 3.07 s`) while `surface_burst_active` stays hot.
/// Raising this from `8` (`768 ms`) prevents mid-burst `zwlr_layer_surface_v1` teardown and costly
/// 60 Hz re-map `wl_display_roundtrip()` stalls without adding idle latency (`burst_active` clears
/// 240 ms after the final transition).
const MAX_BURST_UNMAP_RETRIES: u8 = 32;

impl ShellCoordinator {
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
            if !self.wallpaper_external_active {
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
        self.omniray.sync_monitor_placement();
        self.osd.sync_monitor_placement();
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

    pub(in crate::daemon) fn record_surface_transition(&mut self) {
        let now = Instant::now();
        self.surface_burst_active = self
            .last_surface_transition
            .is_some_and(|prev| now.duration_since(prev) < Duration::from_millis(240));
        self.last_surface_transition = Some(now);
    }

    pub(in crate::daemon) fn present_layer_surface(
        &mut self,
        key: &'static str,
        win: &gtk4::ApplicationWindow,
        kb_mode: KeyboardMode,
    ) {
        self.record_surface_transition();
        let next_seq = self
            .surface_unmap_seq
            .get(key)
            .copied()
            .unwrap_or(0)
            .wrapping_add(1);
        self.surface_unmap_seq.insert(key, next_seq);
        self.pending_unmaps.remove(key);
        win.set_opacity(1.0);
        win.set_can_target(true);
        if self.input_region_cleared.remove(key)
            && let Some(surf) = win.surface()
        {
            surf.set_input_region(None);
        }
        let was_visible = win.is_visible();
        if gtk4_layer_shell::is_supported() {
            if !was_visible {
                self.pending_kb_modes.remove(key);
                if win.keyboard_mode() != kb_mode {
                    win.set_keyboard_mode(kb_mode);
                }
            } else {
                // `zwlr_layer_surface_v1.set_keyboard_interactivity` is double-buffered until
                // `wl_surface.commit`; coalesce rapid same-turn toggles to prevent socket EAGAIN
                // and frame-sync stalls. `flush_pending_keyboard_modes` strictly drains `None`
                // releases BEFORE `Exclusive` grabs on the next idle tick so sibling handoffs
                // (e.g., Quick Deck -> Power Menu) never drop `Esc` focus.
                self.pending_kb_modes.insert(key, (win.clone(), kb_mode));
            }
        }
        if !was_visible {
            win.set_visible(true);
            if kb_mode == KeyboardMode::Exclusive {
                win.present();
            }
        }
        win.queue_draw();
    }

    pub(super) fn flush_pending_keyboard_modes(&mut self) {
        self.kb_flush_scheduled = false;
        if !gtk4_layer_shell::is_supported() {
            self.pending_kb_modes.clear();
            return;
        }
        // Strictly release `KeyboardMode::None` BEFORE raising any surface to `OnDemand`/`Exclusive`
        // so HashMap drain order can never strip keyboard focus from a newly opened overlay.
        let mut releases = Vec::new();
        let mut grabs = Vec::new();
        for (_key, (win, mode)) in self.pending_kb_modes.drain() {
            if mode == KeyboardMode::None {
                releases.push((win, mode));
            } else {
                grabs.push((win, mode));
            }
        }
        for (win, mode) in releases.into_iter().chain(grabs) {
            if win.keyboard_mode() != mode {
                win.set_keyboard_mode(mode);
                if win.is_visible() {
                    if mode == KeyboardMode::Exclusive && !win.is_active() {
                        win.present();
                    }
                    win.queue_draw();
                }
            }
        }
    }

    pub(in crate::daemon) fn schedule_keyboard_mode_flush(rc_self: &Rc<RefCell<Self>>) {
        {
            let mut guard = rc_self.borrow_mut();
            if guard.pending_kb_modes.is_empty() || guard.kb_flush_scheduled {
                return;
            }
            guard.kb_flush_scheduled = true;
        }
        let weak = Rc::downgrade(rc_self);
        glib::source::idle_add_local_full(glib::Priority::HIGH, move || {
            if let Some(strong) = weak.upgrade() {
                strong.borrow_mut().flush_pending_keyboard_modes();
            }
            glib::ControlFlow::Break
        });
    }

    /// Release Wayland keyboard grab (`KeyboardMode::None`), pointer input targeting, and visual
    /// opacity in 0ms while deferring `wl_surface` unmap (`schedule_deferred_unmap`) so rapid
    /// multi-surface bursts never trigger `gtk4-layer-shell` `wl_display_roundtrip()` cascades,
    /// overflow the Wayland socket buffer, or destroy a swapchain mid-frame (`GDK_FRAME_PREPARING`).
    pub(in crate::daemon) fn prepare_retire_layer_surface(
        &mut self,
        key: &'static str,
        win: &gtk4::ApplicationWindow,
    ) -> u64 {
        self.prepare_retire_layer_surface_internal(key, win, false)
    }

    pub(in crate::daemon) fn prepare_retire_layer_surface_internal(
        &mut self,
        key: &'static str,
        win: &gtk4::ApplicationWindow,
        preserve_opacity: bool,
    ) -> u64 {
        self.record_surface_transition();
        let next_seq = self
            .surface_unmap_seq
            .get(key)
            .copied()
            .unwrap_or(0)
            .wrapping_add(1);
        self.surface_unmap_seq.insert(key, next_seq);
        if gtk4_layer_shell::is_supported() {
            self.pending_kb_modes
                .insert(key, (win.clone(), KeyboardMode::None));
        }
        crate::surfaces::disarm_window_tooltip_query(win);
        if !preserve_opacity {
            win.set_opacity(0.0);
        }
        next_seq
    }

    pub(in crate::daemon) fn close_sibling_overlays(
        &mut self,
        keep_ns: &str,
    ) -> Vec<(&'static str, u64, gtk4::ApplicationWindow)> {
        self.rail.retire_active_popover();
        self.rail_tooltip.hide_immediately();
        let mut unmaps = Vec::new();
        let candidates: [(&'static str, gtk4::ApplicationWindow); 6] = [
            ("niridesk-omniray", self.omniray.window.clone()),
            ("niridesk-deck", self.quick_deck.window.clone()),
            ("niridesk-island", self.dynamic_island.window.clone()),
            ("niridesk-notifications", self.notif_drawer.window.clone()),
            ("niridesk-ai", self.ai_drawer.window.clone()),
            ("niridesk-power", self.power.window.clone()),
        ];
        for (key, win) in candidates {
            if key == keep_ns || !self.open_interactive.remove(key) {
                continue;
            }
            match key {
                "niridesk-omniray" => self.omniray.animate_close(true),
                "niridesk-deck" => {
                    self.quick_deck.animate_close(true);
                    self.quick_deck.collapse_expanders();
                }
                "niridesk-island" => {
                    self.cancel_island_hover_timers();
                    self.island_open_trigger = None;
                    self.island_opened_at = None;
                    self.dynamic_island.animate_close(true);
                }
                "niridesk-notifications" => self.notif_drawer.animate_close(true),
                "niridesk-ai" => self.ai_drawer.animate_close(true),
                _ => {}
            }
            let seq = self.prepare_retire_layer_surface(key, &win);
            let _ = self.event_tx.send(DaemonEvent::SurfaceVisibilityChanged {
                surface: key.to_string(),
                visible: false,
            });
            unmaps.push((key, seq, win));
        }
        unmaps
    }

    /// Return `true` when `key` is already retired and has an active deferred unmap pending for
    /// its current `surface_unmap_seq` generation.
    pub(in crate::daemon) fn has_pending_unmap(&self, key: &'static str) -> bool {
        let Some(&scheduled_seq) = self.pending_unmaps.get(key) else {
            return false;
        };
        !self.is_surface_key_open(key)
            && self.surface_unmap_seq.get(key).copied() == Some(scheduled_seq)
    }

    pub(in crate::daemon) fn schedule_deferred_unmap(
        rc_self: &Rc<RefCell<Self>>,
        key: &'static str,
        seq: u64,
        win: gtk4::ApplicationWindow,
    ) {
        Self::schedule_deferred_unmap_with_delay(
            rc_self,
            key,
            seq,
            win,
            Duration::from_millis(48),
        );
    }

    pub(in crate::daemon) fn schedule_deferred_unmap_with_delay(
        rc_self: &Rc<RefCell<Self>>,
        key: &'static str,
        seq: u64,
        win: gtk4::ApplicationWindow,
        initial_delay: Duration,
    ) {
        rc_self.borrow_mut().pending_unmaps.insert(key, seq);
        // Defer empty `wl_region` click-through mask to the next main-loop idle turn so tight
        // synchronous toggle bursts never flood `libwayland-client`'s outgoing buffer (`EAGAIN`).
        let weak_idle = Rc::downgrade(rc_self);
        let win_idle = win.clone();
        glib::idle_add_local_once(move || {
            let Some(strong) = weak_idle.upgrade() else {
                return;
            };
            let mut guard = strong.borrow_mut();
            if !guard.is_surface_key_open(key)
                && guard.surface_unmap_seq.get(key).copied() == Some(seq)
                && win_idle.is_visible()
                && guard.input_region_cleared.insert(key)
            {
                apply_empty_input_region(&win_idle);
            }
        });
        Self::schedule_deferred_unmap_step(rc_self, key, seq, win, initial_delay, 0, 0);
    }

    fn schedule_deferred_unmap_step(
        rc_self: &Rc<RefCell<Self>>,
        key: &'static str,
        seq: u64,
        win: gtk4::ApplicationWindow,
        delay: Duration,
        burst_retries: u8,
        frame_wait_retries: u8,
    ) {
        let weak = Rc::downgrade(rc_self);
        glib::timeout_add_local_once(delay, move || {
            let Some(strong) = weak.upgrade() else {
                return;
            };
            let (still_stale, burst_active) = {
                let guard = strong.borrow();
                let stale = !guard.is_surface_key_open(key)
                    && guard.surface_unmap_seq.get(key).copied() == Some(seq);
                let active = guard.surface_burst_active
                    && guard
                        .last_surface_transition
                        .is_some_and(|t| t.elapsed() < Duration::from_millis(240));
                (stale, active)
            };
            if !still_stale {
                let mut guard = strong.borrow_mut();
                if guard.pending_unmaps.get(key).copied() == Some(seq) {
                    guard.pending_unmaps.remove(key);
                }
                return;
            }
            if burst_active && burst_retries < MAX_BURST_UNMAP_RETRIES {
                Self::schedule_deferred_unmap_step(
                    &strong,
                    key,
                    seq,
                    win,
                    Duration::from_millis(96),
                    burst_retries.saturating_add(1),
                    frame_wait_retries,
                );
                return;
            }
            let preparing = surface_is_frame_preparing(&win);
            let incomplete = preparing || surface_has_incomplete_frame(&win);
            let should_wait = if !win.is_mapped() {
                false
            } else if preparing {
                frame_wait_retries < 125
            } else {
                frame_wait_retries < 44 && incomplete
            };
            if should_wait {
                Self::schedule_deferred_unmap_step(
                    &strong,
                    key,
                    seq,
                    win,
                    Duration::from_millis(24),
                    burst_retries,
                    frame_wait_retries.saturating_add(1),
                );
                return;
            }
            if preparing && win.is_mapped() && frame_wait_retries >= 125 {
                tracing::warn!(
                    surface = key,
                    retries = frame_wait_retries,
                    "forcing deferred unmap after GDK_FRAME_PREPARING retry ceiling"
                );
            }
            if gtk4_layer_shell::is_supported() && win.keyboard_mode() != KeyboardMode::None {
                win.set_keyboard_mode(KeyboardMode::None);
            }
            crate::surfaces::disarm_window_tooltip_query(&win);
            win.set_visible(false);
            win.set_opacity(1.0);
            // Leave `can_target` false while unmapped; `present_layer_surface` unconditionally
            // restores `win.set_can_target(true)` before re-mapping so GTK4 never synthesizes
            // crossing events against a detached/null `GdkSurface` (`GDK_IS_SURFACE`).
            let mut guard = strong.borrow_mut();
            if guard.pending_unmaps.get(key).copied() == Some(seq) {
                guard.pending_unmaps.remove(key);
            }
            if guard.input_region_cleared.remove(key)
                && let Some(surf) = win.surface()
            {
                surf.set_input_region(None);
            }
            let residence_policy = guard.residence_policy;
            drop(guard);

            // Reclaim hidden overlay Mesa EGL / Vulkan swapchain / DMA-BUF buffers according to
            // the active `StageUiResidencePolicy` (`UltraLowLatency` keeps primary overlays warm;
            // `BalancedResident` unrealizes after 350ms; `EcoOnDemand` unrealizes after 120ms),
            // deferring teardown while a rapid surface toggle burst is still active.
            if should_unrealize_overlay_on_retire(residence_policy, key) {
                let reclaim_delay = overlay_retire_unrealize_delay(residence_policy);
                Self::schedule_deferred_unrealize_step(
                    &strong,
                    key,
                    seq,
                    win.clone(),
                    reclaim_delay,
                    0,
                );
            }
        });
    }

    fn schedule_deferred_unrealize_step(
        rc_self: &Rc<RefCell<Self>>,
        key: &'static str,
        seq: u64,
        win_reclaim: gtk4::ApplicationWindow,
        delay: Duration,
        burst_retries: u8,
    ) {
        let weak_reclaim = Rc::downgrade(rc_self);
        glib::source::timeout_add_local_full(delay, glib::Priority::LOW, move || {
            let Some(s) = weak_reclaim.upgrade() else {
                return glib::ControlFlow::Break;
            };
            let (should_unrealize, burst_active) = {
                let mut g = s.borrow_mut();
                let ok = should_unrealize_overlay_on_retire(g.residence_policy, key)
                    && !g.is_surface_key_open(key)
                    && g.surface_unmap_seq.get(key).copied() == Some(seq)
                    && !win_reclaim.is_visible()
                    && !win_reclaim.is_mapped()
                    && win_reclaim.is_realized();
                let active = g.surface_burst_active
                    && g.last_surface_transition
                        .is_some_and(|t| t.elapsed() < Duration::from_millis(240));
                if ok && !(active && burst_retries < 6)
                    && let Some(ref mut mgr) = g.blur_mgr
                {
                    mgr.release_window_blur(win_reclaim.upcast_ref());
                }
                (ok, active)
            };
            if should_unrealize && burst_active && burst_retries < 6 {
                Self::schedule_deferred_unrealize_step(
                    &s,
                    key,
                    seq,
                    win_reclaim.clone(),
                    Duration::from_millis(200),
                    burst_retries.saturating_add(1),
                );
                return glib::ControlFlow::Break;
            }
            if should_unrealize {
                let was_gl = crate::wayland_bridge::window_uses_gl_renderer(&win_reclaim);
                WidgetExt::unrealize(&win_reclaim);
                if was_gl {
                    crate::wayland_bridge::schedule_gl_dmabuf_reclaim();
                }
                schedule_coalesced_allocator_trim();
            }
            glib::ControlFlow::Break
        });
    }

    pub(in crate::daemon) fn cancel_island_hover_timers(&mut self) {
        if let Some(src) = self.island_hover_open_timer.take() {
            src.remove();
        }
        if let Some(src) = self.island_hover_close_timer.take() {
            src.remove();
        }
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
        for win in self.rail.all_windows() {
            if rail_vis && win.is_visible() {
                mgr.sync_window_blur(win.upcast_ref(), blur_on);
            } else {
                mgr.release_window_blur(win.upcast_ref());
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
                mgr.sync_window_blur(win.upcast_ref(), blur_on);
            } else {
                mgr.release_window_blur(win.upcast_ref());
            }
        }
    }
}
