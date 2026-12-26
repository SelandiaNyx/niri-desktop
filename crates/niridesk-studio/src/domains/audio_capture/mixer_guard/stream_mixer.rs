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

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::time::Duration;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{AudioSnapshot, SinkInfo, SinkInputInfo};

use super::super::{
    AudioDomainShared, MuteKind, apply_mute_and_overamp_visuals, build_compact_dropdown,
    build_icon_pill, build_list_note_row, build_mute_toggle, clamp_volume_percent,
    sync_mute_button,
};
use super::formatters::{ROUTE_DROPDOWN_MAX_CHARS, STREAM_SLIDER_WIDTH, format_stream_count};
use super::quantum_card::{AUDIO_DISPLAY_MAX_CHARS, sanitize_audio_display_text};
use crate::domains::{
    DomainCoordinator, build_list, build_list_row, build_section_card, clear_box_children,
    safe_icon, set_pointer,
};
use crate::i18n_helpers::{localize_audio_device_name, localize_audio_stream_name};
use crate::runtime::{StudioInitialData, StudioRuntime};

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

fn cancel_debounce_timer(seq: &Cell<u64>, timer: &RefCell<Option<glib::SourceId>>) {
    seq.set(seq.get().wrapping_add(1));
    let prev = timer.try_borrow_mut().ok().and_then(|mut t| t.take());
    if let Some(prev) = prev {
        prev.remove();
    }
}

#[derive(Default)]
struct StreamMixerCache {
    stream_indices: Vec<u32>,
    sink_names: Vec<String>,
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
            "单独调节每个正在发声应用的音量、静音开关与目标输出设备。",
            "Adjust individual volume, mute, and output device routing for each active application stream.",
        )),
    );

    let stream_count_badge = gtk4::Label::new(Some(&format_stream_count(
        initial.audio_snapshot.sink_inputs.len(),
        loc,
    )));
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
        let rt_c = runtime.clone();
        let cache_r = Rc::clone(&stream_mixer_cache);
        let fb_r = Rc::clone(&shared.suppress_feedback);
        let count_b_w = stream_count_badge.downgrade();
        let list_b_w = streams_list_box.downgrade();

        shared.on_snapshot(Rc::new(move |snap: &AudioSnapshot| {
            if let (Some(count_b), Some(list_b)) = (count_b_w.upgrade(), list_b_w.upgrade())
                && let Ok(mut cache) = cache_r.try_borrow_mut()
            {
                count_b.set_text(&format_stream_count(snap.sink_inputs.len(), loc));
                sync_stream_mixer_in_place(
                    &list_b,
                    &mut cache,
                    &snap.sink_inputs,
                    &snap.sinks,
                    &rt_c,
                    &fb_r,
                    loc,
                );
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
            coord_c.spawn_scoped(
                &rt,
                async move { audio_c.refresh_snapshot().await.ok() },
                move |snap_opt| {
                    if let Some(b) = btn_weak.upgrade() {
                        b.set_sensitive(true);
                    }
                    if let Some(ref s) = snap_opt {
                        sh.apply_snapshot(s);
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
    streams: &[SinkInputInfo],
    sinks: &[SinkInfo],
    rt: &StudioRuntime,
    suppress_fb: &Rc<Cell<bool>>,
    locale: UiLocale,
) {
    let new_indices: Vec<u32> = streams.iter().map(|s| s.index).collect();
    let new_sink_names: Vec<String> = sinks.iter().map(|s| s.name.clone()).collect();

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
                let max_ceil = f64::from(rt.audio.max_volume_percent().max(stream.volume_percent));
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
                            val_lbl.set_text(&format!("{}%", stream.volume_percent));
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
        container.append(&build_list_note_row(tr(
            locale,
            "当前没有正在播放声音的应用程序。当应用发声时，此处将显示独立音量滑杆与声卡切换菜单。",
            "No applications are currently playing audio. Active playback streams appear here automatically.",
        )));
        return;
    }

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

        let max_ceil = f64::from(rt.audio.max_volume_percent().max(stream.volume_percent));
        let s_adj =
            gtk4::Adjustment::new(f64::from(stream.volume_percent), 0.0, max_ceil, 1.0, 5.0, 0.0);
        let s_scale = gtk4::Scale::new(gtk4::Orientation::Horizontal, Some(&s_adj));
        s_scale.add_css_class("nd-tactile-slider");
        s_scale.set_draw_value(false);
        s_scale.set_hexpand(false);
        s_scale.set_size_request(STREAM_SLIDER_WIDTH, -1);
        s_scale.set_valign(gtk4::Align::Center);
        s_scale.update_relation(&[gtk4::accessible::Relation::LabelledBy(&[
            app_lbl.upcast_ref(),
        ])]);
        s_scale.set_tooltip_text(Some(tr(
            locale,
            "调节该应用程序独立播放音量",
            "Adjust per-application playback stream volume",
        )));
        set_pointer(&s_scale);

        let s_val = gtk4::Label::new(Some(&format!("{}%", stream.volume_percent)));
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
        let s_seq = Rc::new(Cell::new(0_u64));
        let s_timer: Rc<RefCell<Option<glib::SourceId>>> = Rc::new(RefCell::new(None));
        {
            let rt_c = rt.clone();
            let val_lbl_w = s_val.downgrade();
            let fb = Rc::clone(suppress_fb);
            let seq_cb = Rc::clone(&s_seq);
            let timer_cb = Rc::clone(&s_timer);
            s_scale.connect_value_changed(move |sc| {
                let pct = clamp_volume_percent(sc.value());
                if let Some(val_lbl) = val_lbl_w.upgrade() {
                    val_lbl.set_text(&format!("{pct}%"));
                }
                if fb.get() || rt_c.read_only_mode {
                    return;
                }
                cancel_debounce_timer(&seq_cb, &timer_cb);
                let seq = seq_cb.get();
                let seq_check = Rc::clone(&seq_cb);
                let timer_done = Rc::clone(&timer_cb);
                let sc_weak = sc.downgrade();
                let rt_bg = rt_c.clone();
                let src = glib::timeout_add_local_once(Duration::from_millis(150), move || {
                    if let Ok(mut t) = timer_done.try_borrow_mut() {
                        *t = None;
                    }
                    if sc_weak.upgrade().is_some() && seq_check.get() == seq {
                        let audio_c = rt_bg.audio.clone();
                        rt_bg.tokio_rt.spawn(async move {
                            let _ = audio_c.set_sink_input_volume(stream_idx, pct).await;
                        });
                    }
                });
                if let Ok(mut t) = timer_cb.try_borrow_mut() {
                    *t = Some(src);
                } else {
                    src.remove();
                }
            });
        }
        {
            let timer_unmap = Rc::clone(&s_timer);
            let seq_unmap = Rc::clone(&s_seq);
            s_scale.connect_unmap(move |_| cancel_debounce_timer(&seq_unmap, &timer_unmap));
            s_scale.connect_destroy(move |_| cancel_debounce_timer(&s_seq, &s_timer));
        }
        {
            let rt_c = rt.clone();
            let fb = Rc::clone(suppress_fb);
            let scale_w = s_scale.downgrade();
            let val_w = s_val.downgrade();
            let adj_w = s_adj.downgrade();
            s_mute.connect_toggled(move |tb| {
                let muted = tb.is_active();
                sync_mute_button(tb, MuteKind::Stream, muted, locale);
                if let (Some(sc), Some(vl), Some(adj)) =
                    (scale_w.upgrade(), val_w.upgrade(), adj_w.upgrade())
                {
                    apply_mute_and_overamp_visuals(
                        tb,
                        &sc,
                        &vl,
                        clamp_volume_percent(adj.value()),
                        muted,
                        false,
                    );
                }
                if fb.get() || rt_c.read_only_mode {
                    return;
                }
                let audio_c = rt_c.audio.clone();
                rt_c.tokio_rt.spawn(async move {
                    if let Err(err) = audio_c.set_sink_input_mute(stream_idx, muted).await {
                        tracing::warn!(%err, stream_idx, "failed setting stream mute");
                    }
                });
            });
        }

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
            if let Some(pos) = sinks.iter().position(|s| s.index == stream.sink_index)
                && let Ok(sel) = u32::try_from(pos)
            {
                route_dd.set_selected(sel);
            }
            let sinks_owned: Vec<String> = sinks.iter().map(|s| s.name.clone()).collect();
            let rt_c = rt.clone();
            let fb = Rc::clone(suppress_fb);
            route_dd.connect_selected_notify(move |dd| {
                if fb.get() || rt_c.read_only_mode {
                    return;
                }
                let pos = dd.selected() as usize;
                if let Some(target_sink) = sinks_owned.get(pos).cloned() {
                    let audio_c = rt_c.audio.clone();
                    rt_c.tokio_rt.spawn(async move {
                        if let Err(err) = audio_c.move_sink_input_to_sink(stream_idx, &target_sink).await {
                            tracing::warn!(%err, stream_idx, sink = %target_sink, "failed routing audio stream");
                        }
                    });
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
