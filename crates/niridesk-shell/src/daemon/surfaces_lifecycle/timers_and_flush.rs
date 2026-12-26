//! Surface locale synchronization, periodic QuickDeck telemetry timer, Stage rail media
//! progress timer, and coalesced UI refresh flush.
//!
//! Does NOT own Layer-Shell unmap/blur ([`super::retire_unmap`]) or surface visibility routing
//! ([`super::studio_visibility`]).

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

use crate::daemon::ShellCoordinator;
use crate::state::{BackendCommand, OmniMode};

impl ShellCoordinator {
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
    pub(in crate::daemon) fn sync_visible_on_locale_change(&mut self) {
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

    pub(in crate::daemon) fn sync_deck_telemetry_timer(rc_self: &Rc<RefCell<Self>>, active: bool) {
        let mut this = rc_self.borrow_mut();
        if !active || this.model.ephemeral {
            let old_src = this.deck_telemetry_timer.take();
            drop(this);
            if let Some(src) = old_src {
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
    pub(in crate::daemon) fn sync_island_rail_progress_timer(
        rc_self: &Rc<RefCell<Self>>,
        active: bool,
    ) {
        let mut this = rc_self.borrow_mut();
        if !active || this.model.ephemeral {
            let old_src = this.island_rail_progress_timer.take();
            drop(this);
            if let Some(src) = old_src {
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

pub(in crate::daemon) fn schedule_coalesced_ui_flush(rc_coord: &Rc<RefCell<ShellCoordinator>>) {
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
