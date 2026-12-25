//! Omni-Ray visibility, Niri-aware Studio `Mod+I` / `open_studio_card` deep-jump lifecycle, and
//! `ShellCoordinator::set_surface_visibility`.
//!
//! - **Submodule layout**:
//!   - `studio_window.rs` — Deterministic Niri Studio window lookup, pure `Mod+I` state-machine
//!     planning, overlay focus handoff (`flush_retired_overlays_for_external_focus`),
//!     `open_studio_card`, and `set_studio_visibility`.
//!   - `overlay_surfaces.rs` — Per-surface presentation and frame-clock-aware retirement for
//!     Omni-Ray, QuickDeck, Dynamic Island, AI Drawer, Notifications, and PowerMenu.
//!   - `tests.rs` — Unit tests for pure window selection, Studio lifecycle planning, unmap timing,
//!     and sibling mutual-exclusion rules.
//! - **Scope boundary**: Does NOT own deferred unmap / blur sync ([`super::retire_unmap`]) or
//!   locale refresh / polling timers ([`super::timers_and_flush`]).
//! - **Concurrency invariant**: Runs exclusively on the GTK4 main thread via
//!   `Rc<RefCell<ShellCoordinator>>`. Every mutable `RefCell` borrow MUST be dropped before
//!   scheduling deferred unmaps, keyboard-mode flushes, or housekeeping timers.

mod overlay_surfaces;
mod studio_window;

#[cfg(test)]
mod tests;

use std::cell::RefCell;
use std::rc::Rc;

use niridesk_ipc::{DaemonEvent, ShellSurface, SurfaceAction};

use crate::daemon::ShellCoordinator;
use crate::daemon::stage_rail_bridge::schedule_or_cancel_eco_idle_trim;
use crate::daemon::theme_engine::schedule_deferred_theme_housekeeping;
use crate::state::OmniMode;

use self::overlay_surfaces::is_sibling_exclusion_surface;

impl ShellCoordinator {
    /// Open, close, or toggle any interactive or OSD surface cleanly.
    ///
    /// Preserves frame-clock-safe deferred unmaps, sibling mutual exclusion, keyboard-mode
    /// coalescing, and Niri-aware Studio `Mod+I` open/focus/tab-switch/close semantics.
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

        // Special single-press Studio lifecycle handling (`Mod+I`) inspecting live `NiriLiveState`.
        if let ShellSurface::Studio(tab_opt) = surface {
            let tab_opt = *tab_opt;
            drop(this);
            return Self::set_studio_visibility(rc_self, tab_opt, action, spawn_studio_process);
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

        let sibling_unmaps = if target_open && is_sibling_exclusion_surface(surface) {
            this.close_sibling_overlays(&ns)
        } else {
            Vec::new()
        };

        if target_open {
            this.open_interactive.insert(ns.clone());
        } else {
            this.open_interactive.remove(&ns);
        }

        let pending_unmap = this.apply_interactive_surface_visibility(surface, target_open);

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
}
