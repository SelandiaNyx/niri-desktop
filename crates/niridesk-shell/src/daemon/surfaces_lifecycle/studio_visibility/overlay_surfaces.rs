//! Per-surface presentation and frame-clock-aware retirement transitions for interactive
//! Layer-Shell overlays (Omni-Ray, QuickDeck, Dynamic Island, AI Drawer, Notifications, PowerMenu).
//!
//! Does NOT own Studio `Mod+I` window management ([`super::studio_window`]) or deferred unmap
//! scheduling ([`crate::daemon::surfaces_lifecycle::retire_unmap`]).
//!
//! ## Timing & Focus Invariants
//! - Closing an animated overlay returns `(key, seq, win, delay)` so the caller can schedule a
//!   deferred offscreen unmap outside the `RefCell` borrow, preventing `GDK_FRAME_PREPARING` warnings.
//! - Fast/reduced-motion mode shortens close delays uniformly to [`FAST_UNMAP_DELAY_MS`] (`48 ms`).

use std::time::{Duration, Instant};

use gtk4_layer_shell::KeyboardMode;
use niridesk_ipc::ShellSurface;

use crate::daemon::ShellCoordinator;
use crate::state::{BackendCommand, OmniMode};
use crate::surfaces::dynamic_island::IslandOpenTrigger;

pub(super) const FAST_UNMAP_DELAY_MS: u64 = 48;
pub(super) const OMNIRAY_UNMAP_DELAY_MS: u64 = 135;
pub(super) const QUICK_DECK_UNMAP_DELAY_MS: u64 = 165;
pub(super) const ISLAND_UNMAP_DELAY_MS: u64 = 135;
pub(super) const DRAWER_UNMAP_DELAY_MS: u64 = 155;

/// Pending deferred-unmap tuple returned by overlay close transitions.
pub(super) type PendingUnmap = (&'static str, u64, gtk4::ApplicationWindow, Duration);

/// Whether opening `surface` must mutually exclude sibling interactive overlays.
pub(super) fn is_sibling_exclusion_surface(surface: &ShellSurface) -> bool {
    matches!(
        surface,
        ShellSurface::Launcher
            | ShellSurface::Clipboard
            | ShellSurface::QuickDeck
            | ShellSurface::DynamicIsland
            | ShellSurface::AiDrawer
            | ShellSurface::Notifications
            | ShellSurface::PowerMenu
    )
}

/// Resolve the deferred unmap delay for a closing surface given reduced-motion/ephemeral state.
pub(super) fn unmap_delay_for(fast: bool, normal_ms: u64) -> Duration {
    if fast {
        Duration::from_millis(FAST_UNMAP_DELAY_MS)
    } else {
        Duration::from_millis(normal_ms)
    }
}

impl ShellCoordinator {
    fn apply_omniray_visibility(&mut self, mode: OmniMode, target_open: bool) -> Option<PendingUnmap> {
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
            let delay = unmap_delay_for(fast, OMNIRAY_UNMAP_DELAY_MS);
            Some(("niridesk-omniray", seq, win, delay))
        }
    }

    fn apply_quick_deck_visibility(&mut self, target_open: bool) -> Option<PendingUnmap> {
        let win = self.quick_deck.window.clone();
        let reduced = self.model.ephemeral || self.model.theme.reduced_motion;
        if target_open {
            if self.quick_deck_anchor_dirty {
                self.quick_deck.update_anchor(&self.model);
                self.quick_deck_anchor_dirty = false;
            }
            if self.model.brightness_available {
                let next_b = self.backend.brightness.get_percent();
                if next_b != self.model.snapshot.brightness_percent {
                    self.model.snapshot.brightness_percent = next_b;
                    self.quick_deck_dirty = true;
                }
            }
            self.quick_deck.collapse_expanders();
            if self.quick_deck_dirty {
                self.quick_deck.sync_from_model(&self.model);
                self.quick_deck_dirty = false;
            } else {
                self.quick_deck.refresh_header_uptime(&self.model);
            }
            if !self.model.ephemeral
                && self
                    .last_deck_hw_sample
                    .is_none_or(|t| t.elapsed() >= Duration::from_millis(500))
            {
                self.last_deck_hw_sample = Some(Instant::now());
                self.backend.send(BackendCommand::SampleHardwareOnce);
                self.backend.send(BackendCommand::RefreshMpris);
            }
            self.maybe_refresh_wireless_batteries(Duration::from_millis(500));
            self.present_layer_surface("niridesk-deck", &win, KeyboardMode::Exclusive);
            self.quick_deck.animate_open(reduced);
            self.quick_deck.grab_initial_focus();
            None
        } else {
            self.quick_deck.animate_close(reduced);
            if reduced {
                self.quick_deck.collapse_expanders();
            }
            let seq = self.prepare_retire_layer_surface_internal("niridesk-deck", &win, !reduced);
            let delay = unmap_delay_for(reduced, QUICK_DECK_UNMAP_DELAY_MS);
            Some(("niridesk-deck", seq, win, delay))
        }
    }

    fn apply_dynamic_island_visibility(&mut self, target_open: bool) -> Option<PendingUnmap> {
        let win = self.dynamic_island.window.clone();
        let fast = self.model.ephemeral || self.model.theme.reduced_motion;
        self.cancel_island_hover_timers();
        if target_open {
            let trigger = self
                .island_open_trigger
                .unwrap_or(IslandOpenTrigger::PinnedClick);
            self.island_open_trigger = Some(trigger);
            self.island_opened_at = Some(Instant::now());
            if self.dynamic_island_anchor_dirty {
                self.dynamic_island.update_anchor(&self.model);
                self.dynamic_island_anchor_dirty = false;
            }
            if self.dynamic_island_dirty {
                self.dynamic_island.sync_from_model(&self.model);
                self.dynamic_island_dirty = false;
            }
            if !self.model.ephemeral {
                self.backend.send(BackendCommand::RefreshMprisPlayers);
            }
            let kb_mode = match trigger {
                IslandOpenTrigger::Hover => KeyboardMode::OnDemand,
                IslandOpenTrigger::PinnedClick => KeyboardMode::Exclusive,
            };
            self.present_layer_surface("niridesk-island", &win, kb_mode);
            self.dynamic_island.animate_open(fast);
            if kb_mode == KeyboardMode::Exclusive {
                self.dynamic_island.grab_initial_focus();
            }
            None
        } else {
            self.island_open_trigger = None;
            self.island_opened_at = None;
            self.dynamic_island.animate_close(fast);
            let seq = self.prepare_retire_layer_surface_internal("niridesk-island", &win, !fast);
            let delay = unmap_delay_for(fast, ISLAND_UNMAP_DELAY_MS);
            Some(("niridesk-island", seq, win, delay))
        }
    }

    fn apply_ai_drawer_visibility(&mut self, target_open: bool) -> Option<PendingUnmap> {
        let win = self.ai_drawer.window.clone();
        let fast = self.model.ephemeral || self.model.theme.reduced_motion;
        if target_open {
            if self.ai_anchor_dirty {
                self.ai_drawer.update_anchor(&self.model);
                self.ai_anchor_dirty = false;
            }
            self.load_chat_on_open();
            if self.ai_drawer_dirty {
                self.ai_drawer.sync_from_model(&self.model);
                self.ai_drawer_dirty = false;
            }
            self.present_layer_surface("niridesk-ai", &win, KeyboardMode::Exclusive);
            self.ai_drawer.animate_open(fast);
            self.ai_drawer.grab_initial_focus();
            None
        } else {
            self.ai_drawer.animate_close(fast);
            let seq = self.prepare_retire_layer_surface_internal("niridesk-ai", &win, !fast);
            let delay = unmap_delay_for(fast, DRAWER_UNMAP_DELAY_MS);
            Some(("niridesk-ai", seq, win, delay))
        }
    }

    fn apply_notifications_visibility(&mut self, target_open: bool) -> Option<PendingUnmap> {
        let win = self.notif_drawer.window.clone();
        let fast = self.model.ephemeral || self.model.theme.reduced_motion;
        if target_open {
            if self.notif_anchor_dirty {
                self.notif_drawer.update_anchor(&self.model);
                self.notif_anchor_dirty = false;
            }
            let had_unread = self.model.snapshot.unread_notifications > 0;
            if had_unread && self.model.store.mark_all_notifications_read() {
                self.model.snapshot.unread_notifications = 0;
                self.rail
                    .sync_notification_badge(0, self.model.snapshot.dnd_enabled);
                self.sync_stage_rail_if_changed();
            }
            if self.notif_drawer_dirty || had_unread {
                self.notif_drawer_dirty = false;
                self.notif_drawer.sync_from_model(&self.model);
            } else {
                self.notif_drawer.sync_header_only(&self.model);
            }
            self.present_layer_surface("niridesk-notifications", &win, KeyboardMode::Exclusive);
            self.notif_drawer.animate_open(fast);
            self.notif_drawer.grab_initial_focus();
            None
        } else {
            self.notif_drawer.animate_close(fast);
            let seq =
                self.prepare_retire_layer_surface_internal("niridesk-notifications", &win, !fast);
            let delay = unmap_delay_for(fast, DRAWER_UNMAP_DELAY_MS);
            Some(("niridesk-notifications", seq, win, delay))
        }
    }

    fn apply_power_menu_visibility(&mut self, target_open: bool) -> Option<PendingUnmap> {
        let win = self.power.window.clone();
        if target_open {
            if self.power_locale_dirty {
                self.power.set_locale(self.model.locale());
                self.power_locale_dirty = false;
            }
            self.power.reset_state();
            self.present_layer_surface("niridesk-power", &win, KeyboardMode::Exclusive);
            self.power.grab_initial_focus();
            None
        } else {
            let seq = self.prepare_retire_layer_surface("niridesk-power", &win);
            Some(("niridesk-power", seq, win, Duration::from_millis(FAST_UNMAP_DELAY_MS)))
        }
    }

    /// Dispatch per-surface presentation or retirement for any non-Studio, non-OSD overlay.
    pub(super) fn apply_interactive_surface_visibility(
        &mut self,
        surface: &ShellSurface,
        target_open: bool,
    ) -> Option<PendingUnmap> {
        match surface {
            ShellSurface::Launcher => self.apply_omniray_visibility(OmniMode::Apps, target_open),
            ShellSurface::Clipboard => {
                self.apply_omniray_visibility(OmniMode::Clipboard, target_open)
            }
            ShellSurface::QuickDeck => self.apply_quick_deck_visibility(target_open),
            ShellSurface::DynamicIsland => self.apply_dynamic_island_visibility(target_open),
            ShellSurface::AiDrawer => self.apply_ai_drawer_visibility(target_open),
            ShellSurface::Notifications => self.apply_notifications_visibility(target_open),
            ShellSurface::PowerMenu => self.apply_power_menu_visibility(target_open),
            ShellSurface::Studio(_) | ShellSurface::Osd(_) => None,
        }
    }
}
