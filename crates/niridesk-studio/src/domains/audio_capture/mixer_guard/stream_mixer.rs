//! Card 2 (`"audio-mixer"`): Live in-place per-application playback stream mixer
//! (`SinkInputInfo`) with mute toggles, `100%`/`150%` sliders, and output sink routing.
//!
//! ## Lifecycle Invariants
//! - `refresh_audio_btn` runs via `DomainCoordinator::spawn_scoped` with a weak button handle so
//!   rebuilds cancel pending refreshes cleanly.
//! - Snapshot/overamp listeners, `StreamRowWidgets`, and row signal closures hold only
//!   `glib::WeakRef` handles; `streams_list_box.connect_destroy` clears `StreamMixerCache`.
//! - The 150 ms slider debounce timer tracks its `glib::SourceId`, cancels prior pending timers,
//!   and removes any live timer on both `connect_unmap` and `connect_destroy`.
//! - Untrusted stream/sink display names pass through the canonical 17-char Bidi/BOM/ZWSP and
//!   control-character sanitizer (whitespace-first) while raw `stream.index` and `sink.name` stay
//!   intact for backend RPCs.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use super::super::routing_action::{AudioDispatch, audio_issue};
use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    AudioSnapshot, SinkInputInfo,
    audio::{AudioAction, AudioChange, AudioIssue},
};

use super::super::{
    AudioDomainShared, MuteKind, apply_mute_and_overamp_visuals, build_compact_dropdown,
    build_icon_pill, build_list_note_row, build_mute_toggle, sync_mute_button,
};
use super::formatters::{ROUTE_DROPDOWN_MAX_CHARS, STREAM_SLIDER_WIDTH, format_stream_count};
use super::quantum_card::{AUDIO_DISPLAY_MAX_CHARS, sanitize_audio_display_text};
use crate::domains::{
    DomainCoordinator, build_list, build_list_row, build_section_card, clear_box_children,
    safe_icon, set_pointer,
};
use crate::i18n_helpers::{localize_audio_device_name, localize_audio_stream_name};
use crate::runtime::{StudioInitialData, StudioRuntime};

fn level_label(snap: &AudioSnapshot, index: u32) -> String {
    snap.stream_level(index)
        .map_or_else(|| "—".to_string(), |level| format!("{level}%"))
}

fn format_stream_label(stream: &SinkInputInfo, locale: UiLocale) -> String {
    let safe_app = sanitize_audio_display_text(&stream.app_name, AUDIO_DISPLAY_MAX_CHARS);
    let safe_media = stream
        .media_name
        .as_deref()
        .map(|m| sanitize_audio_display_text(m, AUDIO_DISPLAY_MAX_CHARS))
        .filter(|m| !m.is_empty());
    let joined = localize_audio_stream_name(&safe_app, safe_media.as_deref(), stream.pid, locale);
    sanitize_audio_display_text(&joined, AUDIO_DISPLAY_MAX_CHARS)
}

fn sync_stream_tooltip(lbl: &gtk4::Label, app_txt: &str, pid: Option<u32>) {
    if let Some(p) = pid.filter(|&p| p > 0) {
        lbl.set_tooltip_text(Some(&format!("{app_txt} · PID {p}")));
    } else {
        lbl.set_tooltip_text(Some(app_txt));
    }
}

#[derive(Default)]
struct StreamMixerCache {
    stream_indices: Vec<(u32, u32, Option<AudioChange>, bool)>,
    sink_names: Vec<(u32, String, String)>,
    rows: HashMap<u32, StreamRowWidgets>,
}

struct StreamRowWidgets {
    app_lbl: glib::WeakRef<gtk4::Label>,
    mute_btn: glib::WeakRef<gtk4::ToggleButton>,
    adj: glib::WeakRef<gtk4::Adjustment>,
    scale: glib::WeakRef<gtk4::Scale>,
    val_lbl: glib::WeakRef<gtk4::Label>,
    route_dd: Option<glib::WeakRef<gtk4::DropDown>>,
}

pub(in super::super) fn build_stream_mixer_card(
    runtime: &StudioRuntime,
    initial: &StudioInitialData,
    coord: &DomainCoordinator,
    shared: &AudioDomainShared,
    loc: UiLocale,
) -> gtk4::Box {
    let (mix_card, mix_actions, mix_body) = build_section_card(
        tr(loc, "应用独立混音器", "Per-Application Stream Mixer"),
        Some(tr(
            loc,
            "为每条播放流调节音量、切换静音或选择输出设备。",
            "Adjust individual volume, mute, and output device routing for each playback stream.",
        )),
    );

    let stream_count_badge =
        gtk4::Label::new(Some(&format_stream_count(&initial.audio_snapshot, loc)));
    stream_count_badge.add_css_class("nd-badge");

    let refresh_audio_btn = build_icon_pill(
        "view-refresh-symbolic",
        "emblem-synchronizing-symbolic",
        tr(loc, "刷新音频列表", "Refresh Audio"),
    );

    mix_actions.append(&stream_count_badge);
    mix_actions.append(&refresh_audio_btn);

    let streams_list_box = build_list();
    mix_body.append(&streams_list_box);

    let stream_mixer_cache: Rc<RefCell<StreamMixerCache>> =
        Rc::new(RefCell::new(StreamMixerCache::default()));

    // Register snapshot listener to keep mixer rows live without retaining widgets strongly.
    {
        let dispatch = AudioDispatch::new(shared, runtime, coord, loc);
        let cache_r = Rc::clone(&stream_mixer_cache);
        let count_b_w = stream_count_badge.downgrade();
        let list_b_w = streams_list_box.downgrade();

        shared.on_snapshot(Rc::new(move |snap: &AudioSnapshot| {
            if let (Some(count_b), Some(list_b)) = (count_b_w.upgrade(), list_b_w.upgrade())
                && let Ok(mut cache) = cache_r.try_borrow_mut()
            {
                count_b.set_text(&format_stream_count(snap, loc));
                sync_stream_mixer_in_place(&list_b, &mut cache, snap, &dispatch, loc);
            }
        }));
    }

    {
        let cache_destroy = Rc::clone(&stream_mixer_cache);
        streams_list_box.connect_destroy(move |_| {
            if let Ok(mut cache) = cache_destroy.try_borrow_mut() {
                cache.rows.clear();
                cache.stream_indices.clear();
                cache.sink_names.clear();
            }
        });
    }

    // Register overamp listener to update slider ceilings when 150% switch changes in Sub-tab 1
    {
        let cache_r = Rc::clone(&stream_mixer_cache);
        shared.on_overamp(Rc::new(move |enabled: bool| {
            let max_v = if enabled { 150.0 } else { 100.0 };
            if let Ok(cache) = cache_r.try_borrow() {
                for w in cache.rows.values() {
                    if let Some(adj) = w.adj.upgrade() {
                        let cur = adj.value();
                        if !cur.is_finite() || cur < 0.0 {
                            adj.set_value(0.0);
                        } else if cur > max_v {
                            adj.set_value(max_v);
                        }
                        adj.set_upper(max_v);
                    }
                }
            }
        }));
    }

    {
        let rt = runtime.clone();
        let coord_c = coord.clone();
        let shared_c = shared.clone();
        refresh_audio_btn.connect_clicked(move |btn| {
            btn.set_sensitive(false);
            let btn_weak = btn.downgrade();
            let audio_c = rt.audio.clone();
            let sh = shared_c.clone();
            let notify = coord_c.clone();
            coord_c.spawn_scoped(
                &rt,
                async move {
                    let ok = audio_c.refresh_snapshot().await.is_ok();
                    (audio_c.cached_snapshot().await, ok)
                },
                move |(snap, ok)| {
                    if let Some(b) = btn_weak.upgrade() {
                        b.set_sensitive(true);
                    }
                    sh.apply_snapshot(&snap);
                    if !ok {
                        notify.toast(audio_issue(loc, AudioIssue::Unavailable));
                    }
                },
            );
        });
    }

    mix_card
}

fn sync_stream_mixer_in_place(
    container: &gtk4::Box,
    cache: &mut StreamMixerCache,
    snap: &AudioSnapshot,
    dispatch: &AudioDispatch,
    locale: UiLocale,
) {
    let streams = &snap.sink_inputs;
    let sinks = &snap.sinks;
    let new_indices = streams
        .iter()
        .map(|s| {
            (
                s.index,
                s.sink_index,
                snap.stream_identity(s.index),
                snap.prepare_audio(AudioAction::StreamVolume(s.index, 0))
                    .is_ok(),
            )
        })
        .collect::<Vec<_>>();
    let new_sink_names = sinks
        .iter()
        .map(|s| (s.index, s.name.clone(), s.description.clone()))
        .collect::<Vec<_>>();

    if !streams.is_empty()
        && cache.stream_indices == new_indices
        && cache.sink_names == new_sink_names
        && cache.rows.len() == streams.len()
    {
        for stream in streams {
            if let Some(w) = cache.rows.get(&stream.index) {
                let app_txt = format_stream_label(stream, locale);
                if let Some(lbl) = w.app_lbl.upgrade() {
                    lbl.set_text(&app_txt);
                    sync_stream_tooltip(&lbl, &app_txt, stream.pid);
                }
                if let Some(mute_btn) = w.mute_btn.upgrade() {
                    mute_btn.set_active(stream.muted);
                    sync_mute_button(&mute_btn, MuteKind::Stream, stream.muted, locale);
                }
                let max_ceil = f64::from(dispatch.max_level());
                if let Some(adj) = w.adj.upgrade() {
                    let upper = adj.upper();
                    if !upper.is_finite() || (upper - max_ceil).abs() > f64::EPSILON {
                        adj.set_upper(max_ceil);
                    }
                    if let Some(scale) = w.scale.upgrade()
                        && !scale.state_flags().contains(gtk4::StateFlags::ACTIVE)
                    {
                        adj.set_value(f64::from(stream.volume_percent));
                        if let Some(val_lbl) = w.val_lbl.upgrade() {
                            val_lbl.set_text(&level_label(snap, stream.index));
                        }
                    }
                }
                if let (Some(mute_btn), Some(scale), Some(val_lbl)) =
                    (w.mute_btn.upgrade(), w.scale.upgrade(), w.val_lbl.upgrade())
                {
                    apply_mute_and_overamp_visuals(
                        &mute_btn,
                        &scale,
                        &val_lbl,
                        stream.volume_percent,
                        stream.muted,
                        false,
                    );
                }
                if let Some(ref dd_w) = w.route_dd
                    && let Some(dd) = dd_w.upgrade()
                    && let Some(pos) = sinks.iter().position(|s| s.index == stream.sink_index)
                    && let Ok(sel) = u32::try_from(pos)
                {
                    dd.set_selected(sel);
                }
            }
        }
        return;
    }

    cache.rows.clear();
    cache.stream_indices = new_indices;
    cache.sink_names = new_sink_names;
    clear_box_children(container);
    if streams.is_empty() {
        let message = if snap.connected() {
            tr(
                locale,
                "暂无音频流。应用开始播放时会在这里显示。",
                "No playback streams. Apps appear here when they start playing audio.",
            )
        } else {
            tr(
                locale,
                "无法读取音频服务。连接恢复后请刷新列表。",
                "Audio service unavailable. Refresh the list after reconnecting.",
            )
        };
        container.append(&build_list_note_row(message));
        return;
    }

    let route_names = Rc::new(sinks.iter().map(|s| s.name.clone()).collect::<Vec<_>>());
    let sink_labels: Vec<String> = sinks
        .iter()
        .enumerate()
        .map(|(i, s)| {
            let safe_desc = sanitize_audio_display_text(&s.description, AUDIO_DISPLAY_MAX_CHARS);
            localize_audio_device_name(&safe_desc, false, i, locale)
        })
        .collect();

    for stream in streams {
        // One compact `.nd-row` per stream: [app icon | app — media …] → [mute][slider][%][route]
        let app_txt = format_stream_label(stream, locale);
        let row = build_list_row(None, &app_txt, None, false);
        let app_lbl = row.title.clone();
        app_lbl.add_css_class("nd-user-content");
        sync_stream_tooltip(&app_lbl, &app_txt, stream.pid);
        if let Some(inner) = row.root.downcast_ref::<gtk4::Box>() {
            let icon = safe_icon(stream.icon_name.as_deref(), "audio-speakers-symbolic");
            icon.set_pixel_size(16);
            icon.set_valign(gtk4::Align::Center);
            inner.prepend(&icon);
        }

        let s_mute = build_mute_toggle(MuteKind::Stream, stream.muted, locale);

        let max_ceil = f64::from(dispatch.max_level());
        let s_adj = gtk4::Adjustment::new(
            f64::from(stream.volume_percent),
            0.0,
            max_ceil,
            1.0,
            5.0,
            0.0,
        );
        let s_scale = gtk4::Scale::new(gtk4::Orientation::Horizontal, Some(&s_adj));
        s_scale.add_css_class("nd-tactile-slider");
        s_scale.set_draw_value(false);
        s_scale.set_hexpand(false);
        s_scale.set_size_request(STREAM_SLIDER_WIDTH, -1);
        s_scale.set_valign(gtk4::Align::Center);
        s_scale.update_relation(&[gtk4::accessible::Relation::LabelledBy(&[
            app_lbl.upcast_ref()
        ])]);
        s_scale.set_tooltip_text(Some(tr(
            locale,
            "调节该应用程序独立播放音量",
            "Adjust per-application playback stream volume",
        )));
        set_pointer(&s_scale);

        let s_val = gtk4::Label::new(Some(&level_label(snap, stream.index)));
        s_val.add_css_class("nd-metric-sm");
        s_val.add_css_class("nd-tabular");
        s_val.set_width_chars(4);
        s_val.set_xalign(1.0);
        apply_mute_and_overamp_visuals(
            &s_mute,
            &s_scale,
            &s_val,
            stream.volume_percent,
            stream.muted,
            false,
        );

        let stream_idx = stream.index;
        s_scale.set_sensitive(
            dispatch.writable()
                && snap
                    .prepare_audio(AudioAction::StreamVolume(stream_idx, 0))
                    .is_ok(),
        );
        dispatch.wire_level(&s_scale, &s_val, move |pct| {
            AudioAction::StreamVolume(stream_idx, pct)
        });
        s_mute.set_sensitive(dispatch.writable() && snap.stream_identity(stream_idx).is_some());
        let mute_dispatch = dispatch.clone();
        s_mute.connect_toggled(move |btn| {
            if mute_dispatch.blocked() {
                return;
            }
            let desired = btn.is_active();
            // Keep the last confirmed state visible while native work runs.
            mute_dispatch.without_feedback(|| btn.set_active(!desired));
            mute_dispatch
                .submit(mute_dispatch.prepare(AudioAction::StreamMute(stream_idx, desired)));
        });

        row.trailing.append(&s_mute);
        row.trailing.append(&s_scale);
        row.trailing.append(&s_val);

        let route_dd_opt = if !sink_labels.is_empty() {
            let route_dd = build_compact_dropdown(&sink_labels, ROUTE_DROPDOWN_MAX_CHARS);
            route_dd.add_css_class("nd-user-content");
            route_dd.update_property(&[gtk4::accessible::Property::Label(tr(
                locale,
                "输出声卡路由",
                "Output Sink Route",
            ))]);
            route_dd.set_tooltip_text(Some(tr(
                locale,
                "将该音频流热切换至指定输出设备",
                "Route this audio stream to a specific output sink",
            )));
            let previous = sinks
                .iter()
                .position(|s| s.index == stream.sink_index)
                .and_then(|p| u32::try_from(p).ok())
                .unwrap_or(gtk4::INVALID_LIST_POSITION);
            route_dd.set_selected(previous);
            route_dd.set_sensitive(
                dispatch.writable()
                    && previous != gtk4::INVALID_LIST_POSITION
                    && snap.stream_identity(stream_idx).is_some(),
            );
            let dispatch = dispatch.clone();
            let names = Rc::clone(&route_names);
            route_dd.connect_selected_notify(move |dd| {
                if dispatch.blocked() || dd.selected() == previous {
                    return;
                }
                let pos = dd.selected() as usize;
                dispatch.without_feedback(|| dd.set_selected(previous));
                if let Some(name) = names.get(pos) {
                    dispatch.submit(
                        dispatch.prepare(AudioAction::MoveStream(stream_idx, name.clone())),
                    );
                }
            });
            row.trailing.append(&route_dd);
            Some(route_dd.downgrade())
        } else {
            None
        };

        container.append(&row.root);

        cache.rows.insert(
            stream.index,
            StreamRowWidgets {
                app_lbl: app_lbl.downgrade(),
                mute_btn: s_mute.downgrade(),
                adj: s_adj.downgrade(),
                scale: s_scale.downgrade(),
                val_lbl: s_val.downgrade(),
                route_dd: route_dd_opt,
            },
        );
    }
}
