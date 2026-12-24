//! Card 2 (`"audio-mixer"`): Live in-place per-application playback stream mixer
//! (`SinkInputInfo`) with mute toggles, `100%`/`150%` sliders, and output sink routing.
//!
//! ## Lifecycle Invariants
//! - `refresh_audio_btn` runs via `DomainCoordinator::spawn_scoped` with a weak button handle so
//!   rebuilds cancel pending refreshes cleanly.
//! - The 150 ms slider debounce timer upgrades a weak `Scale` handle (`sc.downgrade()`) before
//!   dispatching `set_sink_input_volume`, preventing stale RPCs after row teardown.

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
use crate::domains::{
    DomainCoordinator, build_list, build_list_row, build_section_card, clear_box_children,
    safe_icon, set_pointer,
};
use crate::i18n_helpers::{localize_audio_device_name, localize_audio_stream_name};
use crate::runtime::{StudioInitialData, StudioRuntime};

#[derive(Default)]
struct StreamMixerCache {
    stream_indices: Vec<u32>,
    sink_names: Vec<String>,
    rows: HashMap<u32, StreamRowWidgets>,
}

struct StreamRowWidgets {
    app_lbl: gtk4::Label,
    mute_btn: gtk4::ToggleButton,
    adj: gtk4::Adjustment,
    scale: gtk4::Scale,
    val_lbl: gtk4::Label,
    route_dd: Option<gtk4::DropDown>,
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

    // Register snapshot listener to keep mixer rows live
    {
        let rt_c = runtime.clone();
        let cache_r = Rc::clone(&stream_mixer_cache);
        let fb_r = Rc::clone(&shared.suppress_feedback);
        let count_b = stream_count_badge;
        let list_b = streams_list_box;

        shared.on_snapshot(Rc::new(move |snap: &AudioSnapshot| {
            count_b.set_text(&format_stream_count(snap.sink_inputs.len(), loc));
            sync_stream_mixer_in_place(
                &list_b,
                &mut cache_r.borrow_mut(),
                &snap.sink_inputs,
                &snap.sinks,
                &rt_c,
                &fb_r,
                loc,
            );
        }));
    }

    // Register overamp listener to update slider ceilings when 150% switch changes in Sub-tab 1
    {
        let cache_r = Rc::clone(&stream_mixer_cache);
        shared.on_overamp(Rc::new(move |enabled: bool| {
            let max_v = if enabled { 150.0 } else { 100.0 };
            for w in cache_r.borrow().rows.values() {
                if w.adj.value() > max_v {
                    w.adj.set_value(max_v);
                }
                w.adj.set_upper(max_v);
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
                let app_txt = localize_audio_stream_name(
                    &stream.app_name,
                    stream.media_name.as_deref(),
                    stream.pid,
                    locale,
                );
                w.app_lbl.set_text(&app_txt);
                w.mute_btn.set_active(stream.muted);
                sync_mute_button(&w.mute_btn, MuteKind::Stream, stream.muted, locale);
                let max_ceil = f64::from(rt.audio.max_volume_percent().max(stream.volume_percent));
                if (w.adj.upper() - max_ceil).abs() > f64::EPSILON {
                    w.adj.set_upper(max_ceil);
                }
                if !w.scale.state_flags().contains(gtk4::StateFlags::ACTIVE) {
                    w.adj.set_value(f64::from(stream.volume_percent));
                    w.val_lbl.set_text(&format!("{}%", stream.volume_percent));
                }
                apply_mute_and_overamp_visuals(
                    &w.mute_btn,
                    &w.scale,
                    &w.val_lbl,
                    stream.volume_percent,
                    stream.muted,
                    false,
                );
                if let Some(ref dd) = w.route_dd
                    && let Some(cur_sink_pos) = sinks.iter().position(|s| s.index == stream.sink_index)
                {
                    dd.set_selected(cur_sink_pos as u32);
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
        .map(|(i, s)| localize_audio_device_name(&s.description, false, i, locale))
        .collect();

    for stream in streams {
        // One compact `.nd-row` per stream: [app icon | app — media …] → [mute][slider][%][route]
        let app_txt = localize_audio_stream_name(
            &stream.app_name,
            stream.media_name.as_deref(),
            stream.pid,
            locale,
        );
        let row = build_list_row(None, &app_txt, None, false);
        let app_lbl = row.title.clone();
        app_lbl.add_css_class("nd-user-content");
        if let Some(pid) = stream.pid.filter(|&p| p > 0) {
            app_lbl.set_tooltip_text(Some(&format!("{app_txt} · PID {pid}")));
        }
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
        {
            let rt_c = rt.clone();
            let val_lbl = s_val.clone();
            let fb = Rc::clone(suppress_fb);
            let s_seq = Rc::new(Cell::new(0_u64));
            s_scale.connect_value_changed(move |sc| {
                let pct = clamp_volume_percent(sc.value());
                val_lbl.set_text(&format!("{pct}%"));
                if fb.get() || rt_c.read_only_mode {
                    return;
                }
                let seq = s_seq.get().wrapping_add(1);
                s_seq.set(seq);
                let seq_check = Rc::clone(&s_seq);
                let sc_weak = sc.downgrade();
                let rt_bg = rt_c.clone();
                glib::timeout_add_local_once(Duration::from_millis(150), move || {
                    if sc_weak.upgrade().is_some() && seq_check.get() == seq {
                        let audio_c = rt_bg.audio.clone();
                        rt_bg.tokio_rt.spawn(async move {
                            let _ = audio_c.set_sink_input_volume(stream_idx, pct).await;
                        });
                    }
                });
            });
        }
        {
            let rt_c = rt.clone();
            let fb = Rc::clone(suppress_fb);
            let s_scale_c = s_scale.clone();
            let s_val_c = s_val.clone();
            let s_adj_c = s_adj.clone();
            s_mute.connect_toggled(move |tb| {
                let muted = tb.is_active();
                sync_mute_button(tb, MuteKind::Stream, muted, locale);
                apply_mute_and_overamp_visuals(
                    tb,
                    &s_scale_c,
                    &s_val_c,
                    clamp_volume_percent(s_adj_c.value()),
                    muted,
                    false,
                );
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
            if let Some(cur_sink_pos) = sinks.iter().position(|s| s.index == stream.sink_index) {
                route_dd.set_selected(cur_sink_pos as u32);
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
            Some(route_dd)
        } else {
            None
        };

        container.append(&row.root);

        cache.rows.insert(
            stream.index,
            StreamRowWidgets {
                app_lbl,
                mute_btn: s_mute,
                adj: s_adj,
                scale: s_scale,
                val_lbl: s_val,
                route_dd: route_dd_opt,
            },
        );
    }
}
