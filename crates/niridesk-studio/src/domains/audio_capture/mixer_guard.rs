//! Domain 4 Submodule (Sub-tab 2 `"mixer"`) — PipeWire Low-Latency Clock Quantum,
//! Universal High-Rate USB & Wine Anti-Crackle Guard, and Per-Application Stream Mixer.
//!
//! - **What this file owns**:
//!   1. Card `"audio-input-quantum"`: Live PipeWire clock quantum readout & preset buttons
//!      (`Auto`, `256` ultra-low, `512` balanced gaming, `1024` power-save), plus the
//!      high-sample-rate (`>= 96 kHz`) USB & Wine/game (`512/48000`) anti-crackle guard
//!      (`probe_audio_xrun_guard_status`, `apply_audio_xrun_guard`).
//!   2. Card `"audio-mixer"`: Live in-place per-application playback stream mixer (`SinkInputInfo`)
//!      with mute toggles, `100%`/`150%` volume sliders, and per-stream output sink routing.
//! - **Does NOT own**: Output/input device routing, card profiles, or echo-cancel
//!   (`devices_profiles.rs`), nor screenshots/recording/OCR (`capture_record.rs`, `ocr_colors.rs`).
//! - **Fault-isolation boundaries**: Reuses `StreamRowWidgets` in place across `pactl subscribe`
//!   updates to prevent slider drag jitter; never invokes blocking `pw-dump`/`pw-top` on the GTK
//!   thread and skips live probes in `read_only_mode`.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::time::Duration;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    AudioGuardStatus, AudioSnapshot, SinkInfo, SinkInputInfo, apply_audio_xrun_guard,
    probe_audio_xrun_guard_status,
};

use super::{
    AudioDomainShared, MuteKind, append_row_caption, apply_mute_and_overamp_visuals,
    build_compact_dropdown, build_icon_pill, build_list_note_row, build_mute_toggle,
    clamp_volume_percent, set_switch_pointer, sync_mute_button,
};
use crate::domains::{
    BadgeKind, DomainCoordinator, SegmentedControl, build_list, build_list_row,
    build_section_card, build_segmented, clear_box_children, safe_icon, set_badge_state,
    set_pointer,
};
use crate::i18n_helpers::{localize_audio_device_name, localize_audio_stream_name};
use crate::runtime::{StudioInitialData, StudioRuntime};

// ============================================================================
// Card 1 ("audio-input-quantum"): PipeWire Clock Quantum & Anti-Crackle Guard
// ============================================================================

pub(super) fn build_quantum_guard_card(
    runtime: &StudioRuntime,
    initial: &StudioInitialData,
    coord: &DomainCoordinator,
    shared: &AudioDomainShared,
    loc: UiLocale,
) -> gtk4::Box {
    let (in_card, in_actions, in_body) = build_section_card(
        tr(
            loc,
            "PipeWire 采样缓冲帧与防爆音护盾",
            "PipeWire Clock Quantum & Anti-Crackle Guard",
        ),
        Some(tr(
            loc,
            "按游戏或影音场景切换采样缓冲帧，并自动保护高采样率 USB 声卡与 Wine 游戏防断流爆音。",
            "Set PipeWire low-latency clock buffer frames (including safe 512 gaming preset) and guard >= 96 kHz USB DACs and Wine games.",
        )),
    );

    let init_rate = initial.audio_snapshot.clock.rate.unwrap_or(48_000);
    let init_q = initial
        .audio_snapshot
        .clock
        .force_quantum
        .or(initial.audio_snapshot.clock.quantum)
        .unwrap_or(1024);
    let clock_badge = gtk4::Label::new(Some(&format!("{init_q} · {init_rate}Hz")));
    clock_badge.add_css_class("nd-badge");
    clock_badge.add_css_class("nd-tabular");
    in_actions.append(&clock_badge);

    // Row grammar: one `.nd-list` with two rows — quantum segmented + anti-crackle guard switch.
    let tune_list = build_list();

    let quantum_row = build_list_row(
        None,
        tr(loc, "PipeWire 采样缓冲帧", "Clock Quantum"),
        Some(&format_quantum_caption(init_q, init_rate, loc)),
        false,
    );
    let quantum_caption = quantum_row
        .subtitle
        .clone()
        .unwrap_or_else(|| gtk4::Label::new(None));

    let quantum_choices: [Option<u32>; 4] = [None, Some(256), Some(512), Some(1024)];
    let quantum_tips: Vec<String> = quantum_choices
        .iter()
        .map(|q| format_quantum_choice_label(*q, init_rate, loc))
        .collect();
    let quantum_opts: Vec<(Option<u32>, &str, Option<&str>)> = quantum_choices
        .iter()
        .zip(quantum_tips.iter())
        .map(|(q, tip)| (*q, format_quantum_short_label(*q, loc), Some(tip.as_str())))
        .collect();

    // The applied value is tracked separately so a rejected / read-only click can snap the
    // segmented control back to the real PipeWire state without re-firing `on_select`.
    let applied_q: Rc<Cell<Option<u32>>> =
        Rc::new(Cell::new(initial.audio_snapshot.clock.force_quantum));
    let seg_slot: Rc<RefCell<Option<SegmentedControl<Option<u32>>>>> = Rc::new(RefCell::new(None));
    let quantum_seg = {
        let rt = runtime.clone();
        let c_badge = clock_badge.clone();
        let cap_lbl = quantum_caption.clone();
        let coord_c = coord.clone();
        let shared_c = shared.clone();
        let applied = Rc::clone(&applied_q);
        let slot = Rc::clone(&seg_slot);
        build_segmented(
            &quantum_opts,
            initial.audio_snapshot.clock.force_quantum,
            move |target_q| {
                if rt.read_only_mode {
                    coord_c.toast(tr(
                        loc,
                        "只读预览模式：无法更改缓冲帧。",
                        "Read-only preview mode.",
                    ));
                    if let Some(seg) = slot.borrow().as_ref() {
                        seg.set_active(applied.get());
                    }
                    return;
                }
                let audio_c = rt.audio.clone();
                let c_badge_done = c_badge.clone();
                let cap_done = cap_lbl.clone();
                let coord_done = coord_c.clone();
                let sh = shared_c.clone();
                let applied_done = Rc::clone(&applied);
                let slot_done = Rc::clone(&slot);
                coord_c.spawn_scoped(
                    &rt,
                    async move {
                        let set_res = audio_c
                            .set_pipewire_force_quantum(target_q)
                            .await
                            .map_err(|e| e.to_string());
                        let snap = audio_c.refresh_snapshot().await.ok();
                        (set_res, snap)
                    },
                    move |(set_res, snap_opt)| {
                        if let Err(err) = set_res {
                            coord_done.toast(&match loc {
                                UiLocale::ZhCn => format!("切换 PipeWire 缓冲帧失败：{err}"),
                                UiLocale::EnUs => format!("Failed setting PipeWire quantum: {err}"),
                            });
                        }
                        if let Some(ref s) = snap_opt {
                            let q = s.clock.force_quantum.or(s.clock.quantum).unwrap_or(1024);
                            let r = s.clock.rate.unwrap_or(48_000);
                            c_badge_done.set_text(&format!("{q} · {r}Hz"));
                            cap_done.set_text(&format_quantum_caption(q, r, loc));
                            applied_done.set(s.clock.force_quantum);
                            sh.apply_snapshot(s);
                        }
                        if let Some(seg) = slot_done.borrow().as_ref() {
                            seg.set_active(applied_done.get());
                        }
                    },
                );
            },
        )
    };
    quantum_seg.container.add_css_class("nd-tabular");
    quantum_row.trailing.append(&quantum_seg.container);
    *seg_slot.borrow_mut() = Some(quantum_seg.clone());
    {
        let slot_clear = Rc::clone(&seg_slot);
        quantum_seg.container.connect_destroy(move |_| {
            slot_clear.borrow_mut().take();
        });
    }
    tune_list.append(&quantum_row.root);

    // Keep clock badge, caption & quantum segmented synced with incoming AudioSnapshot updates
    {
        let cb = clock_badge.clone();
        let cap_lbl = quantum_caption;
        let seg = quantum_seg;
        let applied = Rc::clone(&applied_q);
        shared.on_snapshot(Rc::new(move |snap: &AudioSnapshot| {
            let q = snap.clock.force_quantum.or(snap.clock.quantum).unwrap_or(1024);
            let r = snap.clock.rate.unwrap_or(48_000);
            cb.set_text(&format!("{q} · {r}Hz"));
            cap_lbl.set_text(&format_quantum_caption(q, r, loc));
            applied.set(snap.clock.force_quantum);
            seg.set_active(snap.clock.force_quantum);
            for opt in quantum_choices {
                seg.set_option_tooltip(opt, Some(&format_quantum_choice_label(opt, r, loc)));
            }
        }));
    }

    // Universal High-Rate USB & Gaming Anti-Crackle Guard (Rule 1 + Rule 2)
    let guard_row = build_list_row(
        None,
        tr(
            loc,
            "高采样率 USB 与游戏防爆音保护",
            "High-Rate USB & Gaming Anti-Crackle Guard",
        ),
        Some(tr(
            loc,
            "自动按 USB 硬件采样率等比扩展 ALSA 缓冲余量，并为 Wine 游戏设置 10.7ms 安全底线。",
            "Proportionally scales ALSA headroom for >= 96 kHz USB sinks (~10.7 ms) and sets a 512/48000 floor for Wine/games.",
        )),
        false,
    );

    let guard_badge = gtk4::Label::new(Some(tr(loc, "检测中", "Probing")));
    guard_badge.add_css_class("nd-badge");
    guard_badge.add_css_class("nd-tabular");

    let guard_hw_lbl = gtk4::Label::new(None);
    guard_hw_lbl.add_css_class("nd-tabular");
    guard_hw_lbl.add_css_class("nd-user-content");
    guard_hw_lbl.set_visible(false);
    append_row_caption(&guard_row, &guard_hw_lbl);

    let guard_switch = gtk4::Switch::new();
    guard_switch.set_valign(gtk4::Align::Center);
    guard_switch.update_property(&[gtk4::accessible::Property::Label(tr(
        loc,
        "高采样率 USB 与游戏防爆音保护开关",
        "High-rate USB and gaming anti-crackle guard switch",
    ))]);
    set_switch_pointer(&guard_switch);
    if runtime.read_only_mode {
        guard_switch.set_sensitive(false);
        guard_switch.set_tooltip_text(Some(tr(loc, "只读预览模式", "Read-only preview")));
    }

    guard_row.trailing.append(&guard_badge);
    guard_row.trailing.append(&guard_switch);
    tune_list.append(&guard_row.root);
    in_body.append(&tune_list);

    let guard_suppress = Rc::new(Cell::new(false));
    let render_guard_status = {
        let badge_w = guard_badge.clone();
        let hw_w = guard_hw_lbl;
        let sw_w = guard_switch.clone();
        let sup = Rc::clone(&guard_suppress);
        Rc::new(move |st: &AudioGuardStatus| {
            sup.set(true);
            sw_w.set_active(st.is_enabled());
            sup.set(false);
            let (kind, badge_txt) = format_audio_guard_badge(st, loc);
            set_badge_state(&badge_w, kind, badge_txt);
            if let Some(hw_summary) = format_audio_guard_hw_summary(st, loc) {
                hw_w.set_text(&hw_summary);
                hw_w.set_tooltip_text(Some(&hw_summary));
                hw_w.set_visible(true);
            } else {
                hw_w.set_visible(false);
            }
        })
    };

    if !runtime.read_only_mode {
        let rt_init = runtime.clone();
        let render_init = Rc::clone(&render_guard_status);
        coord.spawn_scoped(&rt_init, probe_audio_xrun_guard_status(), move |st| {
            render_init(&st);
        });
    } else {
        set_badge_state(&guard_badge, BadgeKind::Neutral, tr(loc, "预览模式", "Preview"));
    }

    {
        let rt = runtime.clone();
        let coord_c = coord.clone();
        let shared_c = shared.clone();
        let sup = Rc::clone(&guard_suppress);
        let render_fn = Rc::clone(&render_guard_status);
        guard_switch.connect_state_set(move |sw, active| {
            if sup.get() || rt.read_only_mode {
                return glib::Propagation::Proceed;
            }
            sw.set_sensitive(false);
            let sw_done = sw.clone();
            let render_done = Rc::clone(&render_fn);
            let coord_done = coord_c.clone();
            let audio_c = rt.audio.clone();
            let sh = shared_c.clone();
            coord_c.spawn_scoped(
                &rt,
                async move {
                    let res = apply_audio_xrun_guard(active)
                        .await
                        .map_err(|e| e.to_string());
                    let st = probe_audio_xrun_guard_status().await;
                    let snap = audio_c.refresh_snapshot().await.ok();
                    (res, st, snap)
                },
                move |(res, st, snap_opt)| {
                    sw_done.set_sensitive(true);
                    render_done(&st);
                    if let Some(ref s) = snap_opt {
                        sh.apply_snapshot(s);
                    }
                    match res {
                        Ok(outcome) => {
                            let msg = if outcome.enabled {
                                tr(
                                    loc,
                                    "已开启防爆音保护并重载 PipeWire 音频服务。",
                                    "Enabled anti-crackle guard and reloaded PipeWire audio services.",
                                )
                            } else {
                                tr(
                                    loc,
                                    "已关闭防爆音保护并恢复默认音频配置。",
                                    "Disabled anti-crackle guard and restored default audio configuration.",
                                )
                            };
                            coord_done.toast(msg);
                        }
                        Err(err) => {
                            coord_done.toast(&match loc {
                                UiLocale::ZhCn => format!("更新音频防爆音保护失败：{err}"),
                                UiLocale::EnUs => format!("Failed updating audio guard: {err}"),
                            });
                        }
                    }
                },
            );
            glib::Propagation::Proceed
        });
    }

    in_card
}

// ============================================================================
// Card 2 ("audio-mixer"): Per-Application Stream Mixer (`SinkInputInfo`)
// ============================================================================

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

pub(super) fn build_stream_mixer_card(
    runtime: &StudioRuntime,
    initial: &StudioInitialData,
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
        let shared_c = shared.clone();
        refresh_audio_btn.connect_clicked(move |_| {
            let audio_c = rt.audio.clone();
            let sh = shared_c.clone();
            rt.spawn_on_main(
                async move { audio_c.refresh_snapshot().await.ok() },
                move |snap_opt| {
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
                let rt_bg = rt_c.clone();
                glib::timeout_add_local_once(Duration::from_millis(150), move || {
                    if seq_check.get() == seq {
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

pub(super) fn format_stream_count(count: usize, locale: UiLocale) -> String {
    match locale {
        UiLocale::ZhCn => format!("{count} 个活动音频流"),
        UiLocale::EnUs => format!("{count} Active Streams"),
    }
}

/// Fixed width of a per-app stream slider so long app titles ellipsize instead of squeezing it.
const STREAM_SLIDER_WIDTH: i32 = 160;

/// Closed-state character budget of the per-stream output route DropDown.
const ROUTE_DROPDOWN_MAX_CHARS: i32 = 18;

/// Short segmented label for a quantum choice (full latency description lives in the tooltip).
pub(super) fn format_quantum_short_label(q_opt: Option<u32>, locale: UiLocale) -> &'static str {
    match q_opt {
        None => tr(locale, "自动", "Auto"),
        Some(256) => "256",
        Some(512) => "512",
        Some(1024) => "1024",
        Some(_) => tr(locale, "自定义", "Custom"),
    }
}

/// One-line live caption under the quantum row: current frames, sample rate and buffer latency.
pub(super) fn format_quantum_caption(quantum: u32, rate_hz: u32, locale: UiLocale) -> String {
    let ms = f64::from(quantum) * 1000.0 / f64::from(rate_hz.max(1));
    match locale {
        UiLocale::ZhCn => format!("当前 {quantum} 帧 · {rate_hz} Hz · 延迟 {ms:.1}ms"),
        UiLocale::EnUs => format!("Now {quantum} frames · {rate_hz} Hz · {ms:.1}ms latency"),
    }
}

pub(super) fn format_quantum_choice_label(
    q_opt: Option<u32>,
    rate_hz: u32,
    locale: UiLocale,
) -> String {
    let Some(q) = q_opt else {
        return tr(locale, "自动适应", "Automatic").to_string();
    };
    let ms = f64::from(q) * 1000.0 / f64::from(rate_hz.max(1));
    match (q, locale) {
        (256, UiLocale::ZhCn) => format!("256 ({ms:.1}ms 超低延迟)"),
        (256, UiLocale::EnUs) => format!("256 ({ms:.1}ms Ultra-Low)"),
        (512, UiLocale::ZhCn) => format!("512 ({ms:.1}ms 均衡)"),
        (512, UiLocale::EnUs) => format!("512 ({ms:.1}ms Balanced)"),
        (_, UiLocale::ZhCn) => format!("{q} ({ms:.1}ms 节能)"),
        (_, UiLocale::EnUs) => format!("{q} ({ms:.1}ms Power-Save)"),
    }
}

pub(super) fn format_audio_guard_badge(
    st: &AudioGuardStatus,
    loc: UiLocale,
) -> (BadgeKind, &'static str) {
    if st.has_underbuffered_high_rate_usb() {
        (BadgeKind::Warn, tr(loc, "建议开启", "Recommended"))
    } else if st.is_enabled() {
        (BadgeKind::Ok, tr(loc, "已保护", "Protected"))
    } else {
        (BadgeKind::Neutral, tr(loc, "默认缓冲", "Default"))
    }
}

fn format_audio_guard_hw_summary(st: &AudioGuardStatus, loc: UiLocale) -> Option<String> {
    if st.high_rate_usb_sinks.is_empty() {
        return None;
    }
    let parts: Vec<String> = st
        .high_rate_usb_sinks
        .iter()
        .map(|s| {
            let khz = f64::from(s.hardware_rate_hz) / 1000.0;
            let ms = s.current_headroom_ms();
            match loc {
                UiLocale::ZhCn => format!(
                    "{} ({:.0} kHz · 余量 {:.1} ms · 断流 {})",
                    s.display_name, khz, ms, s.xrun_errors
                ),
                UiLocale::EnUs => format!(
                    "{} ({:.0} kHz · headroom {:.1} ms · ERR {})",
                    s.display_name, khz, ms, s.xrun_errors
                ),
            }
        })
        .collect();
    Some(parts.join(" · "))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn audio_formatting_works_in_both_locales() {
        assert_eq!(format_stream_count(0, UiLocale::ZhCn), "0 个活动音频流");
        assert_eq!(format_stream_count(3, UiLocale::EnUs), "3 Active Streams");

        assert_eq!(
            format_quantum_choice_label(None, 48000, UiLocale::ZhCn),
            "自动适应"
        );
        assert_eq!(
            format_quantum_choice_label(None, 48000, UiLocale::EnUs),
            "Automatic"
        );
        assert_eq!(
            format_quantum_choice_label(Some(256), 48000, UiLocale::EnUs),
            "256 (5.3ms Ultra-Low)"
        );
        assert_eq!(
            format_quantum_choice_label(Some(512), 48000, UiLocale::ZhCn),
            "512 (10.7ms 均衡)"
        );
        assert_eq!(
            format_quantum_choice_label(Some(1024), 48000, UiLocale::ZhCn),
            "1024 (21.3ms 节能)"
        );

        assert_eq!(format_quantum_short_label(None, UiLocale::ZhCn), "自动");
        assert_eq!(format_quantum_short_label(None, UiLocale::EnUs), "Auto");
        assert_eq!(format_quantum_short_label(Some(512), UiLocale::EnUs), "512");
        assert_eq!(
            format_quantum_caption(512, 48000, UiLocale::ZhCn),
            "当前 512 帧 · 48000 Hz · 延迟 10.7ms"
        );
        assert_eq!(
            format_quantum_caption(1024, 48000, UiLocale::EnUs),
            "Now 1024 frames · 48000 Hz · 21.3ms latency"
        );
        // Zero sample rate must never divide by zero.
        assert!(format_quantum_caption(256, 0, UiLocale::EnUs).contains("256000.0ms"));
        for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
            let d_loc = match loc {
                UiLocale::ZhCn => niridesk_design::UiLocale::ZhCn,
                UiLocale::EnUs => niridesk_design::UiLocale::EnUs,
            };
            assert_eq!(
                niridesk_design::validate_single_language_copy(
                    d_loc,
                    &format_quantum_caption(512, 48000, loc)
                ),
                Ok(())
            );
        }
    }

    #[test]
    fn audio_guard_badges_pass_single_language_copy() {
        for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
            let d_loc = match loc {
                UiLocale::ZhCn => niridesk_design::UiLocale::ZhCn,
                UiLocale::EnUs => niridesk_design::UiLocale::EnUs,
            };
            for (wp, pulse, underbuf) in [
                (false, false, false),
                (true, true, false),
                (false, false, true),
            ] {
                let st = AudioGuardStatus {
                    wireplumber_guard_installed: wp,
                    pulse_wine_guard_installed: pulse,
                    wireplumber_conf_path: std::path::PathBuf::from("/tmp/wp.conf"),
                    pipewire_pulse_conf_path: std::path::PathBuf::from("/tmp/pw.conf"),
                    high_rate_usb_sinks: if underbuf {
                        vec![niridesk_sys::UsbAudioSinkGuardInfo {
                            node_name: "alsa_output.usb-Test-00.analog-stereo".into(),
                            display_name: "Test USB DAC".into(),
                            hardware_rate_hz: 192_000,
                            current_headroom: 512,
                            current_period_size: 512,
                            recommended_headroom: 2048,
                            recommended_period_size: 1024,
                            xrun_errors: 10,
                        }]
                    } else {
                        Vec::new()
                    },
                    total_usb_xruns: if underbuf { 10 } else { 0 },
                };
                let (_kind, txt) = format_audio_guard_badge(&st, loc);
                assert_eq!(
                    niridesk_design::validate_single_language_copy(d_loc, txt),
                    Ok(())
                );
            }
        }
    }
}
