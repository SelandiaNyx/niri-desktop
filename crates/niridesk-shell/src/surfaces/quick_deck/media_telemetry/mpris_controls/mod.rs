//! Modular MPRIS media card 2.0 & hardware telemetry builder facade for `MediaTelemetrySection`.
//!
//! ## What This Module Owns
//! - Shared runtime state holder ([`MprisControlState`]) and constants ([`FALLBACK_ART_ICON`],
//!   [`SEEK_DEBOUNCE_MS`], [`PLAYBACK_TICK_SECS`]).
//! - `MediaTelemetrySection::build` (delegating widget assembly to [`builders`]) and
//!   `MediaTelemetrySection::update_mpris_players`.
//! - Submodules:
//!   - [`builders`]: MPRIS transport/switcher/scrubber widget builder and seek clamp helper.
//!   - [`telemetry_card`]: hardware telemetry card builder and Cairo sparkline waveforms.
//!   - [`lifecycle`]: window `map`/`unmap`/`unrealize` hooks, `1 Hz` playback tick, and bounded
//!     off-thread album art decoding with generation cancellation.
//!   - `tests`: unit tests covering pure timer/seek math, state defaults, and GTK widget wiring.
//!
//! ## What This Module Does NOT Own
//! - Card state synchronization (`telemetry_and_sync.rs`), waveform math (`waveform.rs`), or
//!   MPRIS D-Bus calls (`niridesk-sys`).

mod builders;
mod lifecycle;
mod telemetry_card;
#[cfg(test)]
mod tests;

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Instant;

use niridesk_sys::MprisTrackInfo;
use tokio::sync::mpsc::UnboundedSender;

use self::builders::build_mpris_card;
use self::telemetry_card::build_telemetry_card;
use super::{AlbumArtCache, MediaTelemetrySection};
use crate::state::{ShellModel, UiEvent};

pub(super) const FALLBACK_ART_ICON: &str = "audio-x-generic-symbolic";
pub(super) const SEEK_DEBOUNCE_MS: u64 = 90;
pub(super) const PLAYBACK_TICK_SECS: u64 = 1;

/// Shared `Rc`/`Cell` runtime state shared across MPRIS widget closures, timers, and art decode.
#[derive(Default)]
pub(super) struct MprisControlState {
    pub mpris_players: Rc<RefCell<Vec<MprisTrackInfo>>>,
    pub selected_bus: Rc<RefCell<Option<String>>>,
    pub active_bus: Rc<RefCell<Option<String>>>,
    pub art_cache: Rc<RefCell<AlbumArtCache>>,
    pub art_url_loaded: Rc<RefCell<Option<String>>>,
    pub art_gen: Rc<Cell<u64>>,
    pub base_pos_us: Rc<Cell<i64>>,
    pub base_pos_at: Rc<RefCell<Option<Instant>>>,
    pub active_length_us: Rc<Cell<Option<i64>>>,
    pub active_playing: Rc<Cell<bool>>,
    pub is_mapped: Rc<Cell<bool>>,
    pub suppress_seek_signals: Rc<Cell<bool>>,
    pub seek_debounce_id: Rc<RefCell<Option<glib::SourceId>>>,
    pub playback_tick_id: Rc<RefCell<Option<glib::SourceId>>>,
}

impl MediaTelemetrySection {
    pub(in crate::surfaces::quick_deck) fn build(
        model: &ShellModel,
        gap: i32,
        jump_icon: &str,
        ui_tx: &UnboundedSender<UiEvent>,
    ) -> Self {
        let loc = model.locale();
        let state = MprisControlState::default();
        let mpris = build_mpris_card(gap, ui_tx, &state);
        let tele = build_telemetry_card(model, loc, jump_icon, ui_tx);

        Self {
            mpris_card: mpris.card,
            mpris_art_image: mpris.art_image,
            mpris_title: mpris.title,
            mpris_artist: mpris.artist,
            mpris_prev_btn: mpris.prev_btn,
            mpris_play_btn: mpris.play_btn,
            mpris_next_btn: mpris.next_btn,
            mpris_player_row: mpris.player_row,
            mpris_player_btn: mpris.player_btn,
            mpris_player_lbl: mpris.player_lbl,
            mpris_player_count_lbl: mpris.player_count_lbl,
            mpris_scrubber_row: mpris.scrubber_row,
            mpris_seek_scale: mpris.seek_scale,
            mpris_time_lbl: mpris.time_lbl,
            mpris_players: state.mpris_players,
            selected_bus: state.selected_bus,
            active_bus: state.active_bus,
            art_cache: state.art_cache,
            art_url_loaded: state.art_url_loaded,
            art_gen: state.art_gen,
            base_pos_us: state.base_pos_us,
            base_pos_at: state.base_pos_at,
            active_length_us: state.active_length_us,
            active_playing: state.active_playing,
            is_mapped: state.is_mapped,
            suppress_seek_signals: state.suppress_seek_signals,
            seek_debounce_id: state.seek_debounce_id,
            playback_tick_id: state.playback_tick_id,
            tele_card: tele.card,
            tele_hdr: tele.hdr,
            tele_studio_btn: tele.studio_btn,
            tele_cpu_key: tele.cpu_key,
            tele_cpu_val: tele.cpu_val,
            cpu_wave: tele.cpu_wave,
            tele_gpu_key: tele.gpu_key,
            tele_gpu_val: tele.gpu_val,
            gpu_wave: tele.gpu_wave,
            tele_mem_key: tele.mem_key,
            tele_mem_val: tele.mem_val,
            cpu_history: tele.cpu_history,
            gpu_history: tele.gpu_history,
            palette: tele.palette,
            last_tele_sig: Cell::new(None),
        }
    }

    pub(in crate::surfaces::quick_deck) fn update_mpris_players(
        &self,
        tracks: Vec<MprisTrackInfo>,
        model: &ShellModel,
    ) {
        *self.mpris_players.borrow_mut() = tracks;
        self.sync_mpris_card(model);
    }
}
