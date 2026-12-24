//! Widget construction, window lifecycle hooks, playback scrubber timer, and bounded album art
//! decoding for `MediaTelemetrySection`.
//!
//! ## What This Module Owns
//! - `MediaTelemetrySection::build`: constructs MPRIS card 2.0 (art, metadata, transport, player
//!   switcher, debounced seek scrubber) and the hardware telemetry card with Cairo `DrawingArea`s.
//! - `bind_window_lifecycle`: starts the `1 Hz` playback tick strictly on `map` while playing and
//!   tears down timers, `art_gen`, and cached album-art textures on `unmap` / `unrealize`.
//! - `apply_album_art`: validates local `file://` paths, checks LRU-4 cache, and decodes off the
//!   GTK main thread via `gio::spawn_blocking`.

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::rc::Rc;
use std::time::{Duration, Instant};

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::{MediaCommand, StudioTab};
use niridesk_sys::MprisTrackInfo;
use niridesk_sys::dbus_services::{clamp_mpris_seek_position_us, cycle_mpris_player_bus};
use tokio::sync::mpsc::UnboundedSender;

use super::super::build_studio_jump_button;
use super::telemetry_and_sync::build_telemetry_row;
use super::waveform::{MAX_WAVEFORM_SAMPLES, WaveformPalette, draw_compact_waveform};
use super::{AlbumArtCache, MediaTelemetrySection, format_mpris_elapsed_total, validate_local_art_path};
use crate::state::{ShellModel, UiEvent};
use crate::surfaces::mpris_shared::{ALBUM_ART_SIZE_PX, decode_album_art_rgba};

impl MediaTelemetrySection {
    pub(in crate::surfaces::quick_deck) fn build(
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
        mpris_card.add_css_class("nd-bento-card");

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
        mpris_artist.add_css_class("nd-caption");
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
        mpris_prev_btn.add_css_class("nd-icon-btn");
        mpris_prev_btn.set_valign(gtk4::Align::Center);
        mpris_prev_btn.set_cursor_from_name(Some("pointer"));
        make_transport_click(MediaCommand::Previous, &mpris_prev_btn);

        let mpris_play_btn = gtk4::Button::from_icon_name("media-playback-start-symbolic");
        mpris_play_btn.add_css_class("nd-action-btn");
        mpris_play_btn.set_valign(gtk4::Align::Center);
        mpris_play_btn.set_cursor_from_name(Some("pointer"));
        make_transport_click(MediaCommand::PlayPause, &mpris_play_btn);

        let mpris_next_btn = gtk4::Button::from_icon_name("media-skip-forward-symbolic");
        mpris_next_btn.add_css_class("nd-icon-btn");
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
        mpris_player_btn.add_css_class("nd-chip");
        mpris_player_btn.set_cursor_from_name(Some("pointer"));
        let player_btn_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 4);
        let player_switch_icon = gtk4::Image::from_icon_name("media-playlist-shuffle-symbolic");
        player_switch_icon.set_pixel_size(12);
        let mpris_player_lbl = gtk4::Label::new(None);
        mpris_player_lbl.add_css_class("nd-user-content");
        mpris_player_lbl.set_ellipsize(pango::EllipsizeMode::End);
        mpris_player_lbl.set_max_width_chars(20);
        let mpris_player_count_lbl = gtk4::Label::new(None);
        mpris_player_count_lbl.add_css_class("nd-caption");
        mpris_player_count_lbl.add_css_class("nd-tabular");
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
        mpris_seek_scale.add_css_class("nd-tactile-slider");
        mpris_seek_scale.set_draw_value(false);
        mpris_seek_scale.set_hexpand(true);
        mpris_seek_scale.set_cursor_from_name(Some("pointer"));
        let mpris_time_lbl = gtk4::Label::new(Some("00:00 / 00:00"));
        mpris_time_lbl.add_css_class("nd-caption");
        mpris_time_lbl.add_css_class("nd-tabular");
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
        tele_card.add_css_class("nd-preview-pane");

        let tele_hdr_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        let tele_hdr = gtk4::Label::new(Some(tr(loc, "硬件实时遥测", "Hardware Telemetry")));
        tele_hdr.add_css_class("nd-overline");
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

    pub(in crate::surfaces::quick_deck) fn bind_window_lifecycle(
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

    pub(in crate::surfaces::quick_deck) fn update_mpris_players(
        &self,
        tracks: Vec<MprisTrackInfo>,
        model: &ShellModel,
    ) {
        *self.mpris_players.borrow_mut() = tracks;
        self.sync_mpris_card(model);
    }

    pub(super) fn stop_playback_timer(&self) {
        if let Some(src) = self.playback_tick_id.borrow_mut().take() {
            src.remove();
        }
    }

    pub(super) fn sync_playback_timer(&self) {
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

    pub(super) fn apply_album_art(&self, art_url: Option<&str>) {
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
            let decoded =
                gio::spawn_blocking(move || decode_album_art_rgba(&path_for_decode, ALBUM_ART_SIZE_PX))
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
}
