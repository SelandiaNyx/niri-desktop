//! Window lifecycle hooks, `1 Hz` playback scrubber timer, and bounded off-thread album art
//! decoding for `MediaTelemetrySection`.
//!
//! ## What This Module Owns
//! - `bind_window_lifecycle`: starts the `1 Hz` tick strictly on `map` while playing and tears
//!   down timers, `art_gen`, and cached album art textures on `unmap` / `unrealize`.
//! - `stop_playback_timer`, `sync_playback_timer`, and shared `start_playback_tick_timer`.
//! - `apply_album_art`: validates local `file://` paths, checks the `LRU(4)` cache, and decodes
//!   off the GTK main thread via `gio::spawn_blocking` guarded by `art_gen`.
//! - Pure helpers [`should_run_playback_timer`] and [`compute_tick_position_us`] for unit tests.
//!
//! ## Safety Invariants
//! - All timer and async callbacks downgrade GTK widget handles (`glib::WeakRef`) so torn-down
//!   widgets are never pinned alive and stale callbacks self-terminate with `ControlFlow::Break`.
//! - `art_gen` increments on clear, invalid URL, new decode, and `unrealize` so stale decode
//!   results are dropped without touching the current album art image or cache.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::{Duration, Instant};

use gtk4::prelude::*;
use niridesk_sys::dbus_services::clamp_mpris_seek_position_us;
use tokio::sync::mpsc::UnboundedSender;

use super::super::{MediaTelemetrySection, format_mpris_elapsed_total, validate_local_art_path};
use super::{FALLBACK_ART_ICON, PLAYBACK_TICK_SECS};
use crate::state::UiEvent;
use crate::surfaces::mpris_shared::{ALBUM_ART_SIZE_PX, decode_album_art_rgba};

/// Return `true` only when the surface is mapped, actively playing, and has a positive length.
pub(super) fn should_run_playback_timer(
    is_mapped: bool,
    active_playing: bool,
    active_length_us: Option<i64>,
) -> bool {
    is_mapped && active_playing && active_length_us.is_some_and(|l| l > 0)
}

/// Compute the clamped playback position after `elapsed` since `base_pos_us`.
pub(super) fn compute_tick_position_us(
    base_pos_us: i64,
    elapsed: Duration,
    length_us: i64,
) -> i64 {
    let elapsed_us = i64::try_from(elapsed.as_micros()).unwrap_or(i64::MAX);
    clamp_mpris_seek_position_us(base_pos_us.saturating_add(elapsed_us), Some(length_us))
}

struct PlaybackTickRefs {
    base_pos_us: Rc<Cell<i64>>,
    base_pos_at: Rc<RefCell<Option<Instant>>>,
    active_length_us: Rc<Cell<Option<i64>>>,
    active_playing: Rc<Cell<bool>>,
    is_mapped: Rc<Cell<bool>>,
    suppress_seek_signals: Rc<Cell<bool>>,
    playback_tick_id: Rc<RefCell<Option<glib::SourceId>>>,
    scale: glib::WeakRef<gtk4::Scale>,
    time_lbl: glib::WeakRef<gtk4::Label>,
}

fn start_playback_tick_timer(refs: PlaybackTickRefs) {
    if !should_run_playback_timer(
        refs.is_mapped.get(),
        refs.active_playing.get(),
        refs.active_length_us.get(),
    ) {
        return;
    }
    if refs.playback_tick_id.borrow().is_some() {
        return;
    }
    let tick_slot = Rc::clone(&refs.playback_tick_id);
    let src = glib::timeout_add_local(Duration::from_secs(PLAYBACK_TICK_SECS), move || {
        if !refs.is_mapped.get() || !refs.active_playing.get() {
            tick_slot.borrow_mut().take();
            return glib::ControlFlow::Break;
        }
        let Some(len_us) = refs.active_length_us.get().filter(|&l| l > 0) else {
            tick_slot.borrow_mut().take();
            return glib::ControlFlow::Break;
        };
        let (Some(sc), Some(tl)) = (refs.scale.upgrade(), refs.time_lbl.upgrade()) else {
            tick_slot.borrow_mut().take();
            return glib::ControlFlow::Break;
        };
        let elapsed = refs
            .base_pos_at
            .borrow()
            .map_or(Duration::ZERO, |t| t.elapsed());
        let cur_us = compute_tick_position_us(refs.base_pos_us.get(), elapsed, len_us);
        refs.suppress_seek_signals.set(true);
        sc.set_value((cur_us as f64) / 1_000_000.0);
        tl.set_text(&format_mpris_elapsed_total(cur_us, Some(len_us)));
        refs.suppress_seek_signals.set(false);
        glib::ControlFlow::Continue
    });
    *refs.playback_tick_id.borrow_mut() = Some(src);
}

fn remove_source_if_present(slot: &Rc<RefCell<Option<glib::SourceId>>>) {
    if let Some(src) = slot.borrow_mut().take() {
        src.remove();
    }
}

impl MediaTelemetrySection {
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
            let scale_weak = self.mpris_seek_scale.downgrade();
            let time_lbl_weak = self.mpris_time_lbl.downgrade();
            window.connect_map(move |_| {
                mapped.set(true);
                let _ = tx_map.send(UiEvent::RefreshMprisPlayers);
                start_playback_tick_timer(PlaybackTickRefs {
                    base_pos_us: Rc::clone(&pos_ref),
                    base_pos_at: Rc::clone(&at_ref),
                    active_length_us: Rc::clone(&len_ref),
                    active_playing: Rc::clone(&playing_ref),
                    is_mapped: Rc::clone(&mapped),
                    suppress_seek_signals: Rc::clone(&sup_ref),
                    playback_tick_id: Rc::clone(&tick_slot),
                    scale: scale_weak.clone(),
                    time_lbl: time_lbl_weak.clone(),
                });
            });
        }
        {
            let mapped = Rc::clone(&self.is_mapped);
            let tick_slot = Rc::clone(&self.playback_tick_id);
            let deb_slot = Rc::clone(&self.seek_debounce_id);
            window.connect_unmap(move |_| {
                mapped.set(false);
                remove_source_if_present(&tick_slot);
                remove_source_if_present(&deb_slot);
            });
        }
        {
            let mapped = Rc::clone(&self.is_mapped);
            let tick_slot = Rc::clone(&self.playback_tick_id);
            let deb_slot = Rc::clone(&self.seek_debounce_id);
            let art_gen = Rc::clone(&self.art_gen);
            let art_cache = Rc::clone(&self.art_cache);
            let art_url = Rc::clone(&self.art_url_loaded);
            let art_img_weak = self.mpris_art_image.downgrade();
            window.connect_unrealize(move |_| {
                mapped.set(false);
                remove_source_if_present(&tick_slot);
                remove_source_if_present(&deb_slot);
                art_gen.set(art_gen.get().wrapping_add(1));
                art_cache.borrow_mut().clear();
                art_url.borrow_mut().take();
                if let Some(art_img) = art_img_weak.upgrade() {
                    art_img.set_icon_name(Some(FALLBACK_ART_ICON));
                }
            });
        }
    }

    pub(in crate::surfaces::quick_deck::media_telemetry) fn stop_playback_timer(&self) {
        remove_source_if_present(&self.playback_tick_id);
    }

    pub(in crate::surfaces::quick_deck::media_telemetry) fn sync_playback_timer(&self) {
        if !should_run_playback_timer(
            self.is_mapped.get(),
            self.active_playing.get(),
            self.active_length_us.get(),
        ) {
            self.stop_playback_timer();
            return;
        }
        start_playback_tick_timer(PlaybackTickRefs {
            base_pos_us: Rc::clone(&self.base_pos_us),
            base_pos_at: Rc::clone(&self.base_pos_at),
            active_length_us: Rc::clone(&self.active_length_us),
            active_playing: Rc::clone(&self.active_playing),
            is_mapped: Rc::clone(&self.is_mapped),
            suppress_seek_signals: Rc::clone(&self.suppress_seek_signals),
            playback_tick_id: Rc::clone(&self.playback_tick_id),
            scale: self.mpris_seek_scale.downgrade(),
            time_lbl: self.mpris_time_lbl.downgrade(),
        });
    }

    pub(in crate::surfaces::quick_deck::media_telemetry) fn apply_album_art(
        &self,
        art_url: Option<&str>,
    ) {
        let Some(url) = art_url.filter(|u| !u.trim().is_empty()) else {
            self.reset_album_art();
            return;
        };
        if self.art_url_loaded.borrow().as_deref() == Some(url) {
            return;
        }
        let Some(path) = validate_local_art_path(url) else {
            self.reset_album_art();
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
        self.mpris_art_image.set_icon_name(Some(FALLBACK_ART_ICON));

        let gen_ref = Rc::clone(&self.art_gen);
        let cache_ref = Rc::clone(&self.art_cache);
        let img_weak = self.mpris_art_image.downgrade();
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
            let Some(img_ref) = img_weak.upgrade() else {
                return;
            };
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

    fn reset_album_art(&self) {
        self.art_gen.set(self.art_gen.get().wrapping_add(1));
        self.art_url_loaded.borrow_mut().take();
        self.mpris_art_image.set_icon_name(Some(FALLBACK_ART_ICON));
    }
}
