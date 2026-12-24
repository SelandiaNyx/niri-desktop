//! Omni-Ray visibility, Niri-aware Studio `Mod+I` / `open_studio_card` deep-jump lifecycle, and
//! `ShellCoordinator::set_surface_visibility`.
//!
//! Does NOT own deferred unmap / blur sync ([`super::retire_unmap`]) or locale refresh /
//! polling timers ([`super::timers_and_flush`]).

use std::cell::RefCell;
use std::cmp::Reverse;
use std::rc::Rc;
use std::time::{Duration, Instant};

use gdk4::prelude::DisplayExt;
use gtk4::prelude::*;
use gtk4_layer_shell::KeyboardMode;
use niridesk_ipc::{DaemonEvent, ShellSurface, StudioTab, SurfaceAction};

use crate::daemon::stage_rail_bridge::schedule_or_cancel_eco_idle_trim;
use crate::daemon::theme_engine::schedule_deferred_theme_housekeeping;
use crate::daemon::{STUDIO_APP_ID, ShellCoordinator};
use crate::state::{BackendCommand, OmniMode};
use crate::surfaces::dynamic_island::IslandOpenTrigger;
use crate::wayland_bridge::apply_empty_input_region;

impl ShellCoordinator {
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
                let reduced = this.model.ephemeral || this.model.theme.reduced_motion;
                if target_open {
                    if this.quick_deck_anchor_dirty {
                        this.quick_deck.update_anchor(&this.model);
                        this.quick_deck_anchor_dirty = false;
                    }
                    if this.model.brightness_available {
                        let next_b = this.backend.brightness.get_percent();
                        if next_b != this.model.snapshot.brightness_percent {
                            this.model.snapshot.brightness_percent = next_b;
                            this.quick_deck_dirty = true;
                        }
                    }
                    this.quick_deck.collapse_expanders();
                    if this.quick_deck_dirty {
                        this.quick_deck.sync_from_model(&this.model);
                        this.quick_deck_dirty = false;
                    } else {
                        this.quick_deck.refresh_header_uptime(&this.model);
                    }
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
                    if this.dynamic_island_dirty {
                        this.dynamic_island.sync_from_model(&this.model);
                        this.dynamic_island_dirty = false;
                    }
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
}
