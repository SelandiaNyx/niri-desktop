//! MPRIS Media Card 2.0 & On-Demand CPU/GPU Cairo Waveforms Section for `Quick Control Deck`.
//!
//! ## What This Module Owns
//! - Active MPRIS player card (`mpris_card`) with bounded `48×48` CPU `gdk4::MemoryTexture` album
//!   art (`LRU(4)` cache, safe local `file://` validation, cleared on `unrealize`), track metadata,
//!   transport buttons, multi-player switcher pill, and interactive playback scrubber (`1 Hz` tick
//!   strictly while mapped and playing).
//! - Live Hardware Telemetry footer card (`tele_card`) with bounded `VecDeque<f32>` history ring
//!   buffers, smooth theme-synced Cairo CPU/GPU sparkline waveforms, and a 1-click Studio jump
//!   button (`StudioTab::PerformanceGaming` / `"perf-cockpit"`).
//! - Submodules:
//!   - `mpris_controls`: widget construction, window lifecycle hooks, playback timer & album art.
//!   - `telemetry_and_sync`: MPRIS card sync, theme-only redraw, telemetry snapshot rendering.
//!   - `waveform`: `WaveformPalette`, history ring push, jitter-quantized signature & Cairo draw.
//!
//! ## What This Module Does NOT Own
//! - Hardware telemetry polling (`daemon/surfaces_lifecycle.rs` + `backend/`) or MPRIS D-Bus
//!   method calls (`niridesk-sys`).

mod mpris_controls;
mod telemetry_and_sync;
mod waveform;

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::rc::Rc;
use std::time::Instant;

use niridesk_sys::MprisTrackInfo;

use self::waveform::WaveformPalette;
#[cfg(test)]
pub(super) use self::waveform::{
    MAX_WAVEFORM_SAMPLES, clamp_curve_control_y, compute_telemetry_sample_signature,
    draw_compact_waveform, push_waveform_sample,
};
pub(super) use crate::surfaces::mpris_shared::{
    AlbumArtCache, format_mpris_elapsed_total, validate_local_art_path,
};
#[cfg(test)]
pub(super) use crate::surfaces::mpris_shared::{ALBUM_ART_CACHE_CAP, format_mpris_time_us};

/// MPRIS media controls 2.0 + live hardware telemetry with on-demand CPU & GPU Cairo waveforms.
pub(super) struct MediaTelemetrySection {
    pub mpris_card: gtk4::Box,
    mpris_art_image: gtk4::Image,
    mpris_title: gtk4::Label,
    mpris_artist: gtk4::Label,
    pub mpris_prev_btn: gtk4::Button,
    pub mpris_play_btn: gtk4::Button,
    pub mpris_next_btn: gtk4::Button,
    pub mpris_player_row: gtk4::Box,
    pub mpris_player_btn: gtk4::Button,
    mpris_player_lbl: gtk4::Label,
    mpris_player_count_lbl: gtk4::Label,
    pub mpris_scrubber_row: gtk4::Box,
    pub mpris_seek_scale: gtk4::Scale,
    mpris_time_lbl: gtk4::Label,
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
    is_mapped: Rc<Cell<bool>>,
    suppress_seek_signals: Rc<Cell<bool>>,
    seek_debounce_id: Rc<RefCell<Option<glib::SourceId>>>,
    playback_tick_id: Rc<RefCell<Option<glib::SourceId>>>,
    pub tele_card: gtk4::Box,
    tele_hdr: gtk4::Label,
    pub tele_studio_btn: gtk4::Button,
    tele_cpu_key: gtk4::Label,
    tele_cpu_val: gtk4::Label,
    pub cpu_wave: gtk4::DrawingArea,
    tele_gpu_key: gtk4::Label,
    tele_gpu_val: gtk4::Label,
    pub gpu_wave: gtk4::DrawingArea,
    tele_mem_key: gtk4::Label,
    tele_mem_val: gtk4::Label,
    pub cpu_history: Rc<RefCell<VecDeque<f32>>>,
    pub gpu_history: Rc<RefCell<VecDeque<f32>>>,
    palette: Rc<Cell<WaveformPalette>>,
    last_tele_sig: Cell<Option<u64>>,
}

impl Drop for MediaTelemetrySection {
    fn drop(&mut self) {
        self.stop_playback_timer();
        if let Some(src) = self.seek_debounce_id.borrow_mut().take() {
            src.remove();
        }
        self.art_gen.set(self.art_gen.get().wrapping_add(1));
    }
}
