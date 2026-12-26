//! Main card builder for `"wallpapers-playlist"`: rotation mode segmented bar, shuffle/anti-repeat
//! switches, synchronized wallpaper audio strip, `Next Now` trigger, and 2-step Clear Playlist.
//!
//! - **What this file owns**: `build_playlist_schedule_card` and its debounced audio persistence.
//! - **Explicitly does NOT own**: Queue row rendering (`queue_list.rs`) or pure badge helpers
//!   (`helpers.rs`).

use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::{DaemonRequest, IpcClient, UiLocale};
use niridesk_sys::{PlaylistInterval, PlaylistOrder, PlaylistTrigger};

use crate::domains::{
    DomainCoordinator, build_group_label, build_list, build_list_row, build_section_card,
    build_segmented, make_pill_button, set_pointer,
};
use crate::runtime::{StudioInitialData, StudioRuntime};

use super::super::{WallpaperDomainShared, sync_audio_mute_visual};
use super::RotationOption;
use super::card_actions::{PlaylistActionRefs, wire_playlist_card_actions};
use super::helpers::{format_finish_fallback_hint, sync_playlist_badges};
use super::queue_list::{build_queue_list_rebuilder, sanitize_queue_display_text};

pub(in crate::domains::wallpapers) fn build_playlist_schedule_card(
    runtime: &StudioRuntime,
    initial: &StudioInitialData,
    coord: &DomainCoordinator,
    shared: &WallpaperDomainShared,
    loc: UiLocale,
) -> gtk4::Box {
    let (play_card, play_actions, play_body) = build_section_card(
        tr(
            loc,
            "壁纸轮播队列与定时策略",
            "Playlist Queue & Rotation Schedule",
        ),
        Some(tr(
            loc,
            "管理轮播壁纸队列顺序，配置播完切换、定时轮换周期与随机播放，并快捷调节壁纸音频音量。",
            "Reorder queued wallpapers, configure switch-on-finish or timed intervals, toggle shuffle, and adjust wallpaper audio.",
        )),
    );

    let init_pl = initial.wallpaper_state.playlist.clone();
    let pl_queue_badge = gtk4::Label::new(None);
    pl_queue_badge.add_css_class("nd-tabular");
    play_actions.append(&pl_queue_badge);

    let pl_status_badge = gtk4::Label::new(None);
    play_actions.append(&pl_status_badge);
    sync_playlist_badges(
        &pl_queue_badge,
        &pl_status_badge,
        init_pl.items.len(),
        init_pl.enabled,
        &init_pl.trigger,
        init_pl.minutes,
        &init_pl.order,
        loc,
    );

    let next_now_btn = make_pill_button(tr(loc, "立即换下一张", "Next Now"), false);
    next_now_btn.set_tooltip_text(Some(tr(
        loc,
        "按当前顺序或智能防重随机策略立即切换下一张壁纸",
        "Advance immediately to the next wallpaper using the active rotation or anti-repeat shuffle policy",
    )));
    play_actions.append(&next_now_btn);

    let pl_clear_btn = make_pill_button(tr(loc, "清空播放列表", "Clear Playlist"), false);
    pl_clear_btn.add_css_class("nd-action-danger");
    pl_clear_btn.set_tooltip_text(Some(tr(
        loc,
        "清空当前壁纸轮播队列（仅移除队列关联，不删除磁盘文件）",
        "Clear all queued wallpapers from rotation (does not delete files on disk)",
    )));
    pl_clear_btn.set_visible(!init_pl.items.is_empty());
    pl_clear_btn.set_sensitive(!runtime.read_only_mode && !init_pl.items.is_empty());
    play_actions.append(&pl_clear_btn);

    // Schedule switches & hint constructed first so `persist_playlist_state` can reference them.
    let init_trigger = init_pl.trigger_mode();
    let init_rotation = if !init_pl.enabled {
        RotationOption::Off
    } else if init_trigger == PlaylistTrigger::Finished {
        RotationOption::OnFinish
    } else {
        match init_pl.minutes {
            5 => RotationOption::Interval(PlaylistInterval::Min5),
            15 => RotationOption::Interval(PlaylistInterval::Min15),
            30 => RotationOption::Interval(PlaylistInterval::Min30),
            60 => RotationOption::Interval(PlaylistInterval::Hour1),
            _ => RotationOption::Interval(PlaylistInterval::Min15),
        }
    };

    let init_shuffle_on = PlaylistOrder::from_legacy(&init_pl.order) == PlaylistOrder::Shuffle;
    let shuffle_switch = gtk4::Switch::builder()
        .active(init_shuffle_on)
        .sensitive(init_pl.enabled)
        .valign(gtk4::Align::Center)
        .build();
    shuffle_switch.set_tooltip_text(Some(tr(
        loc,
        "按随机顺序轮播已加入队列的壁纸",
        "Randomize wallpaper playlist rotation order",
    )));
    set_pointer(&shuffle_switch);

    let anti_repeat_switch = gtk4::Switch::builder()
        .active(init_pl.anti_repeat)
        .sensitive(init_pl.enabled && init_shuffle_on)
        .valign(gtk4::Align::Center)
        .build();
    anti_repeat_switch.set_tooltip_text(Some(tr(
        loc,
        "使用洗牌袋算法在全部轮播候选播放一遍后再重洗，避免连续重复",
        "Use a Fisher-Yates shuffle deck so every candidate plays once before reshuffling with zero back-to-back repeats",
    )));
    set_pointer(&anti_repeat_switch);

    let finish_hint_lbl = gtk4::Label::new(Some(&format_finish_fallback_hint(
        init_pl.minutes,
        loc,
    )));
    finish_hint_lbl.add_css_class("nd-caption");
    finish_hint_lbl.set_halign(gtk4::Align::Start);
    finish_hint_lbl.set_wrap(true);
    finish_hint_lbl.set_xalign(0.0);
    finish_hint_lbl.set_visible(init_pl.is_finite_playback());

    // Persister for playlist config + items
    let persist_playlist_state: Rc<dyn Fn()> = {
        let rt = runtime.clone();
        let sh = shared.clone();
        let q_badge = pl_queue_badge.clone();
        let s_badge = pl_status_badge.clone();
        let finish_hint = finish_hint_lbl.clone();
        let shuf_sw = shuffle_switch.clone();
        let anti_sw = anti_repeat_switch.clone();
        let clr_btn = pl_clear_btn.clone();
        let coord_o = coord.clone();

        Rc::new(move || {
            let pl_snap = sh.wp_state.borrow().playlist.clone();
            let queue_len = pl_snap.items.len();
            let is_shuf = PlaylistOrder::from_legacy(&pl_snap.order) == PlaylistOrder::Shuffle;
            shuf_sw.set_sensitive(pl_snap.enabled);
            anti_sw.set_sensitive(pl_snap.enabled && is_shuf);
            clr_btn.set_visible(queue_len > 0);
            clr_btn.set_sensitive(!rt.read_only_mode && queue_len > 0);
            sync_playlist_badges(
                &q_badge,
                &s_badge,
                queue_len,
                pl_snap.enabled,
                &pl_snap.trigger,
                pl_snap.minutes,
                &pl_snap.order,
                loc,
            );
            finish_hint.set_text(&format_finish_fallback_hint(pl_snap.minutes, loc));
            finish_hint.set_visible(pl_snap.is_finite_playback());
            if rt.read_only_mode {
                return;
            }
            let ctrl = Arc::clone(&rt.wallpaper_ctrl);
            let sock = rt.socket_path.clone();
            let coord_p = coord_o.clone();
            coord_o.spawn_scoped(
                &rt,
                async move {
                    let save_res = {
                        let mut guard = ctrl.lock().await;
                        guard.state_mut().playlist = pl_snap;
                        guard.save_state().map_err(|e| e.to_string())
                    };
                    save_res?;
                    if let Err(err) = tokio::time::timeout(
                        Duration::from_millis(800),
                        IpcClient::send_oneshot(&sock, DaemonRequest::WallpaperReloadDisplay),
                    )
                    .await
                    .map_err(|_| "timeout".to_string())
                    .and_then(|r| r.map_err(|e| e.to_string()))
                    {
                        tracing::debug!(%err, "WallpaperReloadDisplay IPC after playlist save failed");
                    }
                    Ok::<_, String>(())
                },
                move |res| {
                    if let Err(err) = res {
                        let safe = sanitize_queue_display_text(&err, 240);
                        let msg = match loc {
                            UiLocale::ZhCn => format!("保存播放列表失败：{safe}"),
                            UiLocale::EnUs => format!("Failed saving playlist: {safe}"),
                        };
                        coord_p.toast(&msg);
                    }
                },
            );
        })
    };

    // Borderless `.nd-list` for Rotation Mode segmented bar, Shuffle Order, Anti-Repeat & Audio
    let sched_list = build_list();

    let rot_row = build_list_row(None, tr(loc, "自动轮播方式", "Rotation Mode"), None, false);
    let timer_opts: [(RotationOption, &str, Option<&str>); 6] = [
        (RotationOption::Off, tr(loc, "关闭", "Off"), None),
        (
            RotationOption::OnFinish,
            tr(loc, "播完", "On Finish"),
            Some(tr(
                loc,
                "视频播完后自动切换下一张",
                "Advance when video finishes",
            )),
        ),
        (
            RotationOption::Interval(PlaylistInterval::Min5),
            tr(loc, "5分", "5m"),
            None,
        ),
        (
            RotationOption::Interval(PlaylistInterval::Min15),
            tr(loc, "15分", "15m"),
            None,
        ),
        (
            RotationOption::Interval(PlaylistInterval::Min30),
            tr(loc, "30分", "30m"),
            None,
        ),
        (
            RotationOption::Interval(PlaylistInterval::Hour1),
            tr(loc, "1时", "1h"),
            None,
        ),
    ];
    let rot_seg = {
        let st_ref = Rc::clone(&shared.wp_state);
        let save = Rc::clone(&persist_playlist_state);
        build_segmented(&timer_opts, init_rotation, move |target_opt| {
            {
                let mut g = st_ref.borrow_mut();
                match target_opt {
                    RotationOption::Off => g.playlist.enabled = false,
                    RotationOption::OnFinish => {
                        g.playlist.enabled = true;
                        g.playlist.trigger = PlaylistTrigger::Finished.as_legacy_str().to_string();
                    }
                    RotationOption::Interval(iv) => {
                        g.playlist.enabled = true;
                        g.playlist.trigger = PlaylistTrigger::Timer.as_legacy_str().to_string();
                        g.playlist.minutes = iv.minutes();
                    }
                }
            }
            save();
        })
    };
    rot_seg.container.add_css_class("nd-tabular");
    rot_row.trailing.append(&rot_seg.container);
    sched_list.append(&rot_row.root);

    let shuf_row = build_list_row(
        None,
        tr(loc, "随机轮播顺序", "Shuffle Order"),
        Some(tr(
            loc,
            "按随机顺序轮播已加入队列的壁纸；可开启右侧防重随机算法避免连续重复。",
            "Randomize rotation order; enable Anti-Repeat on the right for zero back-to-back repeats.",
        )),
        false,
    );
    shuffle_switch.update_relation(&[gtk4::accessible::Relation::LabelledBy(&[
        shuf_row.title.upcast_ref(),
    ])]);
    let anti_lbl = gtk4::Label::new(Some(tr(loc, "防重随机", "Anti-Repeat")));
    anti_lbl.add_css_class("nd-caption");
    anti_repeat_switch.update_relation(&[gtk4::accessible::Relation::LabelledBy(&[
        anti_lbl.upcast_ref(),
    ])]);
    shuf_row.trailing.append(&shuffle_switch);
    shuf_row.trailing.append(&anti_lbl);
    shuf_row.trailing.append(&anti_repeat_switch);
    sched_list.append(&shuf_row.root);

    // Synchronized Wallpaper Audio Volume & Mute row inside the same `.nd-list`
    let init_audio = initial.wallpaper_state.audio.clone();
    let audio_row = build_list_row(
        Some("audio-volume-high-symbolic"),
        tr(loc, "壁纸音频音量", "Wallpaper Audio Volume"),
        None,
        false,
    );
    let init_vol = f64::from(init_audio.volume.min(100));
    let audio_adj = gtk4::Adjustment::new(init_vol, 0.0, 100.0, 5.0, 10.0, 0.0);
    let audio_scale = gtk4::Scale::new(gtk4::Orientation::Horizontal, Some(&audio_adj));
    audio_scale.add_css_class("nd-tactile-slider");
    audio_scale.set_draw_value(false);
    audio_scale.set_size_request(180, -1);
    audio_scale.set_valign(gtk4::Align::Center);
    audio_scale.update_property(&[gtk4::accessible::Property::Label(tr(
        loc,
        "壁纸音频音量滑块",
        "Wallpaper audio volume slider",
    ))]);
    set_pointer(&audio_scale);
    let audio_vol_lbl = gtk4::Label::new(Some(&format!("{}%", init_audio.volume.min(100))));
    audio_vol_lbl.add_css_class("nd-metric-sm");
    audio_vol_lbl.add_css_class("nd-tabular");
    audio_vol_lbl.set_width_chars(4);
    audio_vol_lbl.set_xalign(1.0);
    sync_audio_mute_visual(&audio_scale, &audio_vol_lbl, init_audio.muted);

    let audio_mute_lbl = gtk4::Label::new(Some(tr(loc, "静音", "Mute")));
    audio_mute_lbl.add_css_class("nd-caption");
    let audio_mute_sw = gtk4::Switch::builder()
        .active(init_audio.muted)
        .valign(gtk4::Align::Center)
        .build();
    audio_mute_sw.update_relation(&[gtk4::accessible::Relation::LabelledBy(&[
        audio_mute_lbl.upcast_ref(),
    ])]);
    audio_mute_sw.set_tooltip_text(Some(tr(
        loc,
        "静音所有动态与视频壁纸音频输出",
        "Mute audio output for all video and dynamic wallpapers",
    )));
    set_pointer(&audio_mute_sw);

    audio_row.trailing.append(&audio_scale);
    audio_row.trailing.append(&audio_vol_lbl);
    audio_row.trailing.append(&audio_mute_lbl);
    audio_row.trailing.append(&audio_mute_sw);
    sched_list.append(&audio_row.root);

    play_body.append(&sched_list);
    play_body.append(&finish_hint_lbl);

    // Curated Playlist Queue container (`.nd-list`)
    let queue_hdr_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let queue_hdr_lbl = build_group_label(tr(loc, "轮播播放队列", "Curated Playlist Queue"));
    queue_hdr_lbl.set_hexpand(true);
    queue_hdr_lbl.set_valign(gtk4::Align::Center);
    let browse_gal_btn = make_pill_button(tr(loc, "前往壁纸画廊添加", "Add from Gallery"), false);
    browse_gal_btn.set_tooltip_text(Some(tr(
        loc,
        "跳转到壁纸画廊浏览并加入轮播队列",
        "Switch to Gallery sub-tab to add wallpapers",
    )));
    {
        let sw = Rc::clone(&shared.switch_subtab);
        browse_gal_btn.connect_clicked(move |_| sw("gallery"));
    }
    queue_hdr_row.append(&queue_hdr_lbl);
    queue_hdr_row.append(&browse_gal_btn);
    play_body.append(&queue_hdr_row);

    let queue_list_box = build_list();
    play_body.append(&queue_list_box);

    let rebuild_queue_list = build_queue_list_rebuilder(
        runtime,
        coord,
        shared,
        &queue_list_box,
        pl_queue_badge,
        pl_status_badge,
        pl_clear_btn.clone(),
        Rc::clone(&persist_playlist_state),
        loc,
    );
    rebuild_queue_list();

    wire_playlist_card_actions(
        runtime,
        coord,
        shared,
        loc,
        PlaylistActionRefs {
            next_now_btn,
            pl_clear_btn,
            shuffle_switch,
            anti_repeat_switch,
            audio_scale,
            audio_vol_lbl,
            audio_mute_sw,
            persist_playlist_state,
            rebuild_queue_list,
        },
    );

    play_card
}
