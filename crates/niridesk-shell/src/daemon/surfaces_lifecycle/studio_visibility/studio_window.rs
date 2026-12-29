//! Niri-aware Studio window selection, overlay focus handoff, `open_studio_card` deep-jump,
//! and the `Mod+I` Studio visibility state machine.
//!
//! Does NOT manage layer-shell overlay widgets directly ([`super::overlay_surfaces`]) or
//! deferred unmap timers ([`crate::daemon::surfaces_lifecycle::retire_unmap`]).
//!
//! ## Safety & Frame-Clock Invariants
//! - When handing keyboard focus to a real external Studio window (`spawn_studio_process && !ephemeral`),
//!   pending `KeyboardMode::None` releases are flushed and retired overlay input regions are cleared
//!   without forcing an immediate swapchain unmap (`GDK_FRAME_PREPARING`), while Wayland display
//!   flushing is coalesced onto `idle_add_local_once` to avoid synchronous socket `EAGAIN`.
//! - In ephemeral or non-spawning probe mode, keyboard-mode release and empty input-region masking
//!   stay deferred to the main-loop idle queue.
//! - `RefCell` borrows of `ShellCoordinator` MUST be dropped before scheduling deferred unmaps,
//!   keyboard-mode flushes, display flushes, or eco-idle trim timers.

use std::cell::{Cell, RefCell};
use std::cmp::Reverse;
use std::collections::HashMap;
use std::rc::Rc;

use gdk4::prelude::DisplayExt;
use gtk4::prelude::WidgetExt;
use niridesk_ipc::{DaemonEvent, StudioTab, SurfaceAction};
use niridesk_sys::NiriWindow;

use crate::daemon::stage_rail_bridge::schedule_or_cancel_eco_idle_trim;
use crate::daemon::{STUDIO_APP_ID, ShellCoordinator};
use crate::state::BackendCommand;
use crate::wayland_bridge::apply_empty_input_region;

thread_local! {
    static DISPLAY_FLUSH_QUEUED: Cell<bool> = const { Cell::new(false) };
}

/// Whether handing focus to Studio should synchronously drain `pending_kb_modes` and clear
/// retired overlay input regions before sending `OpenStudio` / `FocusWindow`.
///
/// Non-spawning probe calls and ephemeral sessions never hand focus to a real external Studio
/// window, so their cleanup stays coalesced onto the main-loop idle queue.
pub(super) const fn should_flush_external_focus_sync(
    spawn_studio_process: bool,
    ephemeral: bool,
) -> bool {
    spawn_studio_process && !ephemeral
}

/// Coalesce Wayland display flushes onto a single `idle_add_local_once` turn so back-to-back
/// Studio focus handoffs never issue synchronous `DisplayExt::flush` calls that trigger `EAGAIN`.
fn schedule_coalesced_display_flush() {
    if !crate::wayland_bridge::layer_shell_supported() {
        return;
    }
    DISPLAY_FLUSH_QUEUED.with(|queued| {
        if queued.replace(true) {
            return;
        }
        glib::idle_add_local_once(|| {
            DISPLAY_FLUSH_QUEUED.with(|q| q.set(false));
            if let Some(display) = gdk4::Display::default() {
                DisplayExt::flush(&display);
            }
        });
    });
}

/// Pure transition plan computed for a `ShellSurface::Studio` visibility request.
#[derive(Debug)]
pub(super) struct StudioVisibilityPlan {
    pub(super) target_open: bool,
    pub(super) close_siblings_and_flush: bool,
    pub(super) commands: Vec<BackendCommand>,
}

/// Find an active `niridesk-studio` Niri window matching `STUDIO_APP_ID` across any workspace,
/// preferring an already-focused window or the lowest window id for deterministic selection.
pub(super) fn find_studio_window_in(windows: &HashMap<u64, NiriWindow>) -> Option<NiriWindow> {
    windows
        .values()
        .filter(|w| {
            w.app_id
                .as_deref()
                .is_some_and(|id| id.eq_ignore_ascii_case(STUDIO_APP_ID))
        })
        .max_by_key(|w| (w.is_focused, Reverse(w.id)))
        .cloned()
}

/// Compute the Niri-aware Studio `Mod+I` state transition without mutating GTK or backend state.
///
/// When `ephemeral` is false, `spawn_studio_process` is true, and Niri IPC is connected,
/// `Toggle` resolves against live window state (absent -> open, unfocused -> focus, focused with
/// tab -> switch tab and keep focused, focused without tab -> graceful `CloseWindow`).
pub(super) fn plan_studio_visibility(
    action: SurfaceAction,
    tab_opt: Option<StudioTab>,
    ephemeral: bool,
    niri_connected: bool,
    spawn_studio_process: bool,
    studio_win: Option<&NiriWindow>,
    currently_open: bool,
) -> StudioVisibilityPlan {
    let niri_live = !ephemeral && spawn_studio_process && niri_connected;
    let mut commands = Vec::with_capacity(2);

    let target_open = if niri_live {
        match action {
            SurfaceAction::Close => {
                if let Some(w) = studio_win {
                    commands.push(BackendCommand::CloseWindow(w.id));
                } else {
                    commands.push(BackendCommand::CloseStudio);
                }
                false
            }
            SurfaceAction::Open => {
                if let Some(w) = studio_win {
                    if tab_opt.is_some() {
                        commands.push(BackendCommand::OpenStudio(tab_opt));
                    }
                    commands.push(BackendCommand::FocusWindow(w.id));
                } else {
                    commands.push(BackendCommand::OpenStudio(tab_opt));
                }
                true
            }
            SurfaceAction::Toggle => match studio_win {
                None => {
                    // Absent on Niri -> 1st press ALWAYS opens Studio immediately.
                    commands.push(BackendCommand::OpenStudio(tab_opt));
                    true
                }
                Some(w) if !w.is_focused => {
                    // Present & unfocused -> focus its Niri window (& switch tab if requested).
                    if tab_opt.is_some() {
                        commands.push(BackendCommand::OpenStudio(tab_opt));
                    }
                    commands.push(BackendCommand::FocusWindow(w.id));
                    true
                }
                Some(w) => {
                    if let Some(tab) = tab_opt {
                        // Present & focused with specific tab -> switch tab & keep focused.
                        commands.push(BackendCommand::OpenStudio(Some(tab)));
                        commands.push(BackendCommand::FocusWindow(w.id));
                        true
                    } else {
                        // Present & focused with `tab == None` -> close gracefully via Niri.
                        commands.push(BackendCommand::CloseWindow(w.id));
                        false
                    }
                }
            },
        }
    } else {
        let open_next = match action {
            SurfaceAction::Open => true,
            SurfaceAction::Close => false,
            SurfaceAction::Toggle => !currently_open,
        };
        if spawn_studio_process {
            if open_next {
                commands.push(BackendCommand::OpenStudio(tab_opt));
            } else {
                commands.push(BackendCommand::CloseStudio);
            }
        } else if !open_next {
            commands.push(BackendCommand::CloseStudio);
        }
        open_next
    };

    StudioVisibilityPlan {
        target_open,
        close_siblings_and_flush: target_open,
        commands,
    }
}

impl ShellCoordinator {
    /// Find an active `niridesk-studio` Niri window in the coordinator's live Niri snapshot.
    pub(super) fn find_studio_window(&self) -> Option<NiriWindow> {
        find_studio_window_in(&self.model.niri.windows)
    }

    /// Release pending Wayland keyboard grabs (`KeyboardMode::None`) and clear pointer input
    /// masks for retired overlays right before focusing a real external Studio window, without
    /// forcing an immediate swapchain unmap (`GDK_FRAME_PREPARING`) or synchronous socket flush.
    ///
    /// Returns `true` when Wayland state changed and the caller should schedule a coalesced
    /// [`schedule_coalesced_display_flush`] after dropping its `RefCell` borrow.
    pub(super) fn flush_retired_overlays_for_external_focus(
        &mut self,
        spawn_studio_process: bool,
    ) -> bool {
        if !should_flush_external_focus_sync(spawn_studio_process, self.model.ephemeral) {
            return false;
        }
        let mut touched_wayland = !self.pending_kb_modes.is_empty();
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
                touched_wayland = true;
            }
        }
        touched_wayland && crate::wayland_bridge::layer_shell_supported()
    }

    /// Open or focus NiriDesk Studio and deep-jump directly to `(tab, card_id)`.
    pub fn open_studio_card(
        rc_self: &Rc<RefCell<Self>>,
        tab: StudioTab,
        card_id: String,
        spawn_studio_process: bool,
    ) -> bool {
        let (sibling_unmaps, need_display_flush) = {
            let mut this = rc_self.borrow_mut();
            let sibling_unmaps = this.close_sibling_overlays("niridesk-studio");
            let need_display_flush =
                this.flush_retired_overlays_for_external_focus(spawn_studio_process);

            // Forward `--tab <slug> --card <id>` even when Studio is already running on the
            // current or another Niri workspace, then emit `FocusWindow` so the backend awaits
            // D-Bus command-line handoff and brings Studio into focus on the target card.
            if spawn_studio_process {
                this.backend
                    .send(BackendCommand::OpenStudioCard { tab, card_id });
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
            (sibling_unmaps, need_display_flush)
        };
        Self::schedule_keyboard_mode_flush(rc_self);
        if need_display_flush {
            schedule_coalesced_display_flush();
        }
        for (key, seq, win) in sibling_unmaps {
            Self::schedule_deferred_unmap(rc_self, key, seq, win);
        }
        schedule_or_cancel_eco_idle_trim(rc_self);
        true
    }

    /// Apply a `ShellSurface::Studio` visibility request, coordinating sibling overlay retirement
    /// and deferred unmaps outside the `RefCell` borrow.
    pub(super) fn set_studio_visibility(
        rc_self: &Rc<RefCell<Self>>,
        tab_opt: Option<StudioTab>,
        action: SurfaceAction,
        spawn_studio_process: bool,
    ) -> bool {
        let (target_open, sibling_unmaps, need_display_flush) = {
            let mut this = rc_self.borrow_mut();
            let studio_win = this.find_studio_window();
            let currently_open = this.open_interactive.contains("niridesk-studio");
            let plan = plan_studio_visibility(
                action,
                tab_opt,
                this.model.ephemeral,
                this.model.niri.connected,
                spawn_studio_process,
                studio_win.as_ref(),
                currently_open,
            );
            let (sibling_unmaps, need_display_flush) = if plan.close_siblings_and_flush {
                let unmaps = this.close_sibling_overlays("niridesk-studio");
                let flush = this.flush_retired_overlays_for_external_focus(spawn_studio_process);
                (unmaps, flush)
            } else {
                (Vec::new(), false)
            };
            for cmd in plan.commands {
                this.backend.send(cmd);
            }

            this.studio_logical_open = plan.target_open;
            if plan.target_open {
                this.open_interactive.insert("niridesk-studio".to_string());
            } else {
                this.open_interactive.remove("niridesk-studio");
                this.studio_seen_on_niri = false;
            }
            this.sync_snapshot_surfaces();
            let _ = this.event_tx.send(DaemonEvent::SurfaceVisibilityChanged {
                surface: "niridesk-studio".to_string(),
                visible: plan.target_open,
            });
            (plan.target_open, sibling_unmaps, need_display_flush)
        };
        Self::schedule_keyboard_mode_flush(rc_self);
        if need_display_flush {
            schedule_coalesced_display_flush();
        }
        for (key, seq, win) in sibling_unmaps {
            Self::schedule_deferred_unmap(rc_self, key, seq, win);
        }
        schedule_or_cancel_eco_idle_trim(rc_self);
        target_open
    }
}

#[cfg(test)]
mod tests {
    use super::should_flush_external_focus_sync;

    #[test]
    fn external_focus_sync_flush_only_runs_for_real_non_ephemeral_studio_handoff() {
        assert!(should_flush_external_focus_sync(true, false));
        assert!(!should_flush_external_focus_sync(false, false));
        assert!(!should_flush_external_focus_sync(true, true));
        assert!(!should_flush_external_focus_sync(false, true));
    }
}
