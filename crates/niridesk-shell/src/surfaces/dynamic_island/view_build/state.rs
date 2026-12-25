//! Shared reactive state cells created for [`DynamicIslandSurface::new`] and wired across
//! the header, scrubber, transport, and input controller builders.
//!
//! - **Does NOT own**: GTK widgets, D-Bus calls, or timer scheduling.
//! - **Boundary**: all `Rc` handles are shared strictly within one island surface instance;
//!   timers are canceled by [`DynamicIslandSurface::drop`].

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Instant;

use niridesk_ipc::UiLocale;
use niridesk_sys::MprisTrackInfo;

use crate::surfaces::mpris_shared::AlbumArtCache;

/// Per-surface shared state cells wired into widget callbacks and stored on `DynamicIslandSurface`.
pub(super) struct IslandUiState {
    pub(super) mpris_players: Rc<RefCell<Vec<MprisTrackInfo>>>,
    pub(super) selected_bus: Rc<RefCell<Option<String>>>,
    pub(super) active_bus: Rc<RefCell<Option<String>>>,
    pub(super) art_cache: Rc<RefCell<AlbumArtCache>>,
    pub(super) art_url_loaded: Rc<RefCell<Option<String>>>,
    pub(super) art_gen: Rc<Cell<u64>>,
    pub(super) base_pos_us: Rc<Cell<i64>>,
    pub(super) base_pos_at: Rc<RefCell<Option<Instant>>>,
    pub(super) active_length_us: Rc<Cell<Option<i64>>>,
    pub(super) active_playing: Rc<Cell<bool>>,
    pub(super) has_track: Rc<Cell<bool>>,
    pub(super) is_mapped: Rc<Cell<bool>>,
    pub(super) pointer_inside: Rc<Cell<bool>>,
    pub(super) is_scrubbing: Rc<Cell<bool>>,
    pub(super) had_active_focus: Rc<Cell<bool>>,
    pub(super) suppress_seek_signals: Rc<Cell<bool>>,
    pub(super) seek_debounce_id: Rc<RefCell<Option<glib::SourceId>>>,
    pub(super) playback_tick_id: Rc<RefCell<Option<glib::SourceId>>>,
    pub(super) pending_focus: Rc<Cell<bool>>,
    pub(super) locale: Rc<Cell<UiLocale>>,
}

impl IslandUiState {
    /// Initializes clean default state cells for a freshly constructed Dynamic Island surface.
    pub(super) fn new(locale: UiLocale) -> Self {
        Self {
            mpris_players: Rc::new(RefCell::new(Vec::new())),
            selected_bus: Rc::new(RefCell::new(None)),
            active_bus: Rc::new(RefCell::new(None)),
            art_cache: Rc::new(RefCell::new(AlbumArtCache::default())),
            art_url_loaded: Rc::new(RefCell::new(None)),
            art_gen: Rc::new(Cell::new(0_u64)),
            base_pos_us: Rc::new(Cell::new(0_i64)),
            base_pos_at: Rc::new(RefCell::new(None)),
            active_length_us: Rc::new(Cell::new(None)),
            active_playing: Rc::new(Cell::new(false)),
            has_track: Rc::new(Cell::new(false)),
            is_mapped: Rc::new(Cell::new(false)),
            pointer_inside: Rc::new(Cell::new(false)),
            is_scrubbing: Rc::new(Cell::new(false)),
            had_active_focus: Rc::new(Cell::new(false)),
            suppress_seek_signals: Rc::new(Cell::new(false)),
            seek_debounce_id: Rc::new(RefCell::new(None)),
            playback_tick_id: Rc::new(RefCell::new(None)),
            pending_focus: Rc::new(Cell::new(false)),
            locale: Rc::new(Cell::new(locale)),
        }
    }
}
