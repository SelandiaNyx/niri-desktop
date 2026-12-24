//! Layer-Shell surface presentation/retirement, monitor hotplug reflow, compositor blur
//! synchronization, locale/dirty-surface refresh, and QuickDeck telemetry timer management.
//!
//! ## What This Module Owns
//! - [`ShellCoordinator::set_surface_visibility`] (all interactive overlays, OSD, and Niri-aware
//!   Studio `Mod+I` single-press open/focus/tab-switch/close lifecycle).
//! - Wayland-safe double-buffered `KeyboardMode` coalescing (`present_layer_surface`,
//!   `schedule_keyboard_mode_flush`, `flush_pending_keyboard_modes`).
//! - Frame-clock-aware deferred offscreen unmap + next-idle `wl_region` click-through masks
//!   (`prepare_retire_layer_surface*`, `schedule_deferred_unmap*`) preventing `GDK_FRAME_PREPARING`
//!   swapchain destruction and Wayland socket `EAGAIN` overflows during rapid surface bursts.
//! - Sibling overlay mutual exclusion (`close_sibling_overlays`), compositor blur sync
//!   (`sync_compositor_blur_all`), monitor hotplug binding (`handle_monitors_changed`),
//!   locale surface refresh (`refresh_all_surfaces`, `sync_visible_on_locale_change`),
//!   QuickDeck hardware polling timer (`sync_deck_telemetry_timer`), and coalesced UI refresh flush.
//!
//! ## What This Module Does NOT Own
//! - GTK4 CSS provider compilation/caching or `appearance.json` persistence (`theme_engine`).
//! - `DaemonRequest` / `MonkeyProbe` RPC decoding (`ipc_dispatch`).
//! - Clipboard/Notification/Wallpaper/AI data pipelines (`domain_pipelines`) or `UiEvent` routing.
//!
//! ## Lock & Concurrency Invariants
//! - Runs exclusively on the GTK4 main thread via `Rc<RefCell<ShellCoordinator>>`.
//! - Every `RefCell` mutable borrow MUST be dropped before invoking `schedule_keyboard_mode_flush`,
//!   `schedule_deferred_unmap*`, `sync_deck_telemetry_timer`, or `schedule_deferred_theme_housekeeping`.
//! - `surface_unmap_seq` monotonically bumps on every present and retire per surface namespace so
//!   delayed unmap closures never hide a surface that was re-opened in the meantime.

use std::cell::RefCell;
use std::cmp::Reverse;
use std::rc::Rc;
use std::time::{Duration, Instant};

use gdk4::prelude::DisplayExt;
use gtk4::prelude::*;
use gtk4_layer_shell::{KeyboardMode, LayerShell};
use niridesk_ipc::{DaemonEvent, ShellSurface, StudioTab, SurfaceAction};

use super::stage_rail_bridge::{
    overlay_retire_unrealize_delay, schedule_or_cancel_eco_idle_trim,
    should_unrealize_overlay_on_retire,
};
use super::reclaim_budget::schedule_coalesced_allocator_trim;
use super::theme_engine::schedule_deferred_theme_housekeeping;
use super::{STUDIO_APP_ID, ShellCoordinator};
use crate::state::{BackendCommand, OmniMode};
use crate::surfaces::dynamic_island::IslandOpenTrigger;
use crate::surfaces::{
    resolve_primary_gdk_monitor, surface_has_incomplete_frame, surface_is_frame_preparing,
    sync_window_monitor,
};
use crate::wayland_bridge::apply_empty_input_region;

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

    pub(super) fn record_surface_transition(&mut self) {
        let now = Instant::now();
        self.surface_burst_active = self
            .last_surface_transition
            .is_some_and(|prev| now.duration_since(prev) < Duration::from_millis(240));
        self.last_surface_transition = Some(now);
    }

    pub(super) fn present_layer_surface(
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

    fn flush_pending_keyboard_modes(&mut self) {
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

    pub(super) fn schedule_keyboard_mode_flush(rc_self: &Rc<RefCell<Self>>) {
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
    pub(super) fn prepare_retire_layer_surface(
        &mut self,
        key: &'static str,
        win: &gtk4::ApplicationWindow,
    ) -> u64 {
        self.prepare_retire_layer_surface_internal(key, win, false)
    }

    pub(super) fn prepare_retire_layer_surface_internal(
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

    pub(super) fn close_sibling_overlays(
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
    pub(super) fn has_pending_unmap(&self, key: &'static str) -> bool {
        let Some(&scheduled_seq) = self.pending_unmaps.get(key) else {
            return false;
        };
        !self.is_surface_key_open(key)
            && self.surface_unmap_seq.get(key).copied() == Some(scheduled_seq)
    }

    pub(super) fn schedule_deferred_unmap(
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

    pub(super) fn schedule_deferred_unmap_with_delay(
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
            if burst_active && burst_retries < 8 {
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
            // `BalancedResident` unrealizes after 350ms; `EcoOnDemand` unrealizes after 120ms).
            if should_unrealize_overlay_on_retire(residence_policy, key) {
                let weak_reclaim = Rc::downgrade(&strong);
                let win_reclaim = win.clone();
                let reclaim_delay = overlay_retire_unrealize_delay(residence_policy);
                glib::source::timeout_add_local_full(
                    reclaim_delay,
                    glib::Priority::LOW,
                    move || {
                        let Some(s) = weak_reclaim.upgrade() else {
                            return glib::ControlFlow::Break;
                        };
                        let should_unrealize = {
                            let mut g = s.borrow_mut();
                            let ok = should_unrealize_overlay_on_retire(g.residence_policy, key)
                                && !g.is_surface_key_open(key)
                                && g.surface_unmap_seq.get(key).copied() == Some(seq)
                                && !win_reclaim.is_visible()
                                && !win_reclaim.is_mapped()
                                && win_reclaim.is_realized();
                            if ok && let Some(ref mut mgr) = g.blur_mgr {
                                mgr.release_window_blur(win_reclaim.upcast_ref());
                            }
                            ok
                        };
                        if should_unrealize {
                            let was_gl =
                                crate::wayland_bridge::window_uses_gl_renderer(&win_reclaim);
                            WidgetExt::unrealize(&win_reclaim);
                            if was_gl {
                                crate::wayland_bridge::schedule_gl_dmabuf_reclaim();
                            }
                            schedule_coalesced_allocator_trim();
                        }
                        glib::ControlFlow::Break
                    },
                );
            }
        });
    }

    pub(super) fn cancel_island_hover_timers(&mut self) {
        if let Some(src) = self.island_hover_open_timer.take() {
            src.remove();
        }
        if let Some(src) = self.island_hover_close_timer.take() {
            src.remove();
        }
    }

    pub(super) fn sync_compositor_blur_all(&mut self) {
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

    /// Synchronize every constructed surface to the active `UiLocale` & `ShellModel`.
    pub fn refresh_all_surfaces(&mut self) {
        let loc = self.model.locale();
        self.wallpaper.set_locale(loc);
        self.rail.sync_from_model(&self.model);
        self.rail_tray_dirty = false;
        self.quick_deck.sync_from_model(&self.model);
        self.quick_deck_dirty = false;
        self.dynamic_island.sync_from_model(&self.model);
        self.dynamic_island_dirty = false;
        self.omniray.refresh_results(&self.model);
        self.omniray_clip_dirty = false;
        self.omniray_locale_dirty = false;
        self.notif_drawer.sync_from_model(&self.model);
        self.notif_drawer_dirty = false;
        self.ai_drawer.sync_from_model(&self.model);
        self.ai_drawer_dirty = false;
        self.power.set_locale(loc);
        self.power_locale_dirty = false;
        self.polkit.set_locale(loc);
        self.polkit_locale_dirty = false;
        self.passkey.set_locale(loc);
        self.passkey_locale_dirty = false;
        self.osd.set_locale(loc);
        self.toast.set_locale(loc);
    }

    /// Synchronize only currently visible surfaces immediately and mark hidden overlays dirty so
    /// their GTK widget trees are refreshed lazily right before mapping.
    pub(super) fn sync_visible_on_locale_change(&mut self) {
        let loc = self.model.locale();
        self.wallpaper.set_locale(loc);
        self.rail.sync_from_model(&self.model);
        self.osd.set_locale(loc);
        self.toast.set_locale(loc);

        if self.is_quick_deck_open() {
            self.quick_deck.sync_from_model(&self.model);
            self.quick_deck_dirty = false;
        } else {
            self.quick_deck_dirty = true;
        }
        if self.is_dynamic_island_open() {
            self.dynamic_island.sync_from_model(&self.model);
            self.dynamic_island_dirty = false;
        } else {
            self.dynamic_island_dirty = true;
        }
        if self.is_omniray_open() {
            self.omniray.refresh_results(&self.model);
            self.omniray_locale_dirty = false;
        } else {
            self.omniray_locale_dirty = true;
        }
        if self.is_notif_drawer_open() {
            self.notif_drawer.sync_from_model(&self.model);
            self.notif_drawer_dirty = false;
        } else {
            self.notif_drawer_dirty = true;
        }
        if self.is_ai_drawer_open() {
            self.ai_drawer.sync_from_model(&self.model);
            self.ai_drawer_dirty = false;
        } else {
            self.ai_drawer_dirty = true;
        }
        if self.is_power_open() {
            self.power.set_locale(loc);
            self.power_locale_dirty = false;
        } else {
            self.power_locale_dirty = true;
        }
        if self.is_polkit_open() {
            self.polkit.set_locale(loc);
            self.polkit_locale_dirty = false;
        } else {
            self.polkit_locale_dirty = true;
        }
        if self.is_passkey_open() {
            self.passkey.set_locale(loc);
            self.passkey_locale_dirty = false;
        } else {
            self.passkey_locale_dirty = true;
        }
    }

    fn apply_omniray_visibility(
        &mut self,
        mode: OmniMode,
        target_open: bool,
    ) -> Option<(&'static str, u64, gtk4::ApplicationWindow, Duration)> {
        let win = self.omniray.window.clone();
        let fast = self.model.ephemeral || self.model.theme.reduced_motion;
        if target_open {
            self.omniray.set_mode_and_reset_query(mode, true);
            self.omniray.refresh_results(&self.model);
            self.omniray_locale_dirty = false;
            self.present_layer_surface("niridesk-omniray", &win, KeyboardMode::Exclusive);
            self.omniray.animate_open(fast);
            self.omniray.grab_initial_focus();
            None
        } else {
            self.omniray.animate_close(fast);
            let seq = self.prepare_retire_layer_surface_internal("niridesk-omniray", &win, !fast);
            let delay = if fast {
                Duration::from_millis(48)
            } else {
                Duration::from_millis(135)
            };
            Some(("niridesk-omniray", seq, win, delay))
        }
    }

    /// Find an active `niridesk-studio` Niri window (matching `STUDIO_APP_ID` across any workspace,
    /// preferring an already-focused window or the lowest window id for deterministic selection).
    fn find_studio_window(&self) -> Option<niridesk_sys::NiriWindow> {
        self.model
            .niri
            .windows
            .values()
            .filter(|w| {
                w.app_id
                    .as_deref()
                    .is_some_and(|id| id.eq_ignore_ascii_case(STUDIO_APP_ID))
            })
            .max_by_key(|w| (w.is_focused, Reverse(w.id)))
            .cloned()
    }

    /// Synchronously release pending Wayland keyboard grabs (`KeyboardMode::None`) and clear
    /// pointer input masks for retired overlays right before focusing an external window like
    /// Studio, without forcing an immediate swapchain unmap (`GDK_FRAME_PREPARING`).
    fn flush_retired_overlays_for_external_focus(&mut self) {
        self.flush_pending_keyboard_modes();
        let overlay_windows: [(&'static str, gtk4::ApplicationWindow); 6] = [
            ("niridesk-omniray", self.omniray.window.clone()),
            ("niridesk-deck", self.quick_deck.window.clone()),
            ("niridesk-island", self.dynamic_island.window.clone()),
            ("niridesk-notifications", self.notif_drawer.window.clone()),
            ("niridesk-ai", self.ai_drawer.window.clone()),
            ("niridesk-power", self.power.window.clone()),
        ];
        for (key, win) in overlay_windows {
            if !self.is_surface_key_open(key)
                && win.is_visible()
                && self.input_region_cleared.insert(key)
            {
                apply_empty_input_region(&win);
            }
        }
        if gtk4_layer_shell::is_supported()
            && let Some(display) = gdk4::Display::default()
        {
            DisplayExt::flush(&display);
        }
    }

    /// Open or focus NiriDesk Studio and deep-jump directly to `(tab, card_id)`.
    pub fn open_studio_card(
        rc_self: &Rc<RefCell<Self>>,
        tab: StudioTab,
        card_id: String,
        spawn_studio_process: bool,
    ) -> bool {
        let sibling_unmaps = {
            let mut this = rc_self.borrow_mut();
            let sibling_unmaps = this.close_sibling_overlays("niridesk-studio");
            this.flush_retired_overlays_for_external_focus();

            // Forward `--tab <slug> --card <id>` even when Studio is already running on the
            // current or another Niri workspace, then emit `FocusWindow` so the backend awaits
            // D-Bus command-line handoff and brings Studio into focus on the target card.
            if spawn_studio_process {
                this.backend.send(BackendCommand::OpenStudioCard { tab, card_id });
            }
            if !this.model.ephemeral
                && this.model.niri.connected
                && let Some(w) = this.find_studio_window()
            {
                this.backend.send(BackendCommand::FocusWindow(w.id));
            }

            this.studio_logical_open = true;
            this.open_interactive.insert("niridesk-studio".to_string());
            this.sync_snapshot_surfaces();
            let _ = this.event_tx.send(DaemonEvent::SurfaceVisibilityChanged {
                surface: "niridesk-studio".to_string(),
                visible: true,
            });
            sibling_unmaps
        };
        for (key, seq, win) in sibling_unmaps {
            Self::schedule_deferred_unmap(rc_self, key, seq, win);
        }
        schedule_or_cancel_eco_idle_trim(rc_self);
        true
    }

    /// Open, close, or toggle any interactive or OSD surface cleanly.
    pub fn set_surface_visibility(
        rc_self: &Rc<RefCell<Self>>,
        surface: &ShellSurface,
        action: SurfaceAction,
        spawn_studio_process: bool,
    ) -> bool {
        let mut this = rc_self.borrow_mut();

        if let ShellSurface::Osd(payload) = surface {
            if matches!(action, SurfaceAction::Close) {
                this.osd.hide_immediately();
                this.sync_compositor_blur_all();
                return false;
            }
            this.present_osd(payload);
            this.sync_compositor_blur_all();
            let _ = this.event_tx.send(DaemonEvent::OsdTriggered(payload.clone()));
            return true;
        }

        // Special single-press Studio lifecycle handling (`Mod+I`) inspecting live `NiriLiveState`!
        if let ShellSurface::Studio(tab_opt) = surface {
            let studio_win = this.find_studio_window();
            let opening_or_focusing = match action {
                SurfaceAction::Close => false,
                SurfaceAction::Open => true,
                SurfaceAction::Toggle => {
                    if !this.model.ephemeral && spawn_studio_process && this.model.niri.connected {
                        match &studio_win {
                            None => true,
                            Some(w) if !w.is_focused => true,
                            Some(_) => tab_opt.is_some(),
                        }
                    } else {
                        !this.open_interactive.contains("niridesk-studio")
                    }
                }
            };
            let sibling_unmaps = if opening_or_focusing {
                let unmaps = this.close_sibling_overlays("niridesk-studio");
                this.flush_retired_overlays_for_external_focus();
                unmaps
            } else {
                Vec::new()
            };

            let target_open =
                if !this.model.ephemeral && spawn_studio_process && this.model.niri.connected {
                    match action {
                        SurfaceAction::Close => {
                            if let Some(ref w) = studio_win {
                                this.backend.send(BackendCommand::CloseWindow(w.id));
                            } else {
                                this.backend.send(BackendCommand::CloseStudio);
                            }
                            false
                        }
                        SurfaceAction::Open => {
                            if let Some(ref w) = studio_win {
                                if spawn_studio_process && tab_opt.is_some() {
                                    this.backend.send(BackendCommand::OpenStudio(*tab_opt));
                                }
                                this.backend.send(BackendCommand::FocusWindow(w.id));
                            } else if spawn_studio_process {
                                this.backend.send(BackendCommand::OpenStudio(*tab_opt));
                            }
                            true
                        }
                        SurfaceAction::Toggle => match studio_win {
                            None => {
                                // Absent on Niri -> 1st press ALWAYS opens Studio immediately!
                                if spawn_studio_process {
                                    this.backend.send(BackendCommand::OpenStudio(*tab_opt));
                                }
                                true
                            }
                            Some(w) if !w.is_focused => {
                                // Present & unfocused -> focus its Niri window (& switch tab if requested)
                                if spawn_studio_process && tab_opt.is_some() {
                                    this.backend.send(BackendCommand::OpenStudio(*tab_opt));
                                }
                                this.backend.send(BackendCommand::FocusWindow(w.id));
                                true
                            }
                            Some(w) => {
                                if let Some(tab) = *tab_opt {
                                    // Present & focused with specific tab -> switch tab & keep focused
                                    if spawn_studio_process {
                                        this.backend.send(BackendCommand::OpenStudio(Some(tab)));
                                    }
                                    this.backend.send(BackendCommand::FocusWindow(w.id));
                                    true
                                } else {
                                    // Present & focused with `tab == None` -> close gracefully via Niri window close
                                    this.backend.send(BackendCommand::CloseWindow(w.id));
                                    false
                                }
                            }
                        },
                    }
                } else {
                    let currently_open = this.open_interactive.contains("niridesk-studio");
                    let open_next = match action {
                        SurfaceAction::Open => true,
                        SurfaceAction::Close => false,
                        SurfaceAction::Toggle => !currently_open,
                    };
                    if spawn_studio_process {
                        if open_next {
                            this.backend.send(BackendCommand::OpenStudio(*tab_opt));
                        } else {
                            this.backend.send(BackendCommand::CloseStudio);
                        }
                    } else if !open_next {
                        this.backend.send(BackendCommand::CloseStudio);
                    }
                    open_next
                };

            this.studio_logical_open = target_open;
            if target_open {
                this.open_interactive.insert("niridesk-studio".to_string());
            } else {
                this.open_interactive.remove("niridesk-studio");
                this.studio_seen_on_niri = false;
            }
            this.sync_snapshot_surfaces();
            let _ = this.event_tx.send(DaemonEvent::SurfaceVisibilityChanged {
                surface: "niridesk-studio".to_string(),
                visible: target_open,
            });
            drop(this);
            for (key, seq, win) in sibling_unmaps {
                Self::schedule_deferred_unmap(rc_self, key, seq, win);
            }
            schedule_or_cancel_eco_idle_trim(rc_self);
            return target_open;
        }

        let ns = surface.namespace().to_string();
        let currently_open = this.open_interactive.contains(&ns);

        let target_open = match action {
            SurfaceAction::Open => true,
            SurfaceAction::Close => false,
            SurfaceAction::Toggle => {
                if ns == "niridesk-omniray" && currently_open {
                    let req_mode = match surface {
                        ShellSurface::Clipboard => OmniMode::Clipboard,
                        _ => OmniMode::Apps,
                    };
                    if this.omniray.current_mode() != req_mode {
                        this.omniray.set_mode_and_reset_query(req_mode, true);
                        this.omniray.refresh_results(&this.model);
                        this.omniray.grab_initial_focus();
                        return true;
                    }
                }
                !currently_open
            }
        };

        let sibling_unmaps = if target_open
            && matches!(
                surface,
                ShellSurface::Launcher
                    | ShellSurface::Clipboard
                    | ShellSurface::QuickDeck
                    | ShellSurface::DynamicIsland
                    | ShellSurface::AiDrawer
                    | ShellSurface::Notifications
                    | ShellSurface::PowerMenu
            ) {
            this.close_sibling_overlays(&ns)
        } else {
            Vec::new()
        };

        if target_open {
            this.open_interactive.insert(ns.clone());
        } else {
            this.open_interactive.remove(&ns);
        }

        let mut pending_unmap: Option<(&'static str, u64, gtk4::ApplicationWindow, Duration)> =
            None;

        match surface {
            ShellSurface::Launcher => {
                pending_unmap = this.apply_omniray_visibility(OmniMode::Apps, target_open);
            }
            ShellSurface::Clipboard => {
                pending_unmap = this.apply_omniray_visibility(OmniMode::Clipboard, target_open);
            }
            ShellSurface::QuickDeck => {
                let win = this.quick_deck.window.clone();
                let reduced = this.model.theme.reduced_motion;
                if target_open {
                    if this.quick_deck_anchor_dirty {
                        this.quick_deck.update_anchor(&this.model);
                        this.quick_deck_anchor_dirty = false;
                    }
                    if this.model.brightness_available {
                        this.model.snapshot.brightness_percent =
                            this.backend.brightness.get_percent();
                    }
                    this.quick_deck.collapse_expanders();
                    this.quick_deck.sync_from_model(&this.model);
                    this.quick_deck_dirty = false;
                    if !this.model.ephemeral
                        && this
                            .last_deck_hw_sample
                            .is_none_or(|t| t.elapsed() >= Duration::from_millis(500))
                    {
                        this.last_deck_hw_sample = Some(Instant::now());
                        this.backend.send(BackendCommand::SampleHardwareOnce);
                        this.backend.send(BackendCommand::RefreshMpris);
                    }
                    this.maybe_refresh_wireless_batteries(Duration::from_millis(500));
                    this.present_layer_surface("niridesk-deck", &win, KeyboardMode::Exclusive);
                    this.quick_deck.animate_open(reduced);
                    this.quick_deck.grab_initial_focus();
                } else {
                    this.quick_deck.animate_close(reduced);
                    if reduced {
                        this.quick_deck.collapse_expanders();
                    }
                    let seq =
                        this.prepare_retire_layer_surface_internal("niridesk-deck", &win, !reduced);
                    let delay = if reduced {
                        Duration::from_millis(48)
                    } else {
                        Duration::from_millis(165)
                    };
                    pending_unmap = Some(("niridesk-deck", seq, win, delay));
                }
            }
            ShellSurface::DynamicIsland => {
                let win = this.dynamic_island.window.clone();
                let fast = this.model.ephemeral || this.model.theme.reduced_motion;
                this.cancel_island_hover_timers();
                if target_open {
                    let trigger = this
                        .island_open_trigger
                        .unwrap_or(IslandOpenTrigger::PinnedClick);
                    this.island_open_trigger = Some(trigger);
                    this.island_opened_at = Some(Instant::now());
                    if this.dynamic_island_anchor_dirty {
                        this.dynamic_island.update_anchor(&this.model);
                        this.dynamic_island_anchor_dirty = false;
                    }
                    this.dynamic_island.sync_from_model(&this.model);
                    this.dynamic_island_dirty = false;
                    if !this.model.ephemeral {
                        this.backend.send(BackendCommand::RefreshMprisPlayers);
                    }
                    let kb_mode = match trigger {
                        IslandOpenTrigger::Hover => KeyboardMode::OnDemand,
                        IslandOpenTrigger::PinnedClick => KeyboardMode::Exclusive,
                    };
                    this.present_layer_surface("niridesk-island", &win, kb_mode);
                    this.dynamic_island.animate_open(fast);
                    if kb_mode == KeyboardMode::Exclusive {
                        this.dynamic_island.grab_initial_focus();
                    }
                } else {
                    this.island_open_trigger = None;
                    this.island_opened_at = None;
                    this.dynamic_island.animate_close(fast);
                    let seq = this.prepare_retire_layer_surface_internal(
                        "niridesk-island",
                        &win,
                        !fast,
                    );
                    let delay = if fast {
                        Duration::from_millis(48)
                    } else {
                        Duration::from_millis(135)
                    };
                    pending_unmap = Some(("niridesk-island", seq, win, delay));
                }
            }
            ShellSurface::AiDrawer => {
                let win = this.ai_drawer.window.clone();
                let fast = this.model.ephemeral || this.model.theme.reduced_motion;
                if target_open {
                    if this.ai_anchor_dirty {
                        this.ai_drawer.update_anchor(&this.model);
                        this.ai_anchor_dirty = false;
                    }
                    if this.ai_drawer_dirty {
                        this.ai_drawer.sync_from_model(&this.model);
                        this.ai_drawer_dirty = false;
                    }
                    this.present_layer_surface("niridesk-ai", &win, KeyboardMode::Exclusive);
                    this.ai_drawer.animate_open(fast);
                    this.ai_drawer.grab_initial_focus();
                } else {
                    this.ai_drawer.animate_close(fast);
                    let seq =
                        this.prepare_retire_layer_surface_internal("niridesk-ai", &win, !fast);
                    let delay = if fast {
                        Duration::from_millis(48)
                    } else {
                        Duration::from_millis(155)
                    };
                    pending_unmap = Some(("niridesk-ai", seq, win, delay));
                }
            }
            ShellSurface::Notifications => {
                let win = this.notif_drawer.window.clone();
                let fast = this.model.ephemeral || this.model.theme.reduced_motion;
                if target_open {
                    if this.notif_anchor_dirty {
                        this.notif_drawer.update_anchor(&this.model);
                        this.notif_anchor_dirty = false;
                    }
                    let had_unread = this.model.snapshot.unread_notifications > 0;
                    if had_unread {
                        let _ = this.model.store.mark_all_notifications_read();
                        this.model.snapshot.unread_notifications = 0;
                        this.rail
                            .sync_notification_badge(0, this.model.snapshot.dnd_enabled);
                        this.sync_stage_rail_if_changed();
                    }
                    if this.notif_drawer_dirty || had_unread {
                        this.notif_drawer_dirty = false;
                        this.notif_drawer.sync_from_model(&this.model);
                    } else {
                        this.notif_drawer.sync_header_only(&this.model);
                    }
                    this.present_layer_surface(
                        "niridesk-notifications",
                        &win,
                        KeyboardMode::Exclusive,
                    );
                    this.notif_drawer.animate_open(fast);
                    this.notif_drawer.grab_initial_focus();
                } else {
                    this.notif_drawer.animate_close(fast);
                    let seq = this.prepare_retire_layer_surface_internal(
                        "niridesk-notifications",
                        &win,
                        !fast,
                    );
                    let delay = if fast {
                        Duration::from_millis(48)
                    } else {
                        Duration::from_millis(155)
                    };
                    pending_unmap = Some(("niridesk-notifications", seq, win, delay));
                }
            }
            ShellSurface::PowerMenu => {
                let win = this.power.window.clone();
                if target_open {
                    if this.power_locale_dirty {
                        this.power.set_locale(this.model.locale());
                        this.power_locale_dirty = false;
                    }
                    this.power.reset_state();
                    this.present_layer_surface("niridesk-power", &win, KeyboardMode::Exclusive);
                    this.power.grab_initial_focus();
                } else {
                    let seq = this.prepare_retire_layer_surface("niridesk-power", &win);
                    pending_unmap = Some(("niridesk-power", seq, win, Duration::from_millis(48)));
                }
            }
            ShellSurface::Studio(_) | ShellSurface::Osd(_) => {}
        }

        this.sync_snapshot_surfaces();
        if matches!(surface, ShellSurface::DynamicIsland)
            || sibling_unmaps.iter().any(|(k, _, _)| *k == "niridesk-island")
        {
            this.rail.sync_from_model(&this.model);
            this.sync_stage_rail_if_changed();
        }
        this.sync_compositor_blur_all();
        let _ = this.event_tx.send(DaemonEvent::SurfaceVisibilityChanged {
            surface: ns,
            visible: target_open,
        });

        let need_deck_timer = !this.model.ephemeral
            && (this.is_quick_deck_open()
                || (this.is_rail_open() && this.model.snapshot.rail_show_telemetry));
        let all_interactive_closed = !target_open && this.open_interactive.is_empty();
        if all_interactive_closed {
            this.idle_theme_trim_scheduled = true;
        }
        drop(this);

        Self::schedule_keyboard_mode_flush(rc_self);
        for (sib_key, sib_seq, sib_win) in sibling_unmaps {
            Self::schedule_deferred_unmap(rc_self, sib_key, sib_seq, sib_win);
        }
        if let Some((key, seq, win, delay)) = pending_unmap {
            Self::schedule_deferred_unmap_with_delay(rc_self, key, seq, win, delay);
        }
        Self::sync_deck_telemetry_timer(rc_self, need_deck_timer);
        if all_interactive_closed {
            schedule_deferred_theme_housekeeping(rc_self);
        }
        schedule_or_cancel_eco_idle_trim(rc_self);
        target_open
    }

    pub(super) fn sync_deck_telemetry_timer(rc_self: &Rc<RefCell<Self>>, active: bool) {
        let mut this = rc_self.borrow_mut();
        if !active || this.model.ephemeral {
            if let Some(src) = this.deck_telemetry_timer.take() {
                src.remove();
            }
            return;
        }
        if this.deck_telemetry_timer.is_some() {
            return;
        }

        let weak = Rc::downgrade(rc_self);
        let src = glib::timeout_add_local(Duration::from_millis(1500), move || {
            let Some(strong) = weak.upgrade() else {
                return glib::ControlFlow::Break;
            };
            let mut guard = strong.borrow_mut();
            if guard.model.ephemeral
                || (!guard.is_quick_deck_open()
                    && !(guard.is_rail_open() && guard.model.snapshot.rail_show_telemetry))
            {
                guard.deck_telemetry_timer = None;
                return glib::ControlFlow::Break;
            }
            guard.backend.send(BackendCommand::SampleHardwareOnce);
            glib::ControlFlow::Continue
        });
        this.deck_telemetry_timer = Some(src);
    }

    /// Lightweight `2s` progress sync timer updating the collapsed Stage rail's 1%-quantized media
    /// micro-progress bar ONLY while media is actively playing with a known duration (`0%` idle CPU).
    pub(super) fn sync_island_rail_progress_timer(rc_self: &Rc<RefCell<Self>>, active: bool) {
        let mut this = rc_self.borrow_mut();
        if !active || this.model.ephemeral {
            if let Some(src) = this.island_rail_progress_timer.take() {
                src.remove();
            }
            return;
        }
        if this.island_rail_progress_timer.is_some() {
            return;
        }
        let weak = Rc::downgrade(rc_self);
        let src = glib::timeout_add_local(Duration::from_secs(2), move || {
            let Some(strong) = weak.upgrade() else {
                return glib::ControlFlow::Break;
            };
            let mut guard = strong.borrow_mut();
            let still_playing = !guard.model.ephemeral
                && guard.is_rail_open()
                && guard.model.mpris.as_ref().is_some_and(|t| {
                    t.status == niridesk_sys::MprisPlaybackStatus::Playing
                        && t.length_us.is_some_and(|l| l > 0)
                });
            if !still_playing {
                guard.island_rail_progress_timer = None;
                return glib::ControlFlow::Break;
            }
            guard.sync_stage_rail_if_changed();
            glib::ControlFlow::Continue
        });
        this.island_rail_progress_timer = Some(src);
    }

    /// Flush deferred rail tray, Stage rail state, notification drawer, and Omni-Ray clipboard refreshes.
    pub fn flush_pending_ui_refreshes(&mut self) {
        if self.rail_tray_dirty {
            self.rail_tray_dirty = false;
            self.rail.sync_tray_only(&self.model);
        }
        if self.stage_rail_dirty {
            self.stage_rail_dirty = false;
            self.sync_stage_rail_if_changed();
        }
        if self.notif_drawer_dirty && self.is_surface_key_open("niridesk-notifications") {
            self.notif_drawer_dirty = false;
            self.notif_drawer.sync_from_model(&self.model);
        }
        if self.omniray_clip_dirty {
            self.omniray_clip_dirty = false;
            if self.is_surface_key_open("niridesk-omniray")
                && self.omniray.current_mode() == OmniMode::Clipboard
            {
                self.omniray.refresh_results(&self.model);
            }
        }
    }
}

pub(super) fn schedule_coalesced_ui_flush(rc_coord: &Rc<RefCell<ShellCoordinator>>) {
    {
        let mut guard = rc_coord.borrow_mut();
        let need_notif =
            guard.notif_drawer_dirty && guard.is_surface_key_open("niridesk-notifications");
        if (!need_notif
            && !guard.omniray_clip_dirty
            && !guard.rail_tray_dirty
            && !guard.stage_rail_dirty)
            || guard.ui_flush_scheduled
        {
            return;
        }
        guard.ui_flush_scheduled = true;
    }
    let weak = Rc::downgrade(rc_coord);
    glib::timeout_add_local_once(Duration::from_millis(12), move || {
        if let Some(strong) = weak.upgrade() {
            let mut guard = strong.borrow_mut();
            guard.ui_flush_scheduled = false;
            guard.flush_pending_ui_refreshes();
        }
    });
}
