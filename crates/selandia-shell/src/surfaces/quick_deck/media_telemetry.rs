//! MPRIS Media Card 2.0 & On-Demand CPU/GPU Cairo Waveforms Section for `Quick Control Deck`.
//!
//! ## What This Module Owns
//! - Active MPRIS player card (`mpris_card`) with:
//!   - Bounded `48×48` CPU `gdk4::MemoryTexture` album art (`LRU(4)` cache, safe local `file://`
//!     path validation, zero network fetch, cleared on `unrealize` so `0` persistent DMA-BUF).
//!   - Track title/artist (`.nyx-user-content`) and Previous / PlayPause / Next transport buttons.
//!   - Multi-player switcher pill (shown when `> 1` eligible MPRIS players are active).
//!   - Interactive playback scrubber / progress bar with `tnum` elapsed/total time (`MM:SS / MM:SS`)
//!     wired to MPRIS `SetPosition` / `Seek`. Ticker runs at `1 Hz` ONLY while Quick Deck is mapped
//!     and playing (`0%` CPU when hidden or paused).
//! - Live Hardware Telemetry footer card (`tele_card`) featuring real detected CPU/GPU/RAM metrics,
//!   bounded `VecDeque<f32>` history ring buffers, smooth theme-synced Cairo CPU/GPU sparkline
//!   waveforms (`gtk4::DrawingArea`), and a 1-click Studio jump button (`tele_studio_btn` ->
//!   `StudioTab::PerformanceGaming` / `"perf-cockpit"`).
//! - Graceful degradation when no GPU is detected (`gpu_wave` hidden, GPU label shows `--`).
//!
//! ## What This Module Does NOT Own
//! - Hardware telemetry polling (`daemon/surfaces_lifecycle.rs` + `backend/`) or MPRIS D-Bus
//!   method calls (`selandia-sys`).

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, Instant};

use gtk4::prelude::*;
use selandia_design::{Rgb, tr};
use selandia_ipc::{MediaCommand, StudioTab, UiLocale};
use selandia_sys::dbus_services::{
    clamp_mpris_seek_position_us, cycle_mpris_player_bus, select_mpris_track,
};
use selandia_sys::{MprisPlaybackStatus, MprisTrackInfo, SystemTelemetrySnapshot};
use tokio::sync::mpsc::UnboundedSender;

use super::{build_studio_jump_button, set_accessible_tooltip};
use crate::state::{ShellModel, UiEvent};

pub(super) const MAX_WAVEFORM_SAMPLES: usize = 28;
pub(super) const ALBUM_ART_CACHE_CAP: usize = 4;
const ALBUM_ART_SIZE_PX: i32 = 48;
const MAX_ALBUM_ART_FILE_BYTES: u64 = 8 * 1024 * 1024;

/// Strict bounded `LRU(4)` cache of decoded `48×48` CPU `gdk4::MemoryTexture` album art thumbnails.
/// Cleared on Quick Deck `unrealize` so zero textures linger while the surface is closed.
#[derive(Default)]
pub(super) struct AlbumArtCache {
    entries: VecDeque<(PathBuf, gdk4::MemoryTexture)>,
}

impl AlbumArtCache {
    pub(super) fn get(&mut self, path: &Path) -> Option<gdk4::MemoryTexture> {
        let pos = self.entries.iter().position(|(p, _)| p == path)?;
        let entry = self.entries.remove(pos)?;
        let tex = entry.1.clone();
        self.entries.push_back(entry);
        Some(tex)
    }

    pub(super) fn insert(&mut self, path: PathBuf, tex: gdk4::MemoryTexture) {
        if let Some(pos) = self.entries.iter().position(|(p, _)| p == &path) {
            self.entries.remove(pos);
        }
        while self.entries.len() >= ALBUM_ART_CACHE_CAP {
            self.entries.pop_front();
        }
        self.entries.push_back((path, tex));
    }

    pub(super) fn clear(&mut self) {
        self.entries.clear();
    }

    #[cfg(test)]
    pub(super) fn len(&self) -> usize {
        self.entries.len()
    }

    #[cfg(test)]
    pub(super) fn contains(&self, path: &Path) -> bool {
        self.entries.iter().any(|(p, _)| p == path)
    }
}

#[derive(Clone, Copy)]
pub(super) struct WaveformPalette {
    pub cpu_stroke: Rgb,
    pub gpu_stroke: Rgb,
    pub sunken: Rgb,
    pub grid: Rgb,
}

impl WaveformPalette {
    fn from_model(model: &ShellModel) -> Self {
        Self {
            cpu_stroke: model.theme.roles.accent,
            gpu_stroke: model.theme.roles.secondary,
            sunken: model.theme.roles.surface_sunken,
            grid: model.theme.roles.hairline,
        }
    }
}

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

impl MediaTelemetrySection {
    pub(super) fn build(
        model: &ShellModel,
        gap: i32,
        jump_icon: &str,
        ui_tx: &UnboundedSender<UiEvent>,
    ) -> Self {
        let loc = model.locale();
        let mpris_players: Rc<RefCell<Vec<MprisTrackInfo>>> = Rc::new(RefCell::new(Vec::new()));
        let selected_bus: Rc<RefCell<Option<String>>> = Rc::new(RefCell::new(None));
        let active_bus: Rc<RefCell<Option<String>>> = Rc::new(RefCell::new(None));
        let art_cache = Rc::new(RefCell::new(AlbumArtCache::default()));
        let art_url_loaded = Rc::new(RefCell::new(None));
        let art_gen = Rc::new(Cell::new(0_u64));
        let base_pos_us = Rc::new(Cell::new(0_i64));
        let base_pos_at: Rc<RefCell<Option<Instant>>> = Rc::new(RefCell::new(None));
        let active_length_us = Rc::new(Cell::new(None));
        let active_playing = Rc::new(Cell::new(false));
        let is_mapped = Rc::new(Cell::new(false));
        let suppress_seek_signals = Rc::new(Cell::new(false));
        let seek_debounce_id: Rc<RefCell<Option<glib::SourceId>>> = Rc::new(RefCell::new(None));
        let playback_tick_id: Rc<RefCell<Option<glib::SourceId>>> = Rc::new(RefCell::new(None));

        // 1. MPRIS Media Player Card 2.0 (Art + Metadata + Transport + Switcher + Scrubber)
        let mpris_card = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
        mpris_card.add_css_class("nyx-bento-card");

        let top_row = gtk4::Box::new(gtk4::Orientation::Horizontal, gap.min(10));
        let mpris_art_image = gtk4::Image::from_icon_name("audio-x-generic-symbolic");
        mpris_art_image.set_pixel_size(ALBUM_ART_SIZE_PX);
        mpris_art_image.set_size_request(ALBUM_ART_SIZE_PX, ALBUM_ART_SIZE_PX);
        mpris_art_image.set_valign(gtk4::Align::Center);
        mpris_art_image.set_overflow(gtk4::Overflow::Hidden);

        let mpris_meta_col = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
        mpris_meta_col.set_hexpand(true);
        mpris_meta_col.set_valign(gtk4::Align::Center);
        let mpris_title = gtk4::Label::new(None);
        mpris_title.set_halign(gtk4::Align::Start);
        mpris_title.set_ellipsize(pango::EllipsizeMode::End);
        let mpris_artist = gtk4::Label::new(None);
        mpris_artist.add_css_class("nyx-caption");
        mpris_artist.set_halign(gtk4::Align::Start);
        mpris_artist.set_ellipsize(pango::EllipsizeMode::End);
        mpris_meta_col.append(&mpris_title);
        mpris_meta_col.append(&mpris_artist);

        let make_transport_click = |cmd: MediaCommand, btn: &gtk4::Button| {
            let tx = ui_tx.clone();
            let sel = Rc::clone(&selected_bus);
            btn.connect_clicked(move |_| {
                if let Some(bus) = sel.borrow().clone() {
                    let _ = tx.send(UiEvent::MprisPlayerControl {
                        bus_name: bus,
                        command: cmd,
                    });
                } else {
                    let _ = tx.send(UiEvent::MediaControl(cmd));
                }
            });
        };

        let mpris_prev_btn = gtk4::Button::from_icon_name("media-skip-backward-symbolic");
        mpris_prev_btn.add_css_class("nyx-icon-btn");
        mpris_prev_btn.set_valign(gtk4::Align::Center);
        mpris_prev_btn.set_cursor_from_name(Some("pointer"));
        make_transport_click(MediaCommand::Previous, &mpris_prev_btn);

        let mpris_play_btn = gtk4::Button::from_icon_name("media-playback-start-symbolic");
        mpris_play_btn.add_css_class("nyx-action-btn");
        mpris_play_btn.set_valign(gtk4::Align::Center);
        mpris_play_btn.set_cursor_from_name(Some("pointer"));
        make_transport_click(MediaCommand::PlayPause, &mpris_play_btn);

        let mpris_next_btn = gtk4::Button::from_icon_name("media-skip-forward-symbolic");
        mpris_next_btn.add_css_class("nyx-icon-btn");
        mpris_next_btn.set_valign(gtk4::Align::Center);
        mpris_next_btn.set_cursor_from_name(Some("pointer"));
        make_transport_click(MediaCommand::Next, &mpris_next_btn);

        top_row.append(&mpris_art_image);
        top_row.append(&mpris_meta_col);
        top_row.append(&mpris_prev_btn);
        top_row.append(&mpris_play_btn);
        top_row.append(&mpris_next_btn);
        mpris_card.append(&top_row);

        // Multi-player switcher row (only visible when >1 eligible players exist)
        let mpris_player_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        mpris_player_row.set_visible(false);
        let mpris_player_btn = gtk4::Button::new();
        mpris_player_btn.add_css_class("nyx-chip");
        mpris_player_btn.set_cursor_from_name(Some("pointer"));
        let player_btn_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 4);
        let player_switch_icon = gtk4::Image::from_icon_name("media-playlist-shuffle-symbolic");
        player_switch_icon.set_pixel_size(12);
        let mpris_player_lbl = gtk4::Label::new(None);
        mpris_player_lbl.add_css_class("nyx-user-content");
        mpris_player_lbl.set_ellipsize(pango::EllipsizeMode::End);
        mpris_player_lbl.set_max_width_chars(20);
        let mpris_player_count_lbl = gtk4::Label::new(None);
        mpris_player_count_lbl.add_css_class("nyx-caption");
        mpris_player_count_lbl.add_css_class("nyx-tabular");
        player_btn_box.append(&player_switch_icon);
        player_btn_box.append(&mpris_player_lbl);
        player_btn_box.append(&mpris_player_count_lbl);
        mpris_player_btn.set_child(Some(&player_btn_box));
        {
            let tx = ui_tx.clone();
            let players_ref = Rc::clone(&mpris_players);
            let sel_ref = Rc::clone(&selected_bus);
            let active_ref = Rc::clone(&active_bus);
            mpris_player_btn.connect_clicked(move |_| {
                let list = players_ref.borrow();
                let current = sel_ref
                    .borrow()
                    .clone()
                    .or_else(|| active_ref.borrow().clone());
                if let Some(next_bus) = cycle_mpris_player_bus(&list, current.as_deref(), 1) {
                    *sel_ref.borrow_mut() = Some(next_bus.clone());
                    let _ = tx.send(UiEvent::SelectMprisPlayer(next_bus));
                }
            });
        }
        mpris_player_row.append(&mpris_player_btn);
        mpris_card.append(&mpris_player_row);

        // Interactive playback scrubber row with `tnum` elapsed/total (`MM:SS / MM:SS`)
        let mpris_scrubber_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
        mpris_scrubber_row.set_visible(false);
        let mpris_seek_scale = gtk4::Scale::with_range(gtk4::Orientation::Horizontal, 0.0, 1.0, 1.0);
        mpris_seek_scale.add_css_class("nyx-tactile-slider");
        mpris_seek_scale.set_draw_value(false);
        mpris_seek_scale.set_hexpand(true);
        mpris_seek_scale.set_cursor_from_name(Some("pointer"));
        let mpris_time_lbl = gtk4::Label::new(Some("00:00 / 00:00"));
        mpris_time_lbl.add_css_class("nyx-caption");
        mpris_time_lbl.add_css_class("nyx-tabular");
        {
            let tx = ui_tx.clone();
            let sup = Rc::clone(&suppress_seek_signals);
            let deb = Rc::clone(&seek_debounce_id);
            let len_ref = Rc::clone(&active_length_us);
            let pos_ref = Rc::clone(&base_pos_us);
            let at_ref = Rc::clone(&base_pos_at);
            let bus_ref = Rc::clone(&active_bus);
            let time_lbl_ref = mpris_time_lbl.clone();
            mpris_seek_scale.connect_value_changed(move |sc| {
                if sup.get() {
                    return;
                }
                let Some(len_us) = len_ref.get().filter(|&l| l > 0) else {
                    return;
                };
                let target_us =
                    clamp_mpris_seek_position_us((sc.value() * 1_000_000.0).round() as i64, Some(len_us));
                pos_ref.set(target_us);
                *at_ref.borrow_mut() = Some(Instant::now());
                time_lbl_ref.set_text(&format_mpris_elapsed_total(target_us, Some(len_us)));

                if let Some(prev) = deb.borrow_mut().take() {
                    prev.remove();
                }
                let tx_d = tx.clone();
                let bus_d = bus_ref.borrow().clone();
                let deb_clear = Rc::clone(&deb);
                let src = glib::timeout_add_local_once(Duration::from_millis(90), move || {
                    deb_clear.borrow_mut().take();
                    let _ = tx_d.send(UiEvent::MprisSeek {
                        bus_name: bus_d,
                        position_us: target_us,
                    });
                });
                *deb.borrow_mut() = Some(src);
            });
        }
        mpris_scrubber_row.append(&mpris_seek_scale);
        mpris_scrubber_row.append(&mpris_time_lbl);
        mpris_card.append(&mpris_scrubber_row);

        // 2. Live Hardware Telemetry Card + On-Demand CPU/GPU Cairo Waveforms
        let tele_card = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
        tele_card.add_css_class("nyx-preview-pane");

        let tele_hdr_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        let tele_hdr = gtk4::Label::new(Some(tr(loc, "硬件实时遥测", "Hardware Telemetry")));
        tele_hdr.add_css_class("nyx-overline");
        tele_hdr.set_halign(gtk4::Align::Start);
        tele_hdr.set_hexpand(true);

        let tele_studio_btn = build_studio_jump_button(
            jump_icon,
            StudioTab::PerformanceGaming,
            "perf-cockpit",
            ui_tx,
        );
        tele_hdr_row.append(&tele_hdr);
        tele_hdr_row.append(&tele_studio_btn);
        tele_card.append(&tele_hdr_row);

        let cpu_history = Rc::new(RefCell::new(VecDeque::with_capacity(MAX_WAVEFORM_SAMPLES)));
        let gpu_history = Rc::new(RefCell::new(VecDeque::with_capacity(MAX_WAVEFORM_SAMPLES)));
        let palette = Rc::new(Cell::new(WaveformPalette::from_model(model)));

        let cpu_wave = gtk4::DrawingArea::builder()
            .content_height(28)
            .hexpand(true)
            .build();
        {
            let hist = Rc::clone(&cpu_history);
            let pal = Rc::clone(&palette);
            cpu_wave.set_draw_func(move |_, cr, w, h| {
                let p = pal.get();
                draw_compact_waveform(
                    cr,
                    f64::from(w),
                    f64::from(h),
                    &hist.borrow(),
                    p.cpu_stroke,
                    p.sunken,
                    p.grid,
                );
            });
        }

        let gpu_wave = gtk4::DrawingArea::builder()
            .content_height(28)
            .hexpand(true)
            .build();
        {
            let hist = Rc::clone(&gpu_history);
            let pal = Rc::clone(&palette);
            gpu_wave.set_draw_func(move |_, cr, w, h| {
                let p = pal.get();
                draw_compact_waveform(
                    cr,
                    f64::from(w),
                    f64::from(h),
                    &hist.borrow(),
                    p.gpu_stroke,
                    p.sunken,
                    p.grid,
                );
            });
        }

        let tele_grid = gtk4::Grid::new();
        tele_grid.set_column_spacing(8);
        tele_grid.set_row_spacing(3);

        let (tele_cpu_key, tele_cpu_val) = build_telemetry_row("CPU");
        let (tele_gpu_key, tele_gpu_val) = build_telemetry_row("GPU");
        let (tele_mem_key, tele_mem_val) = build_telemetry_row(tr(loc, "内存", "RAM"));

        tele_grid.attach(&tele_cpu_key, 0, 0, 1, 1);
        tele_grid.attach(&tele_cpu_val, 1, 0, 1, 1);
        tele_grid.attach(&cpu_wave, 0, 1, 2, 1);
        tele_grid.attach(&tele_gpu_key, 0, 2, 1, 1);
        tele_grid.attach(&tele_gpu_val, 1, 2, 1, 1);
        tele_grid.attach(&gpu_wave, 0, 3, 2, 1);
        tele_grid.attach(&tele_mem_key, 0, 4, 1, 1);
        tele_grid.attach(&tele_mem_val, 1, 4, 1, 1);

        tele_card.append(&tele_grid);

        Self {
            mpris_card,
            mpris_art_image,
            mpris_title,
            mpris_artist,
            mpris_prev_btn,
            mpris_play_btn,
            mpris_next_btn,
            mpris_player_row,
            mpris_player_btn,
            mpris_player_lbl,
            mpris_player_count_lbl,
            mpris_scrubber_row,
            mpris_seek_scale,
            mpris_time_lbl,
            mpris_players,
            selected_bus,
            active_bus,
            art_cache,
            art_url_loaded,
            art_gen,
            base_pos_us,
            base_pos_at,
            active_length_us,
            active_playing,
            is_mapped,
            suppress_seek_signals,
            seek_debounce_id,
            playback_tick_id,
            tele_card,
            tele_hdr,
            tele_studio_btn,
            tele_cpu_key,
            tele_cpu_val,
            cpu_wave,
            tele_gpu_key,
            tele_gpu_val,
            gpu_wave,
            tele_mem_key,
            tele_mem_val,
            cpu_history,
            gpu_history,
            palette,
            last_tele_sig: Cell::new(None),
        }
    }

    pub(super) fn bind_window_lifecycle(
        &self,
        window: &gtk4::ApplicationWindow,
        ui_tx: &UnboundedSender<UiEvent>,
    ) {
        {
            let tx_map = ui_tx.clone();
            let mapped = Rc::clone(&self.is_mapped);
            let pos_ref = Rc::clone(&self.base_pos_us);
            let at_ref = Rc::clone(&self.base_pos_at);
            let len_ref = Rc::clone(&self.active_length_us);
            let playing_ref = Rc::clone(&self.active_playing);
            let sup_ref = Rc::clone(&self.suppress_seek_signals);
            let tick_slot = Rc::clone(&self.playback_tick_id);
            let scale = self.mpris_seek_scale.clone();
            let time_lbl = self.mpris_time_lbl.clone();
            window.connect_map(move |_| {
                mapped.set(true);
                let _ = tx_map.send(UiEvent::RefreshMprisPlayers);
                if playing_ref.get()
                    && len_ref.get().is_some_and(|l| l > 0)
                    && tick_slot.borrow().is_none()
                {
                    let pos_r = Rc::clone(&pos_ref);
                    let at_r = Rc::clone(&at_ref);
                    let len_r = Rc::clone(&len_ref);
                    let play_r = Rc::clone(&playing_ref);
                    let map_r = Rc::clone(&mapped);
                    let sup_r = Rc::clone(&sup_ref);
                    let slot_r = Rc::clone(&tick_slot);
                    let sc = scale.clone();
                    let tl = time_lbl.clone();
                    let src = glib::timeout_add_local(Duration::from_secs(1), move || {
                        if !map_r.get() || !play_r.get() {
                            slot_r.borrow_mut().take();
                            return glib::ControlFlow::Break;
                        }
                        let Some(len_us) = len_r.get().filter(|&l| l > 0) else {
                            slot_r.borrow_mut().take();
                            return glib::ControlFlow::Break;
                        };
                        let elapsed_us = at_r.borrow().map_or(0_i64, |t| {
                            i64::try_from(t.elapsed().as_micros()).unwrap_or(0)
                        });
                        let cur_us = clamp_mpris_seek_position_us(
                            pos_r.get().saturating_add(elapsed_us),
                            Some(len_us),
                        );
                        sup_r.set(true);
                        sc.set_value((cur_us as f64) / 1_000_000.0);
                        tl.set_text(&format_mpris_elapsed_total(cur_us, Some(len_us)));
                        sup_r.set(false);
                        glib::ControlFlow::Continue
                    });
                    *tick_slot.borrow_mut() = Some(src);
                }
            });
        }
        {
            let mapped = Rc::clone(&self.is_mapped);
            let tick_slot = Rc::clone(&self.playback_tick_id);
            let deb_slot = Rc::clone(&self.seek_debounce_id);
            window.connect_unmap(move |_| {
                mapped.set(false);
                if let Some(src) = tick_slot.borrow_mut().take() {
                    src.remove();
                }
                if let Some(src) = deb_slot.borrow_mut().take() {
                    src.remove();
                }
            });
        }
        {
            let mapped = Rc::clone(&self.is_mapped);
            let tick_slot = Rc::clone(&self.playback_tick_id);
            let deb_slot = Rc::clone(&self.seek_debounce_id);
            let art_gen = Rc::clone(&self.art_gen);
            let art_cache = Rc::clone(&self.art_cache);
            let art_url = Rc::clone(&self.art_url_loaded);
            let art_img = self.mpris_art_image.clone();
            window.connect_unrealize(move |_| {
                mapped.set(false);
                if let Some(src) = tick_slot.borrow_mut().take() {
                    src.remove();
                }
                if let Some(src) = deb_slot.borrow_mut().take() {
                    src.remove();
                }
                art_gen.set(art_gen.get().wrapping_add(1));
                art_cache.borrow_mut().clear();
                art_url.borrow_mut().take();
                art_img.set_icon_name(Some("audio-x-generic-symbolic"));
            });
        }
    }

    pub(super) fn update_mpris_players(&self, tracks: Vec<MprisTrackInfo>, model: &ShellModel) {
        *self.mpris_players.borrow_mut() = tracks;
        self.sync_mpris_card(model);
    }

    fn stop_playback_timer(&self) {
        if let Some(src) = self.playback_tick_id.borrow_mut().take() {
            src.remove();
        }
    }

    fn sync_playback_timer(&self) {
        let should_run = self.is_mapped.get()
            && self.active_playing.get()
            && self.active_length_us.get().is_some_and(|l| l > 0);
        if !should_run {
            self.stop_playback_timer();
            return;
        }
        if self.playback_tick_id.borrow().is_some() {
            return;
        }
        let pos_ref = Rc::clone(&self.base_pos_us);
        let at_ref = Rc::clone(&self.base_pos_at);
        let len_ref = Rc::clone(&self.active_length_us);
        let playing_ref = Rc::clone(&self.active_playing);
        let mapped_ref = Rc::clone(&self.is_mapped);
        let sup_ref = Rc::clone(&self.suppress_seek_signals);
        let tick_slot = Rc::clone(&self.playback_tick_id);
        let scale = self.mpris_seek_scale.clone();
        let time_lbl = self.mpris_time_lbl.clone();

        let src = glib::timeout_add_local(Duration::from_secs(1), move || {
            if !mapped_ref.get() || !playing_ref.get() {
                tick_slot.borrow_mut().take();
                return glib::ControlFlow::Break;
            }
            let Some(len_us) = len_ref.get().filter(|&l| l > 0) else {
                tick_slot.borrow_mut().take();
                return glib::ControlFlow::Break;
            };
            let elapsed_us = at_ref
                .borrow()
                .map_or(0_i64, |t| i64::try_from(t.elapsed().as_micros()).unwrap_or(0));
            let cur_us =
                clamp_mpris_seek_position_us(pos_ref.get().saturating_add(elapsed_us), Some(len_us));
            sup_ref.set(true);
            scale.set_value((cur_us as f64) / 1_000_000.0);
            time_lbl.set_text(&format_mpris_elapsed_total(cur_us, Some(len_us)));
            sup_ref.set(false);
            glib::ControlFlow::Continue
        });
        *self.playback_tick_id.borrow_mut() = Some(src);
    }

    fn apply_album_art(&self, art_url: Option<&str>) {
        let Some(url) = art_url.filter(|u| !u.trim().is_empty()) else {
            self.art_gen.set(self.art_gen.get().wrapping_add(1));
            self.art_url_loaded.borrow_mut().take();
            self.mpris_art_image
                .set_icon_name(Some("audio-x-generic-symbolic"));
            return;
        };
        if self.art_url_loaded.borrow().as_deref() == Some(url) {
            return;
        }
        let Some(path) = validate_local_art_path(url) else {
            self.art_gen.set(self.art_gen.get().wrapping_add(1));
            self.art_url_loaded.borrow_mut().take();
            self.mpris_art_image
                .set_icon_name(Some("audio-x-generic-symbolic"));
            return;
        };
        if let Some(cached) = self.art_cache.borrow_mut().get(&path) {
            *self.art_url_loaded.borrow_mut() = Some(url.to_string());
            self.mpris_art_image.set_paintable(Some(&cached));
            return;
        }

        let my_gen = self.art_gen.get().wrapping_add(1);
        self.art_gen.set(my_gen);
        *self.art_url_loaded.borrow_mut() = Some(url.to_string());
        self.mpris_art_image
            .set_icon_name(Some("audio-x-generic-symbolic"));

        let gen_ref = Rc::clone(&self.art_gen);
        let cache_ref = Rc::clone(&self.art_cache);
        let img_ref = self.mpris_art_image.clone();
        let path_for_decode = path.clone();

        glib::MainContext::default().spawn_local(async move {
            let decoded = gio::spawn_blocking(move || decode_album_art_rgba48(&path_for_decode))
                .await
                .ok()
                .flatten();
            if gen_ref.get() != my_gen {
                return;
            }
            if let Some((rgba, w, h)) = decoded {
                let bytes = glib::Bytes::from_owned(rgba);
                let tex = gdk4::MemoryTexture::new(
                    w,
                    h,
                    gdk4::MemoryFormat::R8g8b8a8,
                    &bytes,
                    (w as usize) * 4,
                );
                cache_ref.borrow_mut().insert(path, tex.clone());
                img_ref.set_paintable(Some(&tex));
            }
        });
    }

    fn sync_mpris_card(&self, model: &ShellModel) {
        let loc = model.locale();
        set_accessible_tooltip(&self.mpris_prev_btn, tr(loc, "上一曲", "Previous Track"));
        set_accessible_tooltip(&self.mpris_play_btn, tr(loc, "播放或暂停", "Play / Pause"));
        set_accessible_tooltip(&self.mpris_next_btn, tr(loc, "下一曲", "Next Track"));
        set_accessible_tooltip(
            &self.mpris_player_btn,
            tr(loc, "切换活跃播放器", "Switch Active Player"),
        );
        set_accessible_tooltip(
            &self.mpris_seek_scale,
            tr(loc, "拖动调整播放进度", "Seek Playback Position"),
        );

        let players = self.mpris_players.borrow();
        let preferred = self.selected_bus.borrow().clone();
        let resolved_track = if !players.is_empty() {
            select_mpris_track(&players, preferred.as_deref()).cloned()
        } else {
            model.mpris.clone()
        };

        // Multi-player switcher pill visibility (shown strictly when >1 eligible players exist)
        let multi = players.len() > 1;
        self.mpris_player_row.set_visible(multi);
        if multi && let Some(ref active) = resolved_track {
            let idx = players
                .iter()
                .position(|p| p.bus_name == active.bus_name)
                .unwrap_or(0);
            self.mpris_player_lbl.set_text(&active.player_identity);
            self.mpris_player_count_lbl
                .set_text(&format!("{}/{}", idx + 1, players.len()));
        }

        let has_track = resolved_track.is_some();
        self.mpris_prev_btn.set_sensitive(has_track);
        self.mpris_play_btn.set_sensitive(has_track);
        self.mpris_next_btn.set_sensitive(has_track);

        if let Some(ref track) = resolved_track {
            *self.active_bus.borrow_mut() = Some(track.bus_name.clone());
            self.mpris_title.add_css_class("nyx-user-content");
            self.mpris_artist.add_css_class("nyx-user-content");
            self.mpris_title.set_text(if track.title.is_empty() {
                &track.player_identity
            } else {
                &track.title
            });
            self.mpris_artist.set_text(if track.artist.is_empty() {
                &track.player_identity
            } else {
                &track.artist
            });
            self.mpris_play_btn
                .set_icon_name(if track.status == MprisPlaybackStatus::Playing {
                    "media-playback-pause-symbolic"
                } else {
                    "media-playback-start-symbolic"
                });

            self.apply_album_art(track.art_url.as_deref());

            let playing = track.status == MprisPlaybackStatus::Playing;
            self.active_playing.set(playing);
            self.active_length_us.set(track.length_us);
            self.base_pos_us.set(track.position_us.max(0));
            *self.base_pos_at.borrow_mut() = playing.then(Instant::now);

            if let Some(len_us) = track.length_us.filter(|&l| l > 0) {
                let clamped = clamp_mpris_seek_position_us(track.position_us, Some(len_us));
                self.mpris_scrubber_row.set_visible(true);
                self.suppress_seek_signals.set(true);
                self.mpris_seek_scale
                    .set_range(0.0, ((len_us as f64) / 1_000_000.0).max(1.0));
                self.mpris_seek_scale
                    .set_value((clamped as f64) / 1_000_000.0);
                self.mpris_time_lbl
                    .set_text(&format_mpris_elapsed_total(clamped, Some(len_us)));
                self.suppress_seek_signals.set(false);
            } else {
                self.mpris_scrubber_row.set_visible(false);
            }
        } else {
            self.active_bus.borrow_mut().take();
            self.selected_bus.borrow_mut().take();
            self.active_playing.set(false);
            self.active_length_us.set(None);
            self.base_pos_us.set(0);
            self.base_pos_at.borrow_mut().take();
            self.mpris_scrubber_row.set_visible(false);
            self.mpris_title.remove_css_class("nyx-user-content");
            self.mpris_artist.remove_css_class("nyx-user-content");
            self.mpris_title
                .set_text(tr(loc, "暂无活跃媒体播放", "No Active Media"));
            self.mpris_artist
                .set_text(tr(loc, "启动播放器以控制媒体", "Start a player to control media"));
            self.mpris_play_btn
                .set_icon_name("media-playback-start-symbolic");
            self.apply_album_art(None);
        }

        self.sync_playback_timer();
    }

    pub(super) fn sync_theme_only(&self, model: &ShellModel) {
        self.palette.set(WaveformPalette::from_model(model));
        if self.cpu_wave.is_visible() {
            self.cpu_wave.queue_draw();
        }
        if self.gpu_wave.is_visible() {
            self.gpu_wave.queue_draw();
        }
    }

    pub(super) fn sync_from_model(&self, model: &ShellModel) {
        let loc = model.locale();
        self.palette.set(WaveformPalette::from_model(model));

        self.sync_mpris_card(model);

        self.tele_hdr
            .set_text(tr(loc, "硬件实时遥测", "Hardware Telemetry"));
        set_accessible_tooltip(
            &self.tele_studio_btn,
            tr(
                loc,
                "前往 Studio 处理器与显卡监控",
                "Open Studio CPU & GPU Telemetry",
            ),
        );
        self.cpu_wave.set_tooltip_text(Some(tr(
            loc,
            "CPU 实时负载波形",
            "Live CPU Utilization Waveform",
        )));
        self.gpu_wave.set_tooltip_text(Some(tr(
            loc,
            "GPU 实时负载波形",
            "Live GPU Utilization Waveform",
        )));

        // Hardware Telemetry 2-column grid + on-demand Cairo waveform append
        self.tele_cpu_key.set_text("CPU");
        self.tele_mem_key.set_text(tr(loc, "内存", "RAM"));
        if let Some(ref tele) = model.telemetry {
            let cpu_temp = tele
                .cpu
                .package_temp_c
                .map(|t| format!("{t:.0}°C"))
                .unwrap_or_else(|| "--°C".into());
            let cpu_val = format!(
                "{:>3.0}% · {} · {}MHz",
                tele.cpu.usage_percent, cpu_temp, tele.cpu.cur_freq_mhz
            );
            self.tele_cpu_val.set_text(&cpu_val);
            self.tele_cpu_val.set_tooltip_text(Some(&cpu_val));

            let has_gpu = if let Some(gpu) = tele.primary_gpu() {
                let model_clean = gpu.info.model_name.trim();
                let gpu_key = if model_clean.is_empty() {
                    "GPU".to_string()
                } else {
                    format!("GPU {model_clean}")
                };
                self.tele_gpu_key.set_text(&gpu_key);
                self.tele_gpu_key.set_tooltip_text(Some(&gpu_key));

                let vram_used_gib = (gpu.vram_used_bytes as f64) / (1024.0 * 1024.0 * 1024.0);
                let vram_tot_gib = (gpu.vram_total_bytes as f64) / (1024.0 * 1024.0 * 1024.0);
                let watts = gpu
                    .power_watts
                    .map(|w| format!("{w:.0}W"))
                    .unwrap_or_else(|| "--W".into());
                let gtemp = gpu
                    .pkg_temp_c
                    .map(|t| format!("{t:.0}°C"))
                    .unwrap_or_else(|| "--°C".into());
                let gpu_val = match loc {
                    UiLocale::ZhCn => format!(
                        "{:>3.0}% · 显存 {:.1}GiB / {:.1}GiB · {} · {}",
                        gpu.busy_percent, vram_used_gib, vram_tot_gib, watts, gtemp
                    ),
                    UiLocale::EnUs => format!(
                        "{:>3.0}% · VRAM {:.1}GiB / {:.1}GiB · {} · {}",
                        gpu.busy_percent, vram_used_gib, vram_tot_gib, watts, gtemp
                    ),
                };
                let gpu_full = format!("{gpu_key}: {gpu_val}");
                self.tele_gpu_val.set_text(&gpu_val);
                self.tele_gpu_val.set_tooltip_text(Some(&gpu_full));
                true
            } else {
                self.tele_gpu_key.set_text("GPU");
                self.tele_gpu_val.set_text("--");
                let tip = tr(loc, "未检测到显卡设备", "No GPU detected");
                self.tele_gpu_key.set_tooltip_text(Some(tip));
                self.tele_gpu_val.set_tooltip_text(Some(tip));
                false
            };
            self.gpu_wave.set_visible(has_gpu);

            let ram_used_gib = (tele.memory.used_bytes as f64) / (1024.0 * 1024.0 * 1024.0);
            let ram_tot_gib = (tele.memory.total_bytes as f64) / (1024.0 * 1024.0 * 1024.0);
            let mem_val = format!(
                "{:>3.0}% · {:.1}GiB / {:.1}GiB",
                tele.memory.usage_percent, ram_used_gib, ram_tot_gib
            );
            self.tele_mem_val.set_text(&mem_val);
            self.tele_mem_val.set_tooltip_text(Some(&mem_val));

            let sig = compute_telemetry_sample_signature(tele);
            if self.last_tele_sig.get() != Some(sig) {
                self.last_tele_sig.set(Some(sig));
                push_waveform_sample(&mut self.cpu_history.borrow_mut(), tele.cpu.usage_percent);
                if let Some(gpu) = tele.primary_gpu() {
                    push_waveform_sample(&mut self.gpu_history.borrow_mut(), gpu.busy_percent);
                }
            }
            if self.cpu_wave.is_mapped() {
                self.cpu_wave.queue_draw();
            }
            if self.gpu_wave.is_mapped() {
                self.gpu_wave.queue_draw();
            }
        } else {
            self.tele_cpu_val.set_text("--");
            self.tele_cpu_val.set_tooltip_text(None);
            self.tele_gpu_key.set_text("GPU");
            self.tele_gpu_key.set_tooltip_text(None);
            self.tele_gpu_val.set_text("--");
            self.tele_gpu_val.set_tooltip_text(None);
            self.tele_mem_val.set_text("--");
            self.tele_mem_val.set_tooltip_text(None);
            self.gpu_wave.set_visible(false);
        }
    }
}

pub(super) fn push_waveform_sample(buf: &mut VecDeque<f32>, val: f32) {
    if buf.len() >= MAX_WAVEFORM_SAMPLES {
        buf.pop_front();
    }
    let clean = if val.is_finite() {
        val.clamp(0.0, 100.0)
    } else {
        0.0
    };
    buf.push_back(clean);
}

pub(super) fn compute_telemetry_sample_signature(tele: &SystemTelemetrySnapshot) -> u64 {
    // Quantize floating-point metrics to 0.1% / 0.1°C / 0.1W so sub-pixel sensor jitter does not
    // force spurious waveform pushes every 1.5s.
    let q10 = |v: f32| -> i32 {
        if v.is_finite() {
            (v * 10.0).round() as i32
        } else {
            i32::MIN
        }
    };
    let mut h = DefaultHasher::new();
    q10(tele.cpu.usage_percent).hash(&mut h);
    tele.cpu.cur_freq_mhz.hash(&mut h);
    tele.cpu.package_temp_c.map(q10).hash(&mut h);
    tele.memory.used_bytes.hash(&mut h);
    if let Some(gpu) = tele.primary_gpu() {
        q10(gpu.busy_percent).hash(&mut h);
        gpu.vram_used_bytes.hash(&mut h);
        gpu.cur_freq_mhz.hash(&mut h);
        gpu.power_watts.map(q10).hash(&mut h);
    }
    h.finish()
}

pub(super) fn draw_compact_waveform(
    cr: &cairo::Context,
    w: f64,
    h: f64,
    samples: &VecDeque<f32>,
    stroke_rgb: Rgb,
    sunken_rgb: Rgb,
    grid_rgb: Rgb,
) {
    if w <= 1.0 || h <= 1.0 {
        return;
    }

    // Sunken rounded pill backdrop
    let rad = 6.0_f64.min(w * 0.5).min(h * 0.5);
    cr.new_sub_path();
    cr.arc(w - rad, rad, rad, -std::f64::consts::FRAC_PI_2, 0.0);
    cr.arc(w - rad, h - rad, rad, 0.0, std::f64::consts::FRAC_PI_2);
    cr.arc(rad, h - rad, rad, std::f64::consts::FRAC_PI_2, std::f64::consts::PI);
    cr.arc(rad, rad, rad, std::f64::consts::PI, 1.5 * std::f64::consts::PI);
    cr.close_path();
    let _ = cr.save();
    cr.clip_preserve();
    // Adaptive translucent well matching light/dark glass aesthetics instead of heavy fixed 0.88 slab.
    let well_alpha = if sunken_rgb.relative_luminance() > 0.4 {
        0.62
    } else {
        0.74
    };
    cr.set_source_rgba(
        f64::from(sunken_rgb.r) / 255.0,
        f64::from(sunken_rgb.g) / 255.0,
        f64::from(sunken_rgb.b) / 255.0,
        well_alpha,
    );
    let _ = cr.fill();

    // Subtle 25% / 50% / 75% oscilloscope reference guides
    cr.set_source_rgba(
        f64::from(grid_rgb.r) / 255.0,
        f64::from(grid_rgb.g) / 255.0,
        f64::from(grid_rgb.b) / 255.0,
        0.22,
    );
    cr.set_line_width(0.8);
    cr.set_dash(&[2.5, 3.5], 0.0);
    for frac in [0.25, 0.5, 0.75] {
        let gy = (h * frac).round() + 0.5;
        cr.move_to(0.0, gy);
        cr.line_to(w, gy);
        let _ = cr.stroke();
    }
    cr.set_dash(&[], 0.0);

    if samples.is_empty() {
        let _ = cr.restore();
        return;
    }

    let sr = f64::from(stroke_rgb.r) / 255.0;
    let sg = f64::from(stroke_rgb.g) / 255.0;
    let sb = f64::from(stroke_rgb.b) / 255.0;
    let pad_top = 3.0;
    let pad_bot = 3.0;
    let usable_h = (h - pad_top - pad_bot).max(4.0);

    if samples.len() == 1 {
        let norm = (f64::from(samples[0]) / 100.0).clamp(0.04, 1.0);
        let y = pad_top + usable_h * (1.0 - norm);
        cr.set_source_rgba(sr, sg, sb, 0.24);
        cr.rectangle(0.0, y, w, h - y);
        let _ = cr.fill();

        cr.set_source_rgba(sr, sg, sb, 0.92);
        cr.set_line_width(1.6);
        cr.move_to(0.0, y);
        cr.line_to(w, y);
        let _ = cr.stroke();
        let _ = cr.restore();
        return;
    }

    let step_x = w / ((samples.len() - 1) as f64);
    let pts: Vec<(f64, f64)> = samples
        .iter()
        .enumerate()
        .map(|(i, &v)| {
            let x = (i as f64) * step_x;
            let norm = (f64::from(v) / 100.0).clamp(0.03, 1.0);
            let y = pad_top + usable_h * (1.0 - norm);
            (x, y)
        })
        .collect();

    let trace_curve = |ctx: &cairo::Context| {
        ctx.move_to(pts[0].0, pts[0].1);
        for i in 0..pts.len() - 1 {
            let p0 = if i == 0 { pts[0] } else { pts[i - 1] };
            let p1 = pts[i];
            let p2 = pts[i + 1];
            let p3 = if i + 2 < pts.len() {
                pts[i + 2]
            } else {
                pts[i + 1]
            };

            let cp1x = p1.0 + (p2.0 - p0.0) / 6.0;
            let cp1y = (p1.1 + (p2.1 - p0.1) / 6.0).clamp(1.5, h - 1.5);
            let cp2x = p2.0 - (p3.0 - p1.0) / 6.0;
            let cp2y = (p2.1 - (p3.1 - p1.1) / 6.0).clamp(1.5, h - 1.5);
            ctx.curve_to(cp1x, cp1y, cp2x, cp2y, p2.0, p2.1);
        }
    };

    let grad = cairo::LinearGradient::new(0.0, 0.0, 0.0, h);
    grad.add_color_stop_rgba(0.0, sr, sg, sb, 0.38);
    grad.add_color_stop_rgba(0.75, sr, sg, sb, 0.10);
    grad.add_color_stop_rgba(1.0, sr, sg, sb, 0.02);

    cr.new_path();
    trace_curve(cr);
    cr.line_to(w, h);
    cr.line_to(0.0, h);
    cr.close_path();
    let _ = cr.set_source(&grad);
    let _ = cr.fill();

    cr.new_path();
    trace_curve(cr);
    cr.set_source_rgba(sr, sg, sb, 0.96);
    cr.set_line_width(1.75);
    cr.set_line_cap(cairo::LineCap::Round);
    cr.set_line_join(cairo::LineJoin::Round);
    let _ = cr.stroke();

    if let Some(&(lx, ly)) = pts.last() {
        let dot_x = (lx - 2.5).max(2.5);
        // Translucent luminous halo behind live sample dot
        cr.set_source_rgba(sr, sg, sb, 0.28);
        cr.arc(dot_x, ly, 4.4, 0.0, std::f64::consts::TAU);
        let _ = cr.fill();
        cr.set_source_rgba(sr, sg, sb, 1.0);
        cr.arc(dot_x, ly, 2.1, 0.0, std::f64::consts::TAU);
        let _ = cr.fill();
    }

    // Subtle inset specular rim around the oscilloscope well
    cr.new_sub_path();
    cr.arc(w - rad, rad, (rad - 0.5).max(0.5), -std::f64::consts::FRAC_PI_2, 0.0);
    cr.arc(w - rad, h - rad, (rad - 0.5).max(0.5), 0.0, std::f64::consts::FRAC_PI_2);
    cr.arc(rad, h - rad, (rad - 0.5).max(0.5), std::f64::consts::FRAC_PI_2, std::f64::consts::PI);
    cr.arc(rad, rad, (rad - 0.5).max(0.5), std::f64::consts::PI, 1.5 * std::f64::consts::PI);
    cr.close_path();
    cr.set_source_rgba(
        f64::from(grid_rgb.r) / 255.0,
        f64::from(grid_rgb.g) / 255.0,
        f64::from(grid_rgb.b) / 255.0,
        0.24,
    );
    cr.set_line_width(1.0);
    let _ = cr.stroke();

    let _ = cr.restore();
}

fn build_telemetry_row(key: &str) -> (gtk4::Label, gtk4::Label) {
    let k = gtk4::Label::new(Some(key));
    k.add_css_class("nyx-telemetry-value");
    k.add_css_class("nyx-caption");
    k.set_halign(gtk4::Align::Start);
    k.set_xalign(0.0);
    k.set_ellipsize(pango::EllipsizeMode::End);
    k.set_max_width_chars(18);

    let v = gtk4::Label::new(Some("--"));
    v.add_css_class("nyx-telemetry-value");
    v.add_css_class("nyx-caption");
    v.set_halign(gtk4::Align::Start);
    v.set_xalign(0.0);
    v.set_hexpand(true);
    v.set_ellipsize(pango::EllipsizeMode::End);
    (k, v)
}

/// Format an MPRIS microsecond timestamp as `MM:SS` (`H:MM:SS` when `>= 1h`).
/// Negative values clamp cleanly to `00:00`.
pub(super) fn format_mpris_time_us(us: i64) -> String {
    let total_secs = (us.max(0) as u64) / 1_000_000;
    let hours = total_secs / 3600;
    let mins = (total_secs % 3600) / 60;
    let secs = total_secs % 60;
    if hours > 0 {
        format!("{hours}:{mins:02}:{secs:02}")
    } else {
        format!("{mins:02}:{secs:02}")
    }
}

/// Format `MM:SS / MM:SS` elapsed vs total duration for the MPRIS scrubber readout.
pub(super) fn format_mpris_elapsed_total(pos_us: i64, len_us: Option<i64>) -> String {
    let clamped = clamp_mpris_seek_position_us(pos_us, len_us);
    let total = len_us.filter(|&l| l > 0).unwrap_or(0);
    format!(
        "{} / {}",
        format_mpris_time_us(clamped),
        format_mpris_time_us(total)
    )
}

/// Strictly validate a local `file://` MPRIS `mpris:artUrl` against safe path rules.
/// Rejects remote URLs (`http://`, `https://`, `data:`), remote hosts, NUL bytes, non-image
/// extensions, directories, and oversized files (`> 8 MiB`).
pub(super) fn validate_local_art_path(art_url: &str) -> Option<PathBuf> {
    let rest = art_url.trim().strip_prefix("file://")?;
    let raw_path = if rest.starts_with('/') {
        rest
    } else {
        let after_host = rest.strip_prefix("localhost/")?;
        return validate_decoded_art_path(&format!("/{after_host}"));
    };
    validate_decoded_art_path(raw_path)
}

fn validate_decoded_art_path(raw_path: &str) -> Option<PathBuf> {
    let decoded = percent_decode_utf8(raw_path)?;
    if decoded.contains('\0') || !decoded.starts_with('/') {
        return None;
    }
    let path = PathBuf::from(&decoded);
    if path.components().any(|c| matches!(c, std::path::Component::ParentDir)) {
        return None;
    }
    let ext = path.extension()?.to_str()?.to_ascii_lowercase();
    if !matches!(
        ext.as_str(),
        "png" | "jpg" | "jpeg" | "webp" | "gif" | "bmp" | "avif"
    ) {
        return None;
    }
    let meta = std::fs::metadata(&path).ok()?;
    if !meta.is_file() || meta.len() > MAX_ALBUM_ART_FILE_BYTES {
        return None;
    }
    Some(path)
}

fn percent_decode_utf8(input: &str) -> Option<String> {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            if i + 2 >= bytes.len() {
                return None;
            }
            let hi = (bytes[i + 1] as char).to_digit(16)?;
            let lo = (bytes[i + 2] as char).to_digit(16)?;
            out.push(((hi << 4) | lo) as u8);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

fn decode_album_art_rgba48(path: &Path) -> Option<(Vec<u8>, i32, i32)> {
    let meta = std::fs::metadata(path).ok()?;
    if !meta.is_file() || meta.len() > MAX_ALBUM_ART_FILE_BYTES {
        return None;
    }
    let pb = gtk4::gdk_pixbuf::Pixbuf::from_file_at_scale(
        path,
        ALBUM_ART_SIZE_PX,
        ALBUM_ART_SIZE_PX,
        true,
    )
    .ok()?;
    let w = pb.width().clamp(1, ALBUM_ART_SIZE_PX) as usize;
    let h = pb.height().clamp(1, ALBUM_ART_SIZE_PX) as usize;
    let channels = pb.n_channels().max(3) as usize;
    let rowstride = pb.rowstride().max(0) as usize;
    // SAFETY: Reading immutable pixel slice owned by `pb` while `pb` remains alive.
    let raw = unsafe { pb.pixels() };
    if raw.len()
        < rowstride
            .saturating_mul(h.saturating_sub(1))
            .saturating_add(w * channels)
    {
        return None;
    }
    let mut rgba = Vec::with_capacity(w * h * 4);
    for y in 0..h {
        let row = &raw[y * rowstride..];
        for x in 0..w {
            let off = x * channels;
            let r = row[off];
            let g = row[off + 1];
            let b = row[off + 2];
            let a = if channels >= 4 { row[off + 3] } else { 255 };
            rgba.extend_from_slice(&[r, g, b, a]);
        }
    }
    Some((rgba, w as i32, h as i32))
}
