//! Surface 8: Expandable `Dynamic Island` Media Overlay (`namespace = "niridesk-island"`,
//! `Layer::Overlay`, center-anchored beside the active `DockEdge`).
//!
//! - `types`: constants, `IslandSideAction`, `IslandOpenTrigger`, `IslandPillClickOutcome`, and
//!   pure resolvers.
//! - `view_build`: `DynamicIslandSurface::new` GTK4 widget construction & input controllers.
//! - `runtime_sync`: lifecycle bindings, focus/hover/scrubbing getters, 1 Hz ticker, album art
//!   LRU(4) cache, model sync, and adaptive transport controls.
//! - `tests`: state-machine and offscreen GTK4/Cairo unit tests.
//! - **Does NOT own**: D-Bus MPRIS invocation (`niridesk-sys`) or daemon hover debounce timers.

mod runtime_sync;
mod types;
mod view_build;
#[cfg(test)]
mod tests;

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Instant;

use niridesk_ipc::UiLocale;
use niridesk_sys::MprisTrackInfo;

use crate::surfaces::mpris_shared::AlbumArtCache;

pub use types::{
    HOVER_CLICK_PROMOTE_WINDOW_MS, ISLAND_SEEK_STEP_SECS, ISLAND_SEEK_STEP_US, IslandOpenTrigger,
    IslandPillClickOutcome, IslandSideAction, resolve_island_side_actions, resolve_rail_pill_click,
};

/// Expandable Dynamic Island media overlay (`niridesk-island`).
pub struct DynamicIslandSurface {
    pub window: gtk4::ApplicationWindow,
    revealer: gtk4::Revealer,
    anim_gen: Rc<Cell<u64>>,
    art_image: gtk4::Image,
    title_label: gtk4::Label,
    subtitle_label: gtk4::Label,
    status_dot: gtk4::Box,
    status_label: gtk4::Label,
    player_name_label: gtk4::Label,
    player_switch_btn: gtk4::Button,
    player_count_label: gtk4::Label,
    close_btn: gtk4::Button,
    scrubber_box: gtk4::Box,
    seek_scale: gtk4::Scale,
    elapsed_label: gtk4::Label,
    total_label: gtk4::Label,
    left_btn: gtk4::Button,
    left_icon: gtk4::Image,
    left_seek_label: gtk4::Label,
    play_btn: gtk4::Button,
    play_icon: gtk4::Image,
    right_btn: gtk4::Button,
    right_icon: gtk4::Image,
    right_seek_label: gtk4::Label,
    mpris_players: Rc<RefCell<Vec<MprisTrackInfo>>>,
    selected_bus: Rc<RefCell<Option<String>>>,
    active_bus: Rc<RefCell<Option<String>>>,
    art_cache: Rc<RefCell<AlbumArtCache>>,
    art_url_loaded: Rc<RefCell<Option<String>>>,
    art_gen: Rc<Cell<u64>>,
    base_pos_us: Rc<Cell<i64>>,
    base_pos_at: Rc<RefCell<Option<Instant>>>,
    active_length_us: Rc<Cell<Option<i64>>>,
    active_playing: Rc<Cell<bool>>,
    has_track: Rc<Cell<bool>>,
    is_mapped: Rc<Cell<bool>>,
    pointer_inside: Rc<Cell<bool>>,
    is_scrubbing: Rc<Cell<bool>>,
    had_active_focus: Rc<Cell<bool>>,
    suppress_seek_signals: Rc<Cell<bool>>,
    seek_debounce_id: Rc<RefCell<Option<glib::SourceId>>>,
    playback_tick_id: Rc<RefCell<Option<glib::SourceId>>>,
    pending_focus: Rc<Cell<bool>>,
    locale: Rc<Cell<UiLocale>>,
}

impl Drop for DynamicIslandSurface {
    fn drop(&mut self) {
        if let Some(src) = self.playback_tick_id.borrow_mut().take() {
            src.remove();
        }
        if let Some(src) = self.seek_debounce_id.borrow_mut().take() {
            src.remove();
        }
        self.art_gen.set(self.art_gen.get().wrapping_add(1));
    }
}
