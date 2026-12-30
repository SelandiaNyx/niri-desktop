//! Interactive signal wiring for Card `"wallpapers-playlist"`: async `Next Now`, 2-step
//! `confirm_destructive` Clear Playlist, Shuffle/Anti-Repeat switches, and debounced bidirectional
//! wallpaper audio volume & mute persistence.
//!
//! - **What this file owns**: `PlaylistActionRefs` and `wire_playlist_card_actions`.
//! - **Explicitly does NOT own**: Card widget construction (`card.rs`), queue rows (`queue_list.rs`),
//!   or pure badge formatters (`helpers.rs`).

use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::{DaemonRequest, UiLocale};
use crate::domains::wallpapers::Change;
use niridesk_sys::wallpaper_engine::pick_next_anti_repeat;
use niridesk_sys::PlaylistOrder;

use crate::domains::{DomainCoordinator, confirm_destructive};
use crate::runtime::StudioRuntime;

use super::super::{WallpaperDomainShared, sync_audio_mute_visual};
use super::helpers::{
    clamp_audio_volume, collect_rotation_candidate_keys, format_clear_playlist_confirm,
};

pub(super) struct PlaylistActionRefs {
    pub(super) next_now_btn: gtk4::Button,
    pub(super) pl_clear_btn: gtk4::Button,
    pub(super) shuffle_switch: gtk4::Switch,
    pub(super) anti_repeat_switch: gtk4::Switch,
    pub(super) audio_scale: gtk4::Scale,
    pub(super) audio_vol_lbl: gtk4::Label,
    pub(super) audio_mute_sw: gtk4::Switch,
    pub(super) persist_playlist_state: Rc<dyn Fn()>,
    pub(super) rebuild_queue_list: Rc<dyn Fn()>,
}

pub(super) fn wire_playlist_card_actions(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    shared: &WallpaperDomainShared,
    loc: UiLocale,
    refs: PlaylistActionRefs,
) {
    let PlaylistActionRefs {
        next_now_btn,
        pl_clear_btn,
        shuffle_switch,
        anti_repeat_switch,
        audio_scale,
        audio_vol_lbl,
        audio_mute_sw,
        persist_playlist_state,
        rebuild_queue_list,
    } = refs;

    // Sync queue list when Gallery toggles playlist membership or rescans library.
    // Hold a Weak handle because `queue_list_box`'s destroy-cleared slot owns the rebuilder;
    // a strong clone here would keep the entire playlist card alive inside `shared`.
    {
        let reb_q = Rc::downgrade(&rebuild_queue_list);
        shared.on_playlist_changed(Rc::new(move || {
            if let Some(reb) = reb_q.upgrade() {
                reb();
            }
        }));
    }

    // Wire async `Next Now` quick trigger (never blocks GTK main thread)
    {
        let rt = runtime.clone();
        let sh = shared.clone();
        let coord_n = coord.clone();
        next_now_btn.connect_clicked(move |btn| {
            if !rt.read_only_mode {
                super::super::selection::choose(
                    &rt,
                    &coord_n,
                    &sh,
                    btn,
                    None,
                    DaemonRequest::WallpaperCycle,
                    loc,
                );
                return;
            }
            let (lib_items, cur_key, pl_snap, rating_filter) = {
                let items = sh.library_items.borrow().clone();
                let st = sh.wp_state.borrow();
                let cur = sh
                    .active_applied_key
                    .borrow()
                    .clone()
                    .or_else(|| st.selection.as_ref().map(|s| s.path.clone()));
                (items, cur, st.playlist.clone(), st.rating_filter.clone())
            };

            let use_anti_repeat = pl_snap.anti_repeat
                && PlaylistOrder::from_legacy(&pl_snap.order) == PlaylistOrder::Shuffle;
            let picked_key = if use_anti_repeat {
                let candidates =
                    collect_rotation_candidate_keys(&lib_items, &pl_snap.items, &rating_filter);
                let seed = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map_or(0x9e37_79b9_7f4a_7c15, |d| d.as_nanos() as u64)
                    | 1;
                pick_next_anti_repeat(
                    &candidates,
                    cur_key.as_deref(),
                    &pl_snap.recent_history,
                    seed,
                )
            } else {
                None
            };

            {
                let candidate_preview = picked_key.or_else(|| {
                    let candidates =
                        collect_rotation_candidate_keys(&lib_items, &pl_snap.items, &rating_filter);
                    let seed = std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .map_or(1, |d| d.as_nanos() as u64)
                        | 1;
                    pick_next_anti_repeat(
                        &candidates,
                        cur_key.as_deref(),
                        &pl_snap.recent_history,
                        seed,
                    )
                });
                if let Some(next_path) = candidate_preview {
                    sh.wp_state
                        .borrow_mut()
                        .playlist
                        .push_recent_history(&next_path, 32);
                    *sh.active_applied_key.borrow_mut() = Some(next_path);
                    sh.trigger_gallery_refresh();
                    coord_n.toast(tr(
                        loc,
                        "预览模式：已验证智能防重切换下一张壁纸。",
                        "Preview mode: next wallpaper anti-repeat switch verified.",
                    ));
                } else {
                    coord_n.toast(tr(
                        loc,
                        "当前没有可切换的候选壁纸。",
                        "No candidate wallpapers available to switch.",
                    ));
                }
            }
        });
    }

    // Wire 2-step confirmed Clear Playlist button.
    // Downgrade `persist_playlist_state` and `rebuild_queue_list` because both capture
    // strong clones of `pl_clear_btn` (direct widget -> signal -> closure -> widget cycle).
    {
        let rt = runtime.clone();
        let sh = shared.clone();
        let coord_c = coord.clone();
        let persist_fn = Rc::downgrade(&persist_playlist_state);
        let reb_q = Rc::downgrade(&rebuild_queue_list);

        pl_clear_btn.connect_clicked(move |btn| {
            if rt.read_only_mode {
                return;
            }
            let queue_len = sh.wp_state.borrow().playlist.items.len();
            if queue_len == 0 {
                btn.set_visible(false);
                btn.set_sensitive(false);
                return;
            }
            let (heading, body, accept) = format_clear_playlist_confirm(queue_len, loc);
            let sh_ok = sh.clone();
            let persist_ok = persist_fn.clone();
            let reb_ok = reb_q.clone();
            let coord_ok = coord_c.clone();

            confirm_destructive(Some(btn), heading, &body, accept, move || {
                sh_ok.wp_state.borrow_mut().clear_playlist_items();
                if let Some(persist) = persist_ok.upgrade() {
                    persist();
                }
                if let Some(reb) = reb_ok.upgrade() {
                    reb();
                }
                sh_ok.trigger_gallery_refresh();
                coord_ok.toast(tr(
                    loc,
                    "已清空壁纸播放列表。",
                    "Cleared wallpaper playlist.",
                ));
            });
        });
    }

    // Wire Shuffle & Anti-Repeat switches.
    // Downgrade `persist_playlist_state` because it holds strong clones of both switches.
    {
        let st_ref = Rc::clone(&shared.wp_state);
        let save = Rc::downgrade(&persist_playlist_state);
        shuffle_switch.connect_state_set(move |_, active| {
            let order = if active {
                PlaylistOrder::Shuffle
            } else {
                PlaylistOrder::Sequential
            };
            st_ref.borrow_mut().playlist.order = order.as_legacy_str().to_string();
            if let Some(save) = save.upgrade() {
                save();
            }
            glib::Propagation::Proceed
        });
    }
    {
        let st_ref = Rc::clone(&shared.wp_state);
        let save = Rc::downgrade(&persist_playlist_state);
        anti_repeat_switch.connect_state_set(move |_, active| {
            st_ref.borrow_mut().playlist.anti_repeat = active;
            if let Some(save) = save.upgrade() {
                save();
            }
            glib::Propagation::Proceed
        });
    }

    // All audio controls use the same window-owned pending write.
    let persist_audio_debounced: Rc<dyn Fn()> = {
        let sh = shared.clone();
        Rc::new(move || sh.changed(Change::Live))
    };
    {
        let sh = shared.clone();
        let lbl = audio_vol_lbl.downgrade();
        let sync_audio = Rc::clone(&persist_audio_debounced);
        audio_scale.connect_value_changed(move |sc| {
            let vol = clamp_audio_volume(sc.value());
            if let Some(label) = lbl.upgrade() {
                label.set_text(&format!("{vol}%"));
            }
            if sh.suppress_audio_feedback.get() {
                return;
            }
            let muted = {
                let mut g = sh.wp_state.borrow_mut();
                g.audio.volume = vol;
                g.audio.muted
            };
            sh.notify_audio_changed(vol, muted);
            sync_audio();
        });
    }
    {
        let sh = shared.clone();
        let sync_audio = Rc::clone(&persist_audio_debounced);
        let scale_c = audio_scale.downgrade();
        let lbl_c = audio_vol_lbl.downgrade();
        audio_mute_sw.connect_state_set(move |_, active| {
            if let (Some(scale), Some(label)) = (scale_c.upgrade(), lbl_c.upgrade()) {
                sync_audio_mute_visual(&scale, &label, active);
            }
            if sh.suppress_audio_feedback.get() {
                return glib::Propagation::Proceed;
            }
            let vol = {
                let mut g = sh.wp_state.borrow_mut();
                g.audio.muted = active;
                g.audio.volume
            };
            sh.notify_audio_changed(vol, active);
            sync_audio();
            glib::Propagation::Proceed
        });
    }
    {
        let scale_c = audio_scale.downgrade();
        let lbl_c = audio_vol_lbl.downgrade();
        let sw_c = audio_mute_sw.downgrade();
        shared.on_audio_changed(Rc::new(move |vol: u8, muted: bool| {
            let (Some(scale), Some(label), Some(sw)) =
                (scale_c.upgrade(), lbl_c.upgrade(), sw_c.upgrade())
            else {
                return;
            };
            let clamped = vol.min(100);
            scale.set_value(f64::from(clamped));
            label.set_text(&format!("{clamped}%"));
            sw.set_active(muted);
            sync_audio_mute_visual(&scale, &label, muted);
        }));
    }
}
