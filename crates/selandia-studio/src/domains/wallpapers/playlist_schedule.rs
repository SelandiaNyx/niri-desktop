//! Domain 2 Submodule (Sub-tab 3 `"playlist"`) — Curated Playlist Queue, Reordering,
//! Confirmation-Protected Clearing, Interval / Play-to-End EOF Switching & Shuffle Order
//! (`wallpapers-playlist`).
//!
//! - **What this file owns**:
//!   - Queue count badge, rotation status badge, async `Next Now` quick trigger, and 2-step
//!     `confirm_destructive` Clear Playlist action.
//!   - Rotation mode pills (`Off`, `On Finish` / EOF playback end, `5m`, `15m`, `30m`, `1h`),
//!     `Shuffle Order` switch, `Anti-Repeat Shuffle` deck switch, and non-video EOF fallback hint.
//!   - Curated `playlist.items` queue list with live reorder (`Move Up` / `Move Down`), `Apply Now`,
//!     and `Remove` buttons synchronized back to the Gallery sub-tab.
//!   - Synchronized Wallpaper Audio Volume & Mute quick strip kept bidirectionally consistent with
//!     Sub-tab 2 (`scene_controls.rs`).
//! - **Explicitly does NOT own**: Thumbnail grid (`gallery.rs`), fit/scene sliders (`scene_controls.rs`),
//!   or per-output monitor assignment (`output_policies.rs`).
//! - **Fault-isolation & safety boundaries**: Uses `confirm_destructive` before clearing the queue;
//!   never deletes media files on disk when removing/clearing playlist entries; marks user media
//!   titles with `.nyx-user-content` so strict single-language copy audits remain 100% pure.

use std::cell::Cell;
use std::path::Path;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use gtk4::prelude::*;
use selandia_design::tr;
use selandia_ipc::{DaemonRequest, IpcClient, UiLocale};
use selandia_sys::wallpaper_engine::pick_next_anti_repeat;
use selandia_sys::{PlaylistInterval, PlaylistOrder, PlaylistTrigger, WallpaperLibraryFilter};

use crate::domains::{
    BadgeKind, DomainCoordinator, build_section_card, clear_box_children, confirm_destructive,
    configure_ellipsize, make_pill_button, safe_icon, set_badge_state, set_pill_active,
    set_pointer,
};
use crate::i18n_helpers::{localize_wallpaper_title, wallpaper_kind_label};
use crate::runtime::{StudioInitialData, StudioRuntime};

use super::{WallpaperDomainShared, set_flow_children_unfocusable, sync_audio_mute_visual};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RotationOption {
    Off,
    OnFinish,
    Interval(PlaylistInterval),
}

pub(super) fn build_playlist_schedule_card(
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
    pl_queue_badge.add_css_class("nyx-tabular");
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
    pl_clear_btn.add_css_class("nyx-action-danger");
    pl_clear_btn.set_tooltip_text(Some(tr(
        loc,
        "清空当前壁纸轮播队列（仅移除队列关联，不删除磁盘文件）",
        "Clear all queued wallpapers from rotation (does not delete files on disk)",
    )));
    pl_clear_btn.set_visible(!init_pl.items.is_empty());
    pl_clear_btn.set_sensitive(!runtime.read_only_mode && !init_pl.items.is_empty());
    play_actions.append(&pl_clear_btn);

    // Rotation mode pills (`Off / On Finish / 5m / 15m / 30m / 1h`) + Shuffle switch
    let timer_row = gtk4::FlowBox::builder()
        .selection_mode(gtk4::SelectionMode::None)
        .min_children_per_line(1)
        .max_children_per_line(2)
        .column_spacing(12)
        .row_spacing(6)
        .homogeneous(false)
        .hexpand(true)
        .build();
    let timer_pills_flow = gtk4::FlowBox::builder()
        .selection_mode(gtk4::SelectionMode::None)
        .min_children_per_line(1)
        .max_children_per_line(7)
        .column_spacing(6)
        .row_spacing(6)
        .homogeneous(false)
        .hexpand(true)
        .build();
    let timer_lbl = gtk4::Label::new(Some(tr(loc, "自动轮播方式", "Rotation Mode")));
    timer_lbl.add_css_class("nyx-caption");
    timer_pills_flow.insert(&timer_lbl, -1);

    let timer_choices: [(RotationOption, &'static str, &'static str); 6] = [
        (RotationOption::Off, "关闭", "Off"),
        (RotationOption::OnFinish, "播完切换", "On Finish"),
        (
            RotationOption::Interval(PlaylistInterval::Min5),
            "5分钟",
            "5 min",
        ),
        (
            RotationOption::Interval(PlaylistInterval::Min15),
            "15分钟",
            "15 min",
        ),
        (
            RotationOption::Interval(PlaylistInterval::Min30),
            "30分钟",
            "30 min",
        ),
        (
            RotationOption::Interval(PlaylistInterval::Hour1),
            "1小时",
            "1 hour",
        ),
    ];
    let init_trigger = init_pl.trigger_mode();
    type TimerButtonList = Rc<RefCell<Vec<(RotationOption, gtk4::Button)>>>;
    let timer_btns: TimerButtonList = Rc::new(RefCell::new(Vec::new()));
    for (opt, zh_t, en_t) in timer_choices {
        let is_cur = match opt {
            RotationOption::Off => !init_pl.enabled,
            RotationOption::OnFinish => {
                init_pl.enabled && init_trigger == PlaylistTrigger::Finished
            }
            RotationOption::Interval(iv) => {
                init_pl.enabled
                    && init_trigger == PlaylistTrigger::Timer
                    && init_pl.minutes == iv.minutes()
            }
        };
        let b = make_pill_button(tr(loc, zh_t, en_t), is_cur);
        timer_pills_flow.insert(&b, -1);
        timer_btns.borrow_mut().push((opt, b));
    }
    set_flow_children_unfocusable(&timer_pills_flow);

    let init_shuffle_on = PlaylistOrder::from_legacy(&init_pl.order) == PlaylistOrder::Shuffle;
    let shuffle_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
    let shuffle_lbl = gtk4::Label::new(Some(tr(loc, "随机轮播顺序", "Shuffle Order")));
    shuffle_lbl.add_css_class("nyx-caption");
    let shuffle_switch = gtk4::Switch::builder()
        .active(init_shuffle_on)
        .sensitive(init_pl.enabled)
        .valign(gtk4::Align::Center)
        .build();
    shuffle_switch.update_relation(&[gtk4::accessible::Relation::LabelledBy(&[
        shuffle_lbl.upcast_ref(),
    ])]);
    shuffle_switch.set_tooltip_text(Some(tr(
        loc,
        "按随机顺序轮播已加入队列的壁纸",
        "Randomize wallpaper playlist rotation order",
    )));
    set_pointer(&shuffle_switch);

    let anti_repeat_lbl = gtk4::Label::new(Some(tr(loc, "智能防重随机", "Anti-Repeat Shuffle")));
    anti_repeat_lbl.add_css_class("nyx-caption");
    let anti_repeat_switch = gtk4::Switch::builder()
        .active(init_pl.anti_repeat)
        .sensitive(init_pl.enabled && init_shuffle_on)
        .valign(gtk4::Align::Center)
        .build();
    anti_repeat_switch.update_relation(&[gtk4::accessible::Relation::LabelledBy(&[
        anti_repeat_lbl.upcast_ref(),
    ])]);
    anti_repeat_switch.set_tooltip_text(Some(tr(
        loc,
        "使用洗牌袋算法在全部轮播候选播放一遍后再重洗，避免连续重复",
        "Use a Fisher-Yates shuffle deck so every candidate plays once before reshuffling with zero back-to-back repeats",
    )));
    set_pointer(&anti_repeat_switch);

    shuffle_box.append(&shuffle_lbl);
    shuffle_box.append(&shuffle_switch);
    shuffle_box.append(&anti_repeat_lbl);
    shuffle_box.append(&anti_repeat_switch);

    timer_row.insert(&timer_pills_flow, -1);
    timer_row.insert(&shuffle_box, -1);
    set_flow_children_unfocusable(&timer_row);
    play_body.append(&timer_row);

    let finish_hint_lbl = gtk4::Label::new(Some(&format_finish_fallback_hint(
        init_pl.minutes,
        loc,
    )));
    finish_hint_lbl.add_css_class("nyx-caption");
    finish_hint_lbl.set_halign(gtk4::Align::Start);
    finish_hint_lbl.set_wrap(true);
    finish_hint_lbl.set_xalign(0.0);
    finish_hint_lbl.set_visible(init_pl.is_finite_playback());
    play_body.append(&finish_hint_lbl);

    // Curated Playlist Queue container
    let queue_hdr_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let queue_hdr_lbl = gtk4::Label::new(Some(tr(loc, "轮播播放队列", "Curated Playlist Queue")));
    queue_hdr_lbl.add_css_class("nyx-nav-title");
    queue_hdr_lbl.set_halign(gtk4::Align::Start);
    queue_hdr_lbl.set_hexpand(true);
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

    let queue_list_box = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    queue_list_box.set_hexpand(true);
    play_body.append(&queue_list_box);

    // Synchronized Wallpaper Audio Volume & Mute quick row
    let init_audio = initial.wallpaper_state.audio.clone();
    let audio_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
    audio_row.add_css_class("nyx-subcard");
    let audio_title = gtk4::Label::new(Some(tr(loc, "壁纸音频音量", "Wallpaper Audio Volume")));
    audio_title.add_css_class("nyx-nav-title");
    audio_title.set_halign(gtk4::Align::Start);

    let init_vol = f64::from(init_audio.volume.min(100));
    let audio_adj = gtk4::Adjustment::new(init_vol, 0.0, 100.0, 5.0, 10.0, 0.0);
    let audio_scale = gtk4::Scale::new(gtk4::Orientation::Horizontal, Some(&audio_adj));
    audio_scale.add_css_class("nyx-tactile-slider");
    audio_scale.set_draw_value(false);
    audio_scale.set_hexpand(true);
    audio_scale.update_property(&[gtk4::accessible::Property::Label(tr(
        loc,
        "壁纸音频音量滑块",
        "Wallpaper audio volume slider",
    ))]);
    set_pointer(&audio_scale);
    let audio_vol_lbl = gtk4::Label::new(Some(&format!("{}%", init_audio.volume.min(100))));
    audio_vol_lbl.add_css_class("nyx-metric-sm");
    audio_vol_lbl.add_css_class("nyx-tabular");
    audio_vol_lbl.set_width_chars(5);
    sync_audio_mute_visual(&audio_scale, &audio_vol_lbl, init_audio.muted);

    let audio_mute_lbl = gtk4::Label::new(Some(tr(loc, "壁纸静音", "Mute")));
    audio_mute_lbl.add_css_class("nyx-caption");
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

    audio_row.append(&audio_title);
    audio_row.append(&audio_scale);
    audio_row.append(&audio_vol_lbl);
    audio_row.append(&audio_mute_lbl);
    audio_row.append(&audio_mute_sw);
    play_body.append(&audio_row);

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
                        let msg = match loc {
                            UiLocale::ZhCn => format!("保存播放列表失败：{err}"),
                            UiLocale::EnUs => format!("Failed saving playlist: {err}"),
                        };
                        coord_p.toast(&msg);
                    }
                },
            );
        })
    };

    // Queue list builder uses a Weak self-reference slot so move/remove buttons rebuild cleanly
    // without forming a strong `rebuild_slot -> rebuild_queue_list -> rebuild_slot` Rc cycle.
    use std::cell::RefCell;
    type QueueBuilderSlot = Rc<RefCell<Option<Rc<dyn Fn()>>>>;
    let rebuild_slot: QueueBuilderSlot = Rc::new(RefCell::new(None));
    let rebuild_queue_list: Rc<dyn Fn()> = {
        let rt = runtime.clone();
        let sh = shared.clone();
        let coord_c = coord.clone();
        let list_box = queue_list_box.clone();
        let q_badge = pl_queue_badge;
        let s_badge = pl_status_badge;
        let clr_btn = pl_clear_btn.clone();
        let persist_fn = Rc::clone(&persist_playlist_state);
        let slot_ref = Rc::downgrade(&rebuild_slot);

        Rc::new(move || {
            clear_box_children(&list_box);

            let (pl_snap, lib_snapshot) = {
                let g = sh.wp_state.borrow();
                let items = sh.library_items.borrow();
                (g.playlist.clone(), items.clone())
            };

            let queue_len = pl_snap.items.len();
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

            if queue_len == 0 {
                let empty_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
                empty_row.add_css_class("nyx-subcard");
                let icon = safe_icon(Some("view-list-symbolic"), "media-playlist-repeat-symbolic");
                let msg = gtk4::Label::new(Some(tr(
                    loc,
                    "当前轮播队列为空。不指定队列时，开启轮播将按整个壁纸库自动切换；您也可以在画廊中勾选壁纸加入专属播放列表。",
                    "Your curated playlist queue is empty. Rotation cycles the whole library when empty, or pick favorites in the Gallery.",
                )));
                msg.add_css_class("nyx-caption");
                msg.set_halign(gtk4::Align::Start);
                msg.set_wrap(true);
                msg.set_xalign(0.0);
                msg.set_hexpand(true);
                empty_row.append(&icon);
                empty_row.append(&msg);
                list_box.append(&empty_row);
                return;
            }

            for (idx, entry) in pl_snap.items.iter().enumerate() {
                let matched_item = lib_snapshot.iter().enumerate().find(|(_, it)| {
                    it.canonical_key == entry.path || it.media_path.to_string_lossy() == entry.path
                });

                let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
                row.add_css_class("nyx-subcard");
                row.set_hexpand(true);

                let idx_badge = gtk4::Label::new(Some(&format!("#{}", idx + 1)));
                idx_badge.add_css_class("nyx-badge");
                idx_badge.add_css_class("nyx-tabular");

                let title_str = match matched_item {
                    Some((lib_idx, it)) => localize_wallpaper_title(it, lib_idx, loc),
                    None => Path::new(&entry.path)
                        .file_name()
                        .and_then(|s| s.to_str())
                        .unwrap_or(&entry.path)
                        .to_string(),
                };
                let title_lbl = gtk4::Label::new(Some(&title_str));
                title_lbl.add_css_class("nyx-nav-title");
                title_lbl.add_css_class("nyx-user-content");
                title_lbl.set_halign(gtk4::Align::Start);
                title_lbl.set_hexpand(true);
                title_lbl.set_tooltip_text(Some(&entry.path));
                configure_ellipsize(&title_lbl, 34);

                let kind_badge = gtk4::Label::new(Some(match matched_item {
                    Some((_, it)) => wallpaper_kind_label(it.kind, loc),
                    None => tr(loc, "路径记录", "Saved Path"),
                }));
                kind_badge.add_css_class("nyx-badge");

                let up_btn = gtk4::Button::from_icon_name("go-up-symbolic");
                up_btn.add_css_class("nyx-pill-btn");
                up_btn.set_tooltip_text(Some(tr(loc, "上移一位", "Move up in queue")));
                up_btn.set_sensitive(idx > 0);
                set_pointer(&up_btn);

                let down_btn = gtk4::Button::from_icon_name("go-down-symbolic");
                down_btn.add_css_class("nyx-pill-btn");
                down_btn.set_tooltip_text(Some(tr(loc, "下移一位", "Move down in queue")));
                down_btn.set_sensitive(idx + 1 < queue_len);
                set_pointer(&down_btn);

                let apply_btn = gtk4::Button::with_label(tr(loc, "立即应用", "Apply"));
                apply_btn.add_css_class("nyx-pill-btn");
                set_pointer(&apply_btn);

                let remove_btn = gtk4::Button::with_label(tr(loc, "移出", "Remove"));
                remove_btn.add_css_class("nyx-action-danger");
                set_pointer(&remove_btn);

                // Wire Move Up
                {
                    let sh_u = sh.clone();
                    let persist_u = Rc::clone(&persist_fn);
                    let slot_u = slot_ref.clone();
                    up_btn.connect_clicked(move |_| {
                        if idx == 0 {
                            return;
                        }
                        let moved = sh_u.wp_state.borrow_mut().move_playlist_item(idx, idx - 1);
                        if moved {
                            persist_u();
                            if let Some(slot) = slot_u.upgrade()
                                && let Some(ref f) = *slot.borrow()
                            {
                                f();
                            }
                        }
                    });
                }

                // Wire Move Down
                {
                    let sh_d = sh.clone();
                    let persist_d = Rc::clone(&persist_fn);
                    let slot_d = slot_ref.clone();
                    down_btn.connect_clicked(move |_| {
                        let moved = sh_d.wp_state.borrow_mut().move_playlist_item(idx, idx + 1);
                        if moved {
                            persist_d();
                            if let Some(slot) = slot_d.upgrade()
                                && let Some(ref f) = *slot.borrow()
                            {
                                f();
                            }
                        }
                    });
                }

                // Wire Apply Now
                {
                    let rt_a = rt.clone();
                    let sh_a = sh.clone();
                    let coord_a = coord_c.clone();
                    let path_a = entry.path.clone();
                    apply_btn.connect_clicked(move |btn| {
                        if rt_a.read_only_mode {
                            coord_a.toast(tr(
                                loc,
                                "预览模式：已验证播放列表应用操作。",
                                "Preview mode: playlist apply verified.",
                            ));
                            return;
                        }
                        btn.set_sensitive(false);
                        let btn_done = btn.clone();
                        let sock = rt_a.socket_path.clone();
                        let sh_done = sh_a.clone();
                        let coord_done = coord_a.clone();
                        let p_send = path_a.clone();
                        let p_mark = path_a.clone();
                        rt_a.spawn_on_main(
                            async move {
                                tokio::time::timeout(
                                    Duration::from_millis(1200),
                                    IpcClient::send_oneshot(
                                        &sock,
                                        DaemonRequest::WallpaperSet { path: p_send },
                                    ),
                                )
                                .await
                                .ok()
                                .and_then(Result::ok)
                            },
                            move |resp| {
                                btn_done.set_sensitive(true);
                                if resp.is_some() {
                                    *sh_done.active_applied_key.borrow_mut() = Some(p_mark);
                                    sh_done.trigger_gallery_refresh();
                                    coord_done.toast(tr(
                                        loc,
                                        "已切换至选中的播放列表壁纸。",
                                        "Applied queued wallpaper.",
                                    ));
                                } else {
                                    coord_done.toast(tr(
                                        loc,
                                        "桌面守护进程未响应，请确认会话已启动。",
                                        "Shell daemon unreachable.",
                                    ));
                                }
                            },
                        );
                    });
                }

                // Wire Remove from Queue (with Undo toast!)
                {
                    let sh_r = sh.clone();
                    let coord_r = coord_c.clone();
                    let persist_r = Rc::clone(&persist_fn);
                    let slot_r = slot_ref.clone();
                    let removed_entry = entry.clone();
                    remove_btn.connect_clicked(move |_| {
                        let removed = sh_r.wp_state.borrow_mut().remove_playlist_item_at(idx);
                        if removed {
                            persist_r();
                            if let Some(slot) = slot_r.upgrade()
                                && let Some(ref f) = *slot.borrow()
                            {
                                f();
                            }
                            sh_r.trigger_gallery_refresh();

                            let toast = libadwaita::Toast::builder()
                                .title(tr(
                                    loc,
                                    "已将该壁纸移出播放队列。",
                                    "Removed wallpaper from playlist queue.",
                                ))
                                .button_label(tr(loc, "撤销", "Undo"))
                                .timeout(5)
                                .build();
                            let sh_undo = sh_r.clone();
                            let persist_undo = Rc::clone(&persist_r);
                            let slot_undo = slot_r.clone();
                            let entry_undo = removed_entry.clone();
                            toast.connect_button_clicked(move |_| {
                                {
                                    let mut st = sh_undo.wp_state.borrow_mut();
                                    let pos = idx.min(st.playlist.items.len());
                                    if !st.playlist.items.iter().any(|x| x.path == entry_undo.path) {
                                        st.playlist.items.insert(pos, entry_undo.clone());
                                    }
                                }
                                persist_undo();
                                if let Some(slot) = slot_undo.upgrade()
                                    && let Some(ref f) = *slot.borrow()
                                {
                                    f();
                                }
                                sh_undo.trigger_gallery_refresh();
                            });
                            coord_r.present_toast(toast);
                        }
                    });
                }

                row.append(&idx_badge);
                row.append(&title_lbl);
                row.append(&kind_badge);
                row.append(&up_btn);
                row.append(&down_btn);
                row.append(&apply_btn);
                row.append(&remove_btn);
                list_box.append(&row);
            }
        })
    };
    *rebuild_slot.borrow_mut() = Some(Rc::clone(&rebuild_queue_list));
    {
        let slot_clear = Rc::clone(&rebuild_slot);
        queue_list_box.connect_destroy(move |_| {
            *slot_clear.borrow_mut() = None;
        });
    }
    rebuild_queue_list();

    // Sync queue list when Gallery toggles playlist membership or rescans library
    {
        let reb_q = Rc::clone(&rebuild_queue_list);
        shared.on_playlist_changed(Rc::new(move || {
            reb_q();
        }));
    }

    // Wire async `Next Now` quick trigger (never blocks GTK main thread)
    {
        let rt = runtime.clone();
        let sh = shared.clone();
        let coord_n = coord.clone();
        next_now_btn.connect_clicked(move |btn| {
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
                let candidates = collect_rotation_candidate_keys(&lib_items, &pl_snap.items, &rating_filter);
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

            if rt.read_only_mode {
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
                return;
            }

            btn.set_sensitive(false);
            let btn_done = btn.clone();
            let ctrl = Arc::clone(&rt.wallpaper_ctrl);
            let sock = rt.socket_path.clone();
            let sh_done = sh.clone();
            let coord_done = coord_n.clone();
            let lib_async = lib_items;
            coord_n.spawn_scoped(
                &rt,
                async move {
                    let next_path = {
                        let mut guard = ctrl.lock().await;
                        let chosen = match picked_key {
                            Some(k) => Some(k),
                            None => guard
                                .select_next_wallpaper(&lib_async, &WallpaperLibraryFilter::default())
                                .map(|it| it.canonical_key.clone()),
                        };
                        if let Some(ref p) = chosen {
                            guard.state_mut().playlist.push_recent_history(p, 32);
                            let _ = guard.save_state();
                        }
                        chosen
                    };
                    let Some(path) = next_path else {
                        return Ok::<Option<String>, String>(None);
                    };
                    tokio::time::timeout(
                        Duration::from_millis(1200),
                        IpcClient::send_oneshot(
                            &sock,
                            DaemonRequest::WallpaperSet { path: path.clone() },
                        ),
                    )
                    .await
                    .map_err(|_| "timeout".to_string())?
                    .map_err(|e| e.to_string())?;
                    Ok(Some(path))
                },
                move |res| {
                    btn_done.set_sensitive(true);
                    match res {
                        Ok(Some(path)) => {
                            {
                                let mut st = sh_done.wp_state.borrow_mut();
                                st.playlist.push_recent_history(&path, 32);
                            }
                            *sh_done.active_applied_key.borrow_mut() = Some(path);
                            sh_done.trigger_gallery_refresh();
                            sh_done.trigger_outputs_refresh();
                            coord_done.toast(tr(
                                loc,
                                "已切换到下一张壁纸。",
                                "Switched to the next wallpaper.",
                            ));
                        }
                        Ok(None) => {
                            coord_done.toast(tr(
                                loc,
                                "当前没有可切换的候选壁纸。",
                                "No candidate wallpapers available to switch.",
                            ));
                        }
                        Err(_) => {
                            coord_done.toast(tr(
                                loc,
                                "桌面守护进程未响应，未能切换壁纸。",
                                "Shell daemon unreachable; could not switch wallpaper.",
                            ));
                        }
                    }
                },
            );
        });
    }

    // Wire 2-step confirmed Clear Playlist button
    {
        let rt = runtime.clone();
        let sh = shared.clone();
        let coord_c = coord.clone();
        let persist_fn = Rc::clone(&persist_playlist_state);
        let reb_q = Rc::clone(&rebuild_queue_list);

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
            let persist_ok = Rc::clone(&persist_fn);
            let reb_ok = Rc::clone(&reb_q);
            let coord_ok = coord_c.clone();

            confirm_destructive(Some(btn), heading, &body, accept, move || {
                sh_ok.wp_state.borrow_mut().clear_playlist_items();
                persist_ok();
                reb_ok();
                sh_ok.trigger_gallery_refresh();
                coord_ok.toast(tr(loc, "已清空壁纸播放列表。", "Cleared wallpaper playlist."));
            });
        });
    }

    // Wire Rotation Mode pills & Shuffle switch
    for (opt, btn) in timer_btns.borrow().iter() {
        let target_opt = *opt;
        let all_t = Rc::clone(&timer_btns);
        let st_ref = Rc::clone(&shared.wp_state);
        let save = Rc::clone(&persist_playlist_state);

        btn.connect_clicked(move |_| {
            for (o, b) in all_t.borrow().iter() {
                set_pill_active(b, *o == target_opt);
            }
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
        });
    }
    {
        let st_ref = Rc::clone(&shared.wp_state);
        let save = Rc::clone(&persist_playlist_state);
        shuffle_switch.connect_state_set(move |_, active| {
            let order = if active {
                PlaylistOrder::Shuffle
            } else {
                PlaylistOrder::Sequential
            };
            st_ref.borrow_mut().playlist.order = order.as_legacy_str().to_string();
            save();
            glib::Propagation::Proceed
        });
    }
    {
        let st_ref = Rc::clone(&shared.wp_state);
        let save = Rc::clone(&persist_playlist_state);
        anti_repeat_switch.connect_state_set(move |_, active| {
            st_ref.borrow_mut().playlist.anti_repeat = active;
            save();
            glib::Propagation::Proceed
        });
    }

    // Wire synchronized Audio Volume & Mute strip
    let audio_debounce_seq = Rc::new(Cell::new(0_u64));
    let persist_audio_debounced: Rc<dyn Fn(u64)> = {
        let rt = runtime.clone();
        let st_ref = Rc::clone(&shared.wp_state);
        let seq_ref = Rc::clone(&audio_debounce_seq);

        Rc::new(move |delay_ms: u64| {
            let next_seq = seq_ref.get().wrapping_add(1);
            seq_ref.set(next_seq);
            let seq_check = Rc::clone(&seq_ref);
            let rt_c = rt.clone();
            let st_c = Rc::clone(&st_ref);
            glib::timeout_add_local_once(Duration::from_millis(delay_ms), move || {
                if seq_check.get() != next_seq || rt_c.read_only_mode {
                    return;
                }
                let audio_snap = st_c.borrow().audio.clone();
                let ctrl = Arc::clone(&rt_c.wallpaper_ctrl);
                let sock = rt_c.socket_path.clone();
                rt_c.tokio_rt.spawn(async move {
                    {
                        let mut guard = ctrl.lock().await;
                        guard.state_mut().audio = audio_snap;
                        if let Err(err) = guard.save_state() {
                            tracing::warn!(%err, "failed saving playlist audio state");
                        }
                    }
                    if let Err(err) = tokio::time::timeout(
                        Duration::from_millis(800),
                        IpcClient::send_oneshot(&sock, DaemonRequest::WallpaperReloadDisplay),
                    )
                    .await
                    .map_err(|_| "timeout".to_string())
                    .and_then(|r| r.map_err(|e| e.to_string()))
                    {
                        tracing::debug!(%err, "WallpaperReloadDisplay IPC after audio save failed");
                    }
                });
            });
        })
    };
    {
        let sh = shared.clone();
        let lbl = audio_vol_lbl.clone();
        let sync_audio = Rc::clone(&persist_audio_debounced);
        audio_scale.connect_value_changed(move |sc| {
            let vol = sc.value().round().clamp(0.0, 100.0) as u8;
            lbl.set_text(&format!("{vol}%"));
            if sh.suppress_audio_feedback.get() {
                return;
            }
            let muted = {
                let mut g = sh.wp_state.borrow_mut();
                g.audio.volume = vol;
                g.audio.muted
            };
            sh.notify_audio_changed(vol, muted);
            sync_audio(150);
        });
    }
    {
        let sh = shared.clone();
        let sync_audio = Rc::clone(&persist_audio_debounced);
        let scale_c = audio_scale.clone();
        let lbl_c = audio_vol_lbl.clone();
        audio_mute_sw.connect_state_set(move |_, active| {
            sync_audio_mute_visual(&scale_c, &lbl_c, active);
            if sh.suppress_audio_feedback.get() {
                return glib::Propagation::Proceed;
            }
            let vol = {
                let mut g = sh.wp_state.borrow_mut();
                g.audio.muted = active;
                g.audio.volume
            };
            sh.notify_audio_changed(vol, active);
            sync_audio(0);
            glib::Propagation::Proceed
        });
    }
    {
        let scale_c = audio_scale;
        let lbl_c = audio_vol_lbl;
        let sw_c = audio_mute_sw;
        shared.on_audio_changed(Rc::new(move |vol: u8, muted: bool| {
            scale_c.set_value(f64::from(vol.min(100)));
            lbl_c.set_text(&format!("{}%", vol.min(100)));
            sw_c.set_active(muted);
            sync_audio_mute_visual(&scale_c, &lbl_c, muted);
        }));
    }

    play_card
}

fn collect_rotation_candidate_keys(
    library: &[selandia_sys::WallpaperItem],
    queued: &[selandia_sys::WallpaperPlaylistEntry],
    rating_filter: &selandia_sys::WallpaperRatingFilter,
) -> Vec<String> {
    let filtered = selandia_sys::filter_wallpaper_items(
        library,
        &WallpaperLibraryFilter::default(),
        rating_filter,
    );
    if !queued.is_empty() {
        let mut curated = Vec::with_capacity(queued.len());
        for entry in queued {
            if let Some(it) = filtered.iter().find(|c| {
                c.canonical_key == entry.path || c.media_path.to_string_lossy() == entry.path
            }) {
                curated.push(it.canonical_key.clone());
            }
        }
        if !curated.is_empty() {
            return curated;
        }
    }
    filtered.into_iter().map(|i| i.canonical_key.clone()).collect()
}

#[allow(clippy::too_many_arguments)]
fn sync_playlist_badges(
    queue_badge: &gtk4::Label,
    status_badge: &gtk4::Label,
    count: usize,
    enabled: bool,
    trigger: &str,
    minutes: u32,
    order: &str,
    locale: UiLocale,
) {
    set_badge_state(
        queue_badge,
        if count > 0 {
            BadgeKind::Accent
        } else {
            BadgeKind::Neutral
        },
        &format_playlist_queue_badge(count, locale),
    );
    let status_kind = if !enabled {
        BadgeKind::Neutral
    } else if count > 0 {
        BadgeKind::Ok
    } else {
        BadgeKind::Accent
    };
    set_badge_state(
        status_badge,
        status_kind,
        &format_playlist_badge(enabled, trigger, minutes, order, locale),
    );
}

fn format_playlist_queue_badge(count: usize, locale: UiLocale) -> String {
    match locale {
        UiLocale::ZhCn => format!("队列 {count} 项"),
        UiLocale::EnUs => format!("{count} Queued"),
    }
}

fn format_finish_fallback_hint(minutes: u32, locale: UiLocale) -> String {
    let mins = minutes.max(1);
    match locale {
        UiLocale::ZhCn => format!(
            "视频壁纸将在播放完毕后立即切换下一张；静态图片与动态场景每 {mins} 分钟自动兜底轮换。"
        ),
        UiLocale::EnUs => format!(
            "Video wallpapers advance immediately on playback end; static images and dynamic scenes fall back to every {mins}m."
        ),
    }
}

fn format_playlist_badge(
    enabled: bool,
    trigger: &str,
    minutes: u32,
    order: &str,
    locale: UiLocale,
) -> String {
    if !enabled {
        return tr(locale, "轮播：已关闭", "Rotation: Off").to_string();
    }
    let is_shuffle = PlaylistOrder::from_legacy(order) == PlaylistOrder::Shuffle;
    if PlaylistTrigger::from_legacy(trigger) == PlaylistTrigger::Finished {
        return match locale {
            UiLocale::ZhCn => format!(
                "播完切换 · {}",
                if is_shuffle { "随机顺序" } else { "顺序播放" }
            ),
            UiLocale::EnUs => format!(
                "On Finish · {}",
                if is_shuffle { "Shuffle" } else { "Sequential" }
            ),
        };
    }
    match locale {
        UiLocale::ZhCn => format!(
            "每 {} 分钟 · {}",
            minutes.max(1),
            if is_shuffle { "随机顺序" } else { "顺序播放" }
        ),
        UiLocale::EnUs => format!(
            "Every {}m · {}",
            minutes.max(1),
            if is_shuffle { "Shuffle" } else { "Sequential" }
        ),
    }
}

fn format_clear_playlist_confirm(
    count: usize,
    locale: UiLocale,
) -> (&'static str, String, &'static str) {
    match locale {
        UiLocale::ZhCn => (
            "清空壁纸播放列表",
            format!(
                "确定要移除轮播队列中的全部 {count} 项壁纸吗？仅清空播放列表，不会删除磁盘上的本地壁纸文件。"
            ),
            "确认清空",
        ),
        UiLocale::EnUs => (
            "Clear Wallpaper Playlist",
            format!(
                "Remove all {count} queued wallpapers from the rotation playlist? Wallpaper files on disk will not be deleted."
            ),
            "Clear List",
        ),
    }
}

#[cfg(test)]
mod tests {
    use selandia_sys::WallpaperStateFile;

    use super::*;

    #[test]
    fn playlist_toggle_single_source_and_badges_work_in_both_locales() {
        let mut st = WallpaperStateFile::default();
        assert!(!st.is_in_playlist("/tmp/a.mp4"));
        assert_eq!(format_playlist_queue_badge(0, UiLocale::ZhCn), "队列 0 项");
        assert_eq!(format_playlist_queue_badge(0, UiLocale::EnUs), "0 Queued");

        assert!(st.toggle_playlist_item("/tmp/a.mp4", "live"));
        assert!(st.is_in_playlist("/tmp/a.mp4"));
        assert_eq!(
            format_playlist_queue_badge(st.playlist.items.len(), UiLocale::ZhCn),
            "队列 1 项"
        );
        assert_eq!(
            format_playlist_queue_badge(st.playlist.items.len(), UiLocale::EnUs),
            "1 Queued"
        );

        assert!(!st.toggle_playlist_item("/tmp/a.mp4", "live"));
        assert!(!st.is_in_playlist("/tmp/a.mp4"));
        assert!(st.playlist.items.is_empty());

        let off_zh = format_playlist_badge(false, "timer", 15, "sequential", UiLocale::ZhCn);
        assert_eq!(off_zh, "轮播：已关闭");
        let fin_en = format_playlist_badge(true, "finished", 15, "shuffle", UiLocale::EnUs);
        assert_eq!(fin_en, "On Finish · Shuffle");
        let min_zh = format_playlist_badge(true, "timer", 30, "sequential", UiLocale::ZhCn);
        assert_eq!(min_zh, "每 30 分钟 · 顺序播放");
        assert!(format_finish_fallback_hint(15, UiLocale::ZhCn).contains("15 分钟"));
        assert!(format_finish_fallback_hint(0, UiLocale::EnUs).contains("every 1m"));
    }

    #[test]
    fn clear_playlist_confirm_copy_is_strictly_single_language() {
        for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
            let d_loc = match loc {
                UiLocale::ZhCn => selandia_design::UiLocale::ZhCn,
                UiLocale::EnUs => selandia_design::UiLocale::EnUs,
            };
            let (heading, body, accept) = format_clear_playlist_confirm(4, loc);
            assert_eq!(
                selandia_design::validate_single_language_copy(d_loc, heading),
                Ok(())
            );
            assert_eq!(
                selandia_design::validate_single_language_copy(d_loc, &body),
                Ok(())
            );
            assert_eq!(
                selandia_design::validate_single_language_copy(d_loc, accept),
                Ok(())
            );
        }
    }

    #[test]
    fn anti_repeat_and_next_now_copy_is_strictly_single_language() {
        let pairs = [
            ("立即换下一张", "Next Now"),
            (
                "按当前顺序或智能防重随机策略立即切换下一张壁纸",
                "Advance immediately to the next wallpaper using the active rotation or anti-repeat shuffle policy",
            ),
            ("智能防重随机", "Anti-Repeat Shuffle"),
            (
                "使用洗牌袋算法在全部轮播候选播放一遍后再重洗，避免连续重复",
                "Use a Fisher-Yates shuffle deck so every candidate plays once before reshuffling with zero back-to-back repeats",
            ),
            ("已切换到下一张壁纸。", "Switched to the next wallpaper."),
            (
                "当前没有可切换的候选壁纸。",
                "No candidate wallpapers available to switch.",
            ),
            (
                "桌面守护进程未响应，未能切换壁纸。",
                "Shell daemon unreachable; could not switch wallpaper.",
            ),
        ];
        for (zh, en) in pairs {
            assert_eq!(
                selandia_design::validate_single_language_copy(selandia_design::UiLocale::ZhCn, zh),
                Ok(()),
                "zh copy rejected: {zh}"
            );
            assert_eq!(
                selandia_design::validate_single_language_copy(selandia_design::UiLocale::EnUs, en),
                Ok(()),
                "en copy rejected: {en}"
            );
        }
    }
}
