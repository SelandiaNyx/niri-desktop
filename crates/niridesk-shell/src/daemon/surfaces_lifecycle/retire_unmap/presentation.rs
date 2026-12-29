//! Layer-Shell surface presentation, double-buffered `KeyboardMode` coalescing, retirement
//! preparation, and sibling overlay mutual exclusion.
//!
//! Does NOT schedule deferred unmap / unrealize timers ([`super::deferred_unmap`]) or handle
//! monitor hotplug / compositor blur ([`super::hotplug_blur`]).

use std::cell::RefCell;
use std::rc::Rc;
use std::time::{Duration, Instant};

use gtk4::prelude::*;
use gtk4_layer_shell::{KeyboardMode, LayerShell};
use niridesk_ipc::DaemonEvent;

use crate::daemon::ShellCoordinator;

use super::policy::{is_within_burst_window, next_surface_seq, partition_keyboard_mode_updates};

/// Whether pre-unmap retirement should emit `win.set_opacity(0.0)` for immediate visual hiding.
///
/// Skipping `set_opacity(0.0)` when the window is already hidden/unmapped, during an active
/// transition burst, or while a Wayland frame is still in flight avoids scheduling a new
/// `GDK_FRAME_PREPARING` paint cycle and extra socket traffic during teardown.
pub(super) const fn should_apply_retire_opacity(
    preserve_opacity: bool,
    is_visible: bool,
    is_mapped: bool,
    burst_active: bool,
    has_incomplete_frame: bool,
) -> bool {
    !preserve_opacity && is_visible && is_mapped && !burst_active && !has_incomplete_frame
}

/// Rate-limit actual Wayland mode changes, not every transition inside the
/// longer unmap grace period. A human switching panels after a quiet frame
/// must get the keyboard mode into the *same* commit as the reveal. Otherwise
/// a compositor waiting for visible damage may never present the second frame.
pub(super) const fn keyboard_mode_flush_delay_ms(since_flush: Option<Duration>) -> u64 {
    match since_flush {
        Some(age) if age.as_millis() < 16 => 16 - age.as_millis() as u64,
        _ => 0,
    }
}

impl ShellCoordinator {
    pub(in crate::daemon) fn record_surface_transition(&mut self) {
        let now = Instant::now();
        self.surface_burst_active =
            is_within_burst_window(self.last_surface_transition.map(|prev| now.duration_since(prev)));
        self.last_surface_transition = Some(now);
    }

    pub(in crate::daemon) fn present_layer_surface(
        &mut self,
        key: &'static str,
        win: &gtk4::ApplicationWindow,
        kb_mode: KeyboardMode,
    ) {
        if key == "niridesk-omniray" {
            self.model.paste.open(&self.model.niri);
        } else if kb_mode != KeyboardMode::None {
            self.model.paste.cancel();
        }
        self.record_surface_transition();
        let next_seq = next_surface_seq(self.surface_unmap_seq.get(key).copied());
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
        if crate::wayland_bridge::layer_shell_supported() {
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
            // Layer-shell `KeyboardMode::Exclusive` + `wl_surface.commit` grants focus directly;
            // calling `win.present()` on a layer-shell surface triggers GTK4's synchronous
            // `xdg_activation_v1` `wl_display_dispatch_queue()` roundtrip (`serial=0`), which can
            // deadlock indefinitely waiting on `xdg_activation_token_v1.done` (GTK 4.24 + Niri 26.04).
            if kb_mode == KeyboardMode::Exclusive && !crate::wayland_bridge::layer_shell_supported() {
                win.present();
            }
            // Only queue a draw on the hidden -> visible transition; already-mapped surfaces
            // coalesce redraws naturally via state updates and `flush_pending_keyboard_modes`.
            win.queue_draw();
        }
    }

    pub(in crate::daemon::surfaces_lifecycle) fn flush_pending_keyboard_modes(&mut self) {
        // A manual drain (e.g. switching to Studio) supersedes the queued
        // callback. The scheduled path removes its own handle before entering.
        crate::daemon::remove_source_if_live(&mut self.kb_flush_timer);
        if !crate::wayland_bridge::layer_shell_supported() {
            self.pending_kb_modes.clear();
            return;
        }
        // Strictly release `KeyboardMode::None` BEFORE raising any surface to `OnDemand`/`Exclusive`
        // so HashMap drain order can never strip keyboard focus from a newly opened overlay.
        let ordered = partition_keyboard_mode_updates(self.pending_kb_modes.drain().map(|(_, v)| v));
        for (win, mode) in ordered {
            if win.keyboard_mode() != mode {
                self.last_kb_flush = Some(Instant::now());
                win.set_keyboard_mode(mode);
                if win.is_mapped() {
                    // The layer request is double buffered. The old frame may
                    // have committed the reveal/input region before our 16 ms
                    // coalescer runs. With reduced motion there is then no next
                    // frame to publish the keyboard handoff. Drive one GDK
                    // frame per *changed* mode, including releases in a burst.
                    // Never commit GTK's wl_surface directly or call present().
                    win.queue_draw();
                    if let Some(clock) = win.frame_clock() {
                        clock.request_phase(gdk4::FrameClockPhase::AFTER_PAINT);
                    }
                }
            }
        }
    }

    pub(in crate::daemon) fn schedule_keyboard_mode_flush(rc_self: &Rc<RefCell<Self>>) {
        let mut guard = rc_self.borrow_mut();
        if guard.pending_kb_modes.is_empty() || guard.kb_flush_timer.is_some() {
            return;
        }
        let delay = keyboard_mode_flush_delay_ms(guard.last_kb_flush.map(|t| t.elapsed()));
        let weak = Rc::downgrade(rc_self);
        // HIGH_IDLE runs before GTK's redraw priority. Coalesce all updates from
        // the current turn and cap the wire rate during synthetic toggle bursts.
        let drain = move || {
            if let Some(strong) = weak.upgrade() {
                let mut guard = strong.borrow_mut();
                guard.kb_flush_timer = None;
                guard.flush_pending_keyboard_modes();
            }
            glib::ControlFlow::Break
        };
        guard.kb_flush_timer = Some(if delay == 0 {
            glib::source::idle_add_local_full(glib::Priority::HIGH_IDLE, drain)
        } else {
            glib::source::timeout_add_local_full(
                Duration::from_millis(delay), glib::Priority::HIGH_IDLE, drain,
            )
        });
    }

    /// Release Wayland keyboard grab (`KeyboardMode::None`), pointer input targeting, and
    /// (when idle and frame-complete) visual opacity in 0ms while deferring `wl_surface` unmap
    /// (`schedule_deferred_unmap`) so rapid multi-surface bursts never trigger `gtk4-layer-shell`
    /// `wl_display_roundtrip()` cascades, overflow the Wayland socket buffer, or destroy a
    /// swapchain mid-frame (`GDK_FRAME_PREPARING`).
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
        let next_seq = next_surface_seq(self.surface_unmap_seq.get(key).copied());
        self.surface_unmap_seq.insert(key, next_seq);
        if crate::wayland_bridge::layer_shell_supported() {
            self.pending_kb_modes
                .insert(key, (win.clone(), KeyboardMode::None));
        }
        crate::surfaces::disarm_window_tooltip_query(win);
        if should_apply_retire_opacity(
            preserve_opacity,
            win.is_visible(),
            win.is_mapped(),
            self.surface_burst_active,
            crate::surfaces::surface_has_incomplete_frame(win),
        ) {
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
}

#[cfg(test)]
mod tests {
    use super::{keyboard_mode_flush_delay_ms, should_apply_retire_opacity};

    #[test]
    fn keyboard_mode_flush_coalesces_one_frame_only_during_bursts() {
        assert_eq!(keyboard_mode_flush_delay_ms(None), 0);
        assert_eq!(keyboard_mode_flush_delay_ms(Some(std::time::Duration::ZERO)), 16);
    }

    #[test]
    fn retire_opacity_skips_animated_hidden_burst_and_in_flight_frames() {
        assert!(should_apply_retire_opacity(false, true, true, false, false));
        assert!(!should_apply_retire_opacity(true, true, true, false, false));
        assert!(!should_apply_retire_opacity(false, false, true, false, false));
        assert!(!should_apply_retire_opacity(false, true, false, false, false));
        assert!(!should_apply_retire_opacity(false, true, true, true, false));
        assert!(!should_apply_retire_opacity(false, true, true, false, true));
    }
}
