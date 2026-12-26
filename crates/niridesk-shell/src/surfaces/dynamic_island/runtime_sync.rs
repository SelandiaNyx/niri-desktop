//! Runtime lifecycle bindings, focus/hover/scrubbing getters, 1 Hz playback ticker,
//! bounded LRU(4) album art loading, model sync, and adaptive transport controls.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::{Duration, Instant};

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::dbus_services::{clamp_mpris_seek_position_us, select_mpris_track};
use niridesk_sys::{MprisPlaybackStatus, MprisTrackInfo};
use tokio::sync::mpsc::UnboundedSender;

use super::DynamicIslandSurface;
use super::types::ISLAND_ART_SIZE_PX;
use super::view_build::set_accessible_tooltip;
use crate::state::{ShellModel, UiEvent};
use crate::surfaces::mpris_shared::{
    decode_album_art_rgba, format_mpris_time_us, sanitize_mpris_labels, set_user_content_class,
    validate_local_art_path,
};
use crate::surfaces::{
    anchor_dynamic_island, animate_revealer_close, animate_revealer_open,
    trigger_reliable_focus_grab,
};

impl DynamicIslandSurface {
    pub(super) fn bind_window_lifecycle(&self, ui_tx: &UnboundedSender<UiEvent>) {
        {
            let tx_map = ui_tx.clone();
            let mapped = Rc::clone(&self.is_mapped);
            let pos_ref = Rc::clone(&self.base_pos_us);
            let at_ref = Rc::clone(&self.base_pos_at);
            let len_ref = Rc::clone(&self.active_length_us);
            let playing_ref = Rc::clone(&self.active_playing);
            let scrub_ref = Rc::clone(&self.is_scrubbing);
            let sup_ref = Rc::clone(&self.suppress_seek_signals);
            let tick_slot = Rc::clone(&self.playback_tick_id);
            let scale_weak = self.seek_scale.downgrade();
            let el_lbl_weak = self.elapsed_label.downgrade();
            self.window.connect_map(move |_| {
                mapped.set(true);
                let _ = tx_map.send(UiEvent::RefreshMprisPlayers);
                if playing_ref.get()
                    && len_ref.get().is_some_and(|l| l > 0)
                    && tick_slot.borrow().is_none()
                    && let (Some(scale), Some(el_lbl)) =
                        (scale_weak.upgrade(), el_lbl_weak.upgrade())
                {
                    spawn_island_progress_ticker(
                        &pos_ref,
                        &at_ref,
                        &len_ref,
                        &playing_ref,
                        &mapped,
                        &scrub_ref,
                        &sup_ref,
                        &tick_slot,
                        &scale,
                        &el_lbl,
                    );
                }
            });
        }
        {
            let mapped = Rc::clone(&self.is_mapped);
            let inside = Rc::clone(&self.pointer_inside);
            let scrub = Rc::clone(&self.is_scrubbing);
            let had_focus = Rc::clone(&self.had_active_focus);
            let tick_slot = Rc::clone(&self.playback_tick_id);
            let deb_slot = Rc::clone(&self.seek_debounce_id);
            self.window.connect_unmap(move |_| {
                mapped.set(false);
                inside.set(false);
                scrub.set(false);
                had_focus.set(false);
                let tick_src = tick_slot.borrow_mut().take();
                if let Some(src) = tick_src {
                    src.remove();
                }
                let deb_src = deb_slot.borrow_mut().take();
                if let Some(src) = deb_src {
                    src.remove();
                }
            });
        }
        {
            let mapped = Rc::clone(&self.is_mapped);
            let inside = Rc::clone(&self.pointer_inside);
            let scrub = Rc::clone(&self.is_scrubbing);
            let had_focus = Rc::clone(&self.had_active_focus);
            let tick_slot = Rc::clone(&self.playback_tick_id);
            let deb_slot = Rc::clone(&self.seek_debounce_id);
            let art_gen = Rc::clone(&self.art_gen);
            let art_cache = Rc::clone(&self.art_cache);
            let art_url = Rc::clone(&self.art_url_loaded);
            let art_img_weak = self.art_image.downgrade();
            self.window.connect_unrealize(move |_| {
                mapped.set(false);
                inside.set(false);
                scrub.set(false);
                had_focus.set(false);
                let tick_src = tick_slot.borrow_mut().take();
                if let Some(src) = tick_src {
                    src.remove();
                }
                let deb_src = deb_slot.borrow_mut().take();
                if let Some(src) = deb_src {
                    src.remove();
                }
                art_gen.set(art_gen.get().wrapping_add(1));
                art_cache.borrow_mut().clear();
                art_url.borrow_mut().take();
                if let Some(art_img) = art_img_weak.upgrade() {
                    art_img.set_icon_name(Some("audio-x-generic-symbolic"));
                }
            });
        }
    }

    pub fn grab_initial_focus(&self) {
        trigger_reliable_focus_grab(&self.play_btn, &self.pending_focus);
    }

    pub fn is_pointer_inside(&self) -> bool {
        self.pointer_inside.get()
    }

    pub fn is_scrubbing(&self) -> bool {
        self.is_scrubbing.get()
    }

    pub fn animate_open(&self, reduced_motion: bool) {
        animate_revealer_open(&self.revealer, 140, reduced_motion, &self.anim_gen);
    }

    pub fn animate_close(&self, reduced_motion: bool) {
        animate_revealer_close(&self.revealer, 120, reduced_motion, &self.anim_gen);
    }

    pub fn update_anchor(&self, model: &ShellModel) {
        self.revealer
            .set_transition_type(gtk4::RevealerTransitionType::Crossfade);
        self.revealer
            .set_transition_duration(if model.theme.reduced_motion { 0 } else { 140 });
        anchor_dynamic_island(&self.window, model.snapshot.rail_edge);
    }

    pub fn update_mpris_players(&self, tracks: Vec<MprisTrackInfo>, model: &ShellModel) {
        *self.mpris_players.borrow_mut() = tracks;
        self.sync_from_model(model);
    }

    pub fn handle_synthetic_key(&self, keyval: u32) -> bool {
        keyval == 0xff1b
    }

    fn stop_playback_timer(&self) {
        let src = self.playback_tick_id.borrow_mut().take();
        if let Some(src) = src {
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
        spawn_island_progress_ticker(
            &self.base_pos_us,
            &self.base_pos_at,
            &self.active_length_us,
            &self.active_playing,
            &self.is_mapped,
            &self.is_scrubbing,
            &self.suppress_seek_signals,
            &self.playback_tick_id,
            &self.seek_scale,
            &self.elapsed_label,
        );
    }

    fn apply_album_art(&self, art_url: Option<&str>) {
        let Some(url) = art_url.filter(|u| !u.trim().is_empty()) else {
            self.art_gen.set(self.art_gen.get().wrapping_add(1));
            self.art_url_loaded.borrow_mut().take();
            self.art_image
                .set_icon_name(Some("audio-x-generic-symbolic"));
            return;
        };
        if self.art_url_loaded.borrow().as_deref() == Some(url) {
            return;
        }
        let Some(path) = validate_local_art_path(url) else {
            self.art_gen.set(self.art_gen.get().wrapping_add(1));
            self.art_url_loaded.borrow_mut().take();
            self.art_image
                .set_icon_name(Some("audio-x-generic-symbolic"));
            return;
        };
        if let Some(cached) = self.art_cache.borrow_mut().get(&path) {
            *self.art_url_loaded.borrow_mut() = Some(url.to_string());
            self.art_image.set_paintable(Some(&cached));
            return;
        }

        let my_gen = self.art_gen.get().wrapping_add(1);
        self.art_gen.set(my_gen);
        *self.art_url_loaded.borrow_mut() = Some(url.to_string());
        self.art_image
            .set_icon_name(Some("audio-x-generic-symbolic"));

        let gen_ref = Rc::clone(&self.art_gen);
        let cache_ref = Rc::clone(&self.art_cache);
        let img_weak = self.art_image.downgrade();
        let path_for_decode = path.clone();

        glib::MainContext::default().spawn_local(async move {
            let decoded =
                gio::spawn_blocking(move || decode_album_art_rgba(&path_for_decode, ISLAND_ART_SIZE_PX))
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

    /// Synchronize metadata, progress scrubber, album art, and state-adaptive transport controls.
    pub fn sync_from_model(&self, model: &ShellModel) {
        let loc = model.locale();
        self.locale.set(loc);
        self.window
            .set_title(Some(tr(loc, "NiriDesk 灵动岛", "NiriDesk Dynamic Island")));
        set_accessible_tooltip(
            &self.close_btn,
            tr(loc, "收起灵动岛 (Esc)", "Collapse Dynamic Island (Esc)"),
        );
        set_accessible_tooltip(
            &self.player_switch_btn,
            tr(loc, "切换活跃播放器", "Switch Active Player"),
        );
        set_accessible_tooltip(
            &self.seek_scale,
            tr(loc, "拖动或点击调整播放进度", "Drag or click to seek"),
        );

        let players = self.mpris_players.borrow();
        let preferred = self.selected_bus.borrow().clone();
        let resolved_track = if !players.is_empty() {
            select_mpris_track(&players, preferred.as_deref()).cloned()
        } else {
            model.mpris.clone()
        };

        let multi = players.len() > 1;
        self.player_switch_btn.set_visible(multi);
        if multi && let Some(ref active) = resolved_track {
            let idx = players
                .iter()
                .position(|p| p.bus_name == active.bus_name)
                .unwrap_or(0);
            self.player_count_label
                .set_text(&format!("{}/{}", idx + 1, players.len()));
        }

        let has_track = resolved_track.is_some();
        self.has_track.set(has_track);
        self.left_btn.set_sensitive(has_track);
        self.play_btn.set_sensitive(has_track);
        self.right_btn.set_sensitive(has_track);

        if let Some(ref track) = resolved_track {
            let clean = sanitize_mpris_labels(track, loc);
            *self.active_bus.borrow_mut() = Some(track.bus_name.clone());
            set_user_content_class(&self.title_label, clean.title_is_user_content);
            set_user_content_class(&self.subtitle_label, clean.subtitle_is_user_content);
            self.title_label.set_text(&clean.title);
            self.subtitle_label.set_text(&clean.subtitle);

            let playing = track.status == MprisPlaybackStatus::Playing;
            self.active_playing.set(playing);
            if playing {
                self.status_dot.add_css_class("playing");
            } else {
                self.status_dot.remove_css_class("playing");
            }
            let status_txt = match track.status {
                MprisPlaybackStatus::Playing => tr(loc, "正在播放", "Playing"),
                MprisPlaybackStatus::Paused => tr(loc, "已暂停", "Paused"),
                MprisPlaybackStatus::Stopped => tr(loc, "播放已结束", "Finished"),
            };
            self.status_label.set_text(status_txt);
            if !clean.player_identity.is_empty() {
                self.player_name_label
                    .set_text(&format!("· {}", clean.player_identity));
                self.player_name_label.set_visible(true);
            } else {
                self.player_name_label.set_visible(false);
            }

            // State-adaptive left/center/right controls:
            //   Playing        -> [ ⏪ -15s ] [ ⏸ ] [ +15s ⏩ ]
            //   Paused/Stopped -> [ ⏮ ]       [ ▶ ] [ ⏭ ]
            self.apply_adaptive_transport_ui(playing, loc);
            self.apply_album_art(track.art_url.as_deref());

            self.active_length_us.set(track.length_us);
            self.base_pos_us.set(track.position_us.max(0));
            *self.base_pos_at.borrow_mut() = playing.then(Instant::now);

            if let Some(len_us) = track.length_us.filter(|&l| l > 0) {
                let clamped = clamp_mpris_seek_position_us(track.position_us, Some(len_us));
                self.scrubber_box.set_visible(true);
                if !self.is_scrubbing.get() {
                    self.suppress_seek_signals.set(true);
                    self.seek_scale
                        .set_range(0.0, ((len_us as f64) / 1_000_000.0).max(1.0));
                    self.seek_scale.set_value((clamped as f64) / 1_000_000.0);
                    self.elapsed_label.set_text(&format_mpris_time_us(clamped));
                    self.total_label.set_text(&format_mpris_time_us(len_us));
                    self.suppress_seek_signals.set(false);
                }
            } else {
                self.scrubber_box.set_visible(false);
            }
        } else {
            self.active_bus.borrow_mut().take();
            self.selected_bus.borrow_mut().take();
            self.active_playing.set(false);
            self.active_length_us.set(None);
            self.base_pos_us.set(0);
            self.base_pos_at.borrow_mut().take();
            self.scrubber_box.set_visible(false);
            self.status_dot.remove_css_class("playing");
            self.status_label.set_text(tr(loc, "空闲", "Idle"));
            self.player_name_label.set_visible(false);
            self.title_label.remove_css_class("nd-user-content");
            self.subtitle_label.remove_css_class("nd-user-content");
            self.title_label
                .set_text(tr(loc, "暂无活跃媒体播放", "No Active Media"));
            self.subtitle_label.set_text(tr(
                loc,
                "启动播放器后可在此直接控制进度与切歌",
                "Start a player to control playback & progress",
            ));
            self.apply_adaptive_transport_ui(false, loc);
            self.apply_album_art(None);
        }

        self.sync_playback_timer();
    }

    fn apply_adaptive_transport_ui(&self, playing: bool, loc: UiLocale) {
        if playing {
            self.left_icon
                .set_icon_name(Some("media-seek-backward-symbolic"));
            self.left_seek_label.set_visible(true);
            set_accessible_tooltip(
                &self.left_btn,
                tr(loc, "快退 15 秒 (←)", "Rewind 15s (←)"),
            );

            self.play_icon
                .set_icon_name(Some("media-playback-pause-symbolic"));
            set_accessible_tooltip(&self.play_btn, tr(loc, "暂停 (空格)", "Pause (Space)"));

            self.right_icon
                .set_icon_name(Some("media-seek-forward-symbolic"));
            self.right_seek_label.set_visible(true);
            set_accessible_tooltip(
                &self.right_btn,
                tr(loc, "快进 15 秒 (→)", "Forward 15s (→)"),
            );
        } else {
            self.left_icon
                .set_icon_name(Some("media-skip-backward-symbolic"));
            self.left_seek_label.set_visible(false);
            set_accessible_tooltip(
                &self.left_btn,
                tr(loc, "上一首 (←)", "Previous Track (←)"),
            );

            self.play_icon
                .set_icon_name(Some("media-playback-start-symbolic"));
            set_accessible_tooltip(&self.play_btn, tr(loc, "播放 (空格)", "Play (Space)"));

            self.right_icon
                .set_icon_name(Some("media-skip-forward-symbolic"));
            self.right_seek_label.set_visible(false);
            set_accessible_tooltip(
                &self.right_btn,
                tr(loc, "下一首 (→)", "Next Track (→)"),
            );
        }
    }
}

// Flat Rc/Weak handles for the 1 Hz GLib timer closure (10 args) avoid a transient wrapper struct.
#[allow(clippy::too_many_arguments)]
fn spawn_island_progress_ticker(
    pos_ref: &Rc<Cell<i64>>,
    at_ref: &Rc<RefCell<Option<Instant>>>,
    len_ref: &Rc<Cell<Option<i64>>>,
    playing_ref: &Rc<Cell<bool>>,
    mapped_ref: &Rc<Cell<bool>>,
    scrub_ref: &Rc<Cell<bool>>,
    sup_ref: &Rc<Cell<bool>>,
    tick_slot: &Rc<RefCell<Option<glib::SourceId>>>,
    scale: &gtk4::Scale,
    el_lbl: &gtk4::Label,
) {
    let pos_r = Rc::clone(pos_ref);
    let at_r = Rc::clone(at_ref);
    let len_r = Rc::clone(len_ref);
    let play_r = Rc::clone(playing_ref);
    let map_r = Rc::clone(mapped_ref);
    let sc_r = Rc::clone(scrub_ref);
    let sup_r = Rc::clone(sup_ref);
    let slot_r = Rc::clone(tick_slot);
    let scale_w = scale.downgrade();
    let el_w = el_lbl.downgrade();

    let src = glib::timeout_add_local(Duration::from_secs(1), move || {
        if !map_r.get() || !play_r.get() {
            slot_r.borrow_mut().take();
            return glib::ControlFlow::Break;
        }
        let (Some(len_us), Some(scale_c), Some(el_c)) = (
            len_r.get().filter(|&l| l > 0),
            scale_w.upgrade(),
            el_w.upgrade(),
        ) else {
            slot_r.borrow_mut().take();
            return glib::ControlFlow::Break;
        };
        if sc_r.get() {
            return glib::ControlFlow::Continue;
        }
        let elapsed_us = at_r
            .borrow()
            .map_or(0_i64, |t| i64::try_from(t.elapsed().as_micros()).unwrap_or(0));
        let cur_us =
            clamp_mpris_seek_position_us(pos_r.get().saturating_add(elapsed_us), Some(len_us));
        sup_r.set(true);
        scale_c.set_value((cur_us as f64) / 1_000_000.0);
        el_c.set_text(&format_mpris_time_us(cur_us));
        sup_r.set(false);
        glib::ControlFlow::Continue
    });
    *tick_slot.borrow_mut() = Some(src);
}

