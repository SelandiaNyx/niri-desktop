//! Domain 3 — 音频与混音路由 (`AudioStreams`):
//! - Live `AudioController` Output Sinks & Input Sources selector cards
//! - Master tactile volume/mic sliders + `150%` Overamp switch
//! - PipeWire low-latency clock quantum selector (`Auto / 256 / 512 / 1024`)
//! - Per-App Stream Mixer (`SinkInputInfo`) with live per-app volume sliders, mute toggles, and sink routing

use std::cell::Cell;
use std::rc::Rc;

use gtk4::prelude::*;
use selandia_sys::{AudioSnapshot, SinkInfo, SinkInputInfo, SourceInfo, pulse_library_version};

use crate::domains::{
    DomainCoordinator, build_domain_hero, build_section_card, configure_ellipsize,
    create_domain_scroller, safe_icon, set_pointer,
};
use crate::runtime::{StudioInitialData, StudioRuntime};

pub fn build_audio_streams_domain(
    runtime: &StudioRuntime,
    initial: &StudioInitialData,
    coord: &DomainCoordinator,
) -> gtk4::ScrolledWindow {
    let (scroller, page) = create_domain_scroller();

    let pa_ver = pulse_library_version();
    let active_vol = initial
        .audio_snapshot
        .active_sink()
        .map_or(initial.shell_snapshot.audio_volume_percent, |s| s.volume_percent);

    let (hero, hero_badge) = build_domain_hero(
        "DOMAIN 03",
        "音频与混音路由",
        "PIPEWIRE AUDIO TOPOLOGY & STREAM MIXER",
        "零轮询 pactl 事件驱动 · 150% 超分增益控制 · PipeWire 竞技低延迟 Quantum · 应用级独立混音路由",
        &format!("PipeWire · libpulse {pa_ver} · {active_vol}%"),
    );
    page.append(&hero);

    let suppress_feedback = Rc::new(Cell::new(false));

    // ========================================================================
    // Card 1: Master Output Sinks, Tactile Volume & `150%` Over-Amplification
    // ========================================================================
    let (out_card, out_actions, out_body) = build_section_card(
        "主输出声卡与超分音量",
        "MASTER OUTPUT SINKS & 150% OVERAMP",
        Some("点击声卡卡片即时切换默认输出并将全部活动音频流无缝迁移至目标设备"),
    );
    coord.register_card("audio-master", &scroller, &out_card);

    let overamp_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    let overamp_lbl = gtk4::Label::new(Some("150% 超分增益"));
    overamp_lbl.add_css_class("nyx-caption");
    let overamp_switch = gtk4::Switch::builder()
        .active(initial.audio_snapshot.overamp_enabled || active_vol > 100)
        .valign(gtk4::Align::Center)
        .build();
    set_pointer(&overamp_switch);
    overamp_box.append(&overamp_lbl);
    overamp_box.append(&overamp_switch);
    out_actions.append(&overamp_box);

    // Master Volume Slider + Mute Toggle
    let master_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
    let mute_btn = gtk4::Button::with_label(
        if initial.audio_snapshot.active_sink().is_some_and(|s| s.muted) {
            "󰝟 已静音"
        } else {
            "󰕾 输出音量"
        },
    );
    mute_btn.add_css_class("nyx-pill-btn");
    set_pointer(&mute_btn);

    let init_max = if overamp_switch.is_active() { 150.0 } else { 100.0 };
    let vol_adj = gtk4::Adjustment::new(f64::from(active_vol), 0.0, init_max, 1.0, 5.0, 0.0);
    let vol_scale = gtk4::Scale::new(gtk4::Orientation::Horizontal, Some(&vol_adj));
    vol_scale.add_css_class("nyx-tactile-slider");
    vol_scale.set_draw_value(false);
    vol_scale.set_hexpand(true);

    let vol_readout = gtk4::Label::new(Some(&format!("{active_vol}%")));
    vol_readout.add_css_class("nyx-metric-sm");
    vol_readout.set_width_chars(5);
    vol_readout.set_xalign(1.0);

    master_row.append(&mute_btn);
    master_row.append(&vol_scale);
    master_row.append(&vol_readout);
    out_body.append(&master_row);

    let sinks_list_box = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    out_body.append(&sinks_list_box);
    page.append(&out_card);

    // ========================================================================
    // Card 2: Input Sources (Microphone) & PipeWire Low-Latency Quantum
    // ========================================================================
    let (in_card, in_actions, in_body) = build_section_card(
        "麦克风输入源与低延迟时钟",
        "INPUT SOURCES & PIPEWIRE CLOCK QUANTUM",
        Some("管理物理录音输入源，并按场景动态锁定 PipeWire 采样缓冲帧 (256 / 512 / 1024)"),
    );
    coord.register_card("audio-input-quantum", &scroller, &in_card);

    let init_rate = initial.audio_snapshot.clock.rate.unwrap_or(48_000);
    let init_q = initial
        .audio_snapshot
        .clock
        .force_quantum
        .or(initial.audio_snapshot.clock.quantum)
        .unwrap_or(1024);
    let clock_badge = gtk4::Label::new(Some(&format!("Clock: {init_q}q @ {init_rate} Hz")));
    clock_badge.add_css_class("nyx-badge");
    in_actions.append(&clock_badge);

    // Mic Gain + Mic Mute Row
    let active_src = initial.audio_snapshot.active_source();
    let init_mic_vol = active_src.map_or(100, |s| s.volume_percent);
    let init_mic_muted = active_src.is_some_and(|s| s.muted);

    let mic_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
    let mic_mute_btn = gtk4::Button::with_label(if init_mic_muted {
        "󰍭 麦克风静音"
    } else {
        "󰍬 麦克风增益"
    });
    mic_mute_btn.add_css_class("nyx-pill-btn");
    set_pointer(&mic_mute_btn);

    let mic_adj = gtk4::Adjustment::new(f64::from(init_mic_vol), 0.0, 120.0, 1.0, 5.0, 0.0);
    let mic_scale = gtk4::Scale::new(gtk4::Orientation::Horizontal, Some(&mic_adj));
    mic_scale.add_css_class("nyx-tactile-slider");
    mic_scale.set_draw_value(false);
    mic_scale.set_hexpand(true);

    let mic_readout = gtk4::Label::new(Some(&format!("{init_mic_vol}%")));
    mic_readout.add_css_class("nyx-metric-sm");
    mic_readout.set_width_chars(5);
    mic_readout.set_xalign(1.0);

    mic_row.append(&mic_mute_btn);
    mic_row.append(&mic_scale);
    mic_row.append(&mic_readout);
    in_body.append(&mic_row);

    let sources_list_box = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    in_body.append(&sources_list_box);

    // PipeWire Quantum Segmented Selector (`Auto`, `256`, `512`, `1024`)
    let quantum_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let q_lbl = gtk4::Label::new(Some("PipeWire Quantum 缓冲帧:"));
    q_lbl.add_css_class("nyx-caption");
    quantum_row.append(&q_lbl);

    let quantum_choices: [(Option<u32>, &str); 4] = [
        (None, "Auto 动态自适应"),
        (Some(256), "256 (5.3ms 竞技超低延迟)"),
        (Some(512), "512 (10.7ms 创作均衡)"),
        (Some(1024), "1024 (21.3ms 稳态低功耗)"),
    ];
    let quantum_btns: Vec<(Option<u32>, gtk4::Button)> = quantum_choices
        .iter()
        .map(|(q_opt, text)| {
            let b = gtk4::Button::with_label(text);
            b.add_css_class("nyx-pill-btn");
            b.add_css_class("nyx-tabular");
            if *q_opt == initial.audio_snapshot.clock.force_quantum {
                b.add_css_class("active");
            }
            set_pointer(&b);
            quantum_row.append(&b);
            (*q_opt, b)
        })
        .collect();
    let quantum_btns_rc = Rc::new(quantum_btns);

    for (q_opt, btn) in quantum_btns_rc.iter() {
        let target_q = *q_opt;
        let rt = runtime.clone();
        let all_q = Rc::clone(&quantum_btns_rc);
        let c_badge = clock_badge.clone();
        btn.connect_clicked(move |_| {
            for (q, b) in all_q.iter() {
                if *q == target_q {
                    b.add_css_class("active");
                } else {
                    b.remove_css_class("active");
                }
            }
            if rt.read_only_mode {
                return;
            }
            let audio_c = rt.audio.clone();
            let c_badge_done = c_badge.clone();
            rt.spawn_on_main(
                async move {
                    let _ = audio_c.set_pipewire_force_quantum(target_q).await;
                    audio_c.refresh_snapshot().await.ok()
                },
                move |snap_opt| {
                    if let Some(s) = snap_opt {
                        let q = s.clock.force_quantum.or(s.clock.quantum).unwrap_or(1024);
                        let r = s.clock.rate.unwrap_or(48_000);
                        c_badge_done.set_text(&format!("Clock: {q}q @ {r} Hz"));
                    }
                },
            );
        });
    }

    in_body.append(&quantum_row);
    page.append(&in_card);

    // ========================================================================
    // Card 3: Per-Application Stream Mixer (`SinkInputInfo`)
    // ========================================================================
    let (mix_card, mix_actions, mix_body) = build_section_card(
        "应用独立混音与输出路由",
        "PER-APPLICATION STREAM MIXER",
        Some("实时捕获所有正在发声的 PipeWire 客户端流，支持单应用独立音量、静音与声卡热切换"),
    );
    coord.register_card("audio-mixer", &scroller, &mix_card);

    let stream_count_badge = gtk4::Label::new(Some(&format!(
        "{} Active Streams",
        initial.audio_snapshot.sink_inputs.len()
    )));
    stream_count_badge.add_css_class("nyx-badge");

    let refresh_audio_btn = gtk4::Button::with_label("↻ 刷新管线");
    refresh_audio_btn.add_css_class("nyx-pill-btn");
    set_pointer(&refresh_audio_btn);

    mix_actions.append(&stream_count_badge);
    mix_actions.append(&refresh_audio_btn);

    let streams_list_box = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
    mix_body.append(&streams_list_box);
    page.append(&mix_card);

    // Populate UI from an `AudioSnapshot`
    let apply_snapshot_to_ui: Rc<dyn Fn(&AudioSnapshot)> = {
        let rt = runtime.clone();
        let guard_fb = Rc::clone(&suppress_feedback);
        let hero_badge = hero_badge.clone();
        let mute_btn = mute_btn.clone();
        let vol_adj = vol_adj.clone();
        let vol_readout = vol_readout.clone();
        let mic_mute_btn = mic_mute_btn.clone();
        let mic_adj = mic_adj.clone();
        let mic_readout = mic_readout.clone();
        let clock_badge = clock_badge.clone();
        let stream_count_badge = stream_count_badge.clone();
        let sinks_list_box = sinks_list_box.clone();
        let sources_list_box = sources_list_box.clone();
        let streams_list_box = streams_list_box.clone();
        let pa_ver = pa_ver.clone();

        Rc::new(move |snap: &AudioSnapshot| {
            guard_fb.set(true);

            if let Some(sink) = snap.active_sink() {
                hero_badge.set_text(&format!(
                    "PipeWire · libpulse {pa_ver} · {}%",
                    sink.volume_percent
                ));
                mute_btn.set_label(if sink.muted {
                    "󰝟 已静音"
                } else {
                    "󰕾 输出音量"
                });
                vol_adj.set_value(f64::from(sink.volume_percent));
                vol_readout.set_text(&format!("{}%", sink.volume_percent));
            }

            if let Some(src) = snap.active_source() {
                mic_mute_btn.set_label(if src.muted {
                    "󰍭 麦克风静音"
                } else {
                    "󰍬 麦克风增益"
                });
                mic_adj.set_value(f64::from(src.volume_percent));
                mic_readout.set_text(&format!("{}%", src.volume_percent));
            }

            let q = snap.clock.force_quantum.or(snap.clock.quantum).unwrap_or(1024);
            let r = snap.clock.rate.unwrap_or(48_000);
            clock_badge.set_text(&format!("Clock: {q}q @ {r} Hz"));
            stream_count_badge.set_text(&format!("{} Active Streams", snap.sink_inputs.len()));

            rebuild_sink_cards(&sinks_list_box, &snap.sinks, &rt);
            rebuild_source_cards(&sources_list_box, &snap.sources, &rt);
            rebuild_stream_mixer(
                &streams_list_box,
                &snap.sink_inputs,
                &snap.sinks,
                &rt,
            );

            guard_fb.set(false);
        })
    };

    apply_snapshot_to_ui(&initial.audio_snapshot);

    // Wire Master Overamp, Volume, Mute, Mic Volume, Mic Mute, and Refresh
    {
        let rt = runtime.clone();
        let adj = vol_adj.clone();
        overamp_switch.connect_state_set(move |_, enabled| {
            rt.audio.set_overamp_enabled(enabled);
            let max_v = if enabled { 150.0 } else { 100.0 };
            if adj.value() > max_v {
                adj.set_value(max_v);
            }
            adj.set_upper(max_v);
            glib::Propagation::Proceed
        });
    }
    {
        let rt = runtime.clone();
        let fb = Rc::clone(&suppress_feedback);
        let ro = vol_readout;
        vol_scale.connect_value_changed(move |sc| {
            let pct = sc.value().round().clamp(0.0, 150.0) as u16;
            ro.set_text(&format!("{pct}%"));
            if fb.get() || rt.read_only_mode {
                return;
            }
            let audio_c = rt.audio.clone();
            rt.tokio_rt.spawn(async move {
                let _ = audio_c.set_sink_volume(None, pct).await;
            });
        });
    }
    {
        let rt = runtime.clone();
        let apply_ui = Rc::clone(&apply_snapshot_to_ui);
        mute_btn.connect_clicked(move |_| {
            if rt.read_only_mode {
                return;
            }
            let audio_c = rt.audio.clone();
            let ui_c = Rc::clone(&apply_ui);
            rt.spawn_on_main(
                async move {
                    let _ = audio_c.toggle_default_mute().await;
                    audio_c.refresh_snapshot().await.ok()
                },
                move |snap_opt| {
                    if let Some(ref s) = snap_opt {
                        ui_c(s);
                    }
                },
            );
        });
    }
    {
        let rt = runtime.clone();
        let fb = Rc::clone(&suppress_feedback);
        let ro = mic_readout;
        mic_scale.connect_value_changed(move |sc| {
            let pct = sc.value().round().clamp(0.0, 120.0) as u16;
            ro.set_text(&format!("{pct}%"));
            if fb.get() || rt.read_only_mode {
                return;
            }
            let audio_c = rt.audio.clone();
            rt.tokio_rt.spawn(async move {
                let _ = audio_c.set_source_volume(None, pct).await;
            });
        });
    }
    {
        let rt = runtime.clone();
        let apply_ui = Rc::clone(&apply_snapshot_to_ui);
        mic_mute_btn.connect_clicked(move |_| {
            if rt.read_only_mode {
                return;
            }
            let audio_c = rt.audio.clone();
            let ui_c = Rc::clone(&apply_ui);
            rt.spawn_on_main(
                async move {
                    let _ = audio_c.toggle_default_mic_mute().await;
                    audio_c.refresh_snapshot().await.ok()
                },
                move |snap_opt| {
                    if let Some(ref s) = snap_opt {
                        ui_c(s);
                    }
                },
            );
        });
    }
    {
        let rt = runtime.clone();
        let apply_ui = Rc::clone(&apply_snapshot_to_ui);
        refresh_audio_btn.connect_clicked(move |_| {
            let audio_c = rt.audio.clone();
            let ui_c = Rc::clone(&apply_ui);
            rt.spawn_on_main(
                async move { audio_c.refresh_snapshot().await.ok() },
                move |snap_opt| {
                    if let Some(ref s) = snap_opt {
                        ui_c(s);
                    }
                },
            );
        });
    }

    // Live zero-polling `AudioController::subscribe()` listener when running interactively!
    if !runtime.read_only_mode {
        let (mut rx, _sub_handle) = {
            let _guard = runtime.tokio_rt.enter();
            runtime.audio.subscribe()
        };
        let (tx_ui, mut rx_ui) = tokio::sync::mpsc::unbounded_channel::<AudioSnapshot>();
        runtime.tokio_rt.spawn(async move {
            while rx.changed().await.is_ok() {
                let snap = rx.borrow_and_update().clone();
                if tx_ui.send(snap).is_err() {
                    break;
                }
            }
        });
        let apply_ui = Rc::clone(&apply_snapshot_to_ui);
        let scroller_weak = scroller.downgrade();
        glib::MainContext::default().spawn_local(async move {
            while let Some(snap) = rx_ui.recv().await {
                if scroller_weak.upgrade().is_none() {
                    break;
                }
                apply_ui(&snap);
            }
        });
    }

    scroller
}

fn clear_box_children(container: &gtk4::Box) {
    while let Some(child) = container.first_child() {
        container.remove(&child);
    }
}

fn rebuild_sink_cards(container: &gtk4::Box, sinks: &[SinkInfo], rt: &StudioRuntime) {
    clear_box_children(container);
    if sinks.is_empty() {
        let empty = gtk4::Label::new(Some("未检测到活动 PipeWire 输出设备"));
        empty.add_css_class("nyx-caption");
        empty.set_halign(gtk4::Align::Start);
        container.append(&empty);
        return;
    }

    for sink in sinks {
        let btn = gtk4::Button::new();
        btn.add_css_class("nyx-subcard");
        if sink.is_default {
            btn.add_css_class("selected");
        }
        set_pointer(&btn);

        let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
        let icon = safe_icon(sink.icon_name.as_deref(), "audio-speakers-symbolic");

        let text_col = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
        text_col.set_hexpand(true);
        let title = gtk4::Label::new(Some(&sink.description));
        title.add_css_class("nyx-nav-title");
        title.set_halign(gtk4::Align::Start);
        configure_ellipsize(&title, 52);

        let port_txt = sink.active_port.as_deref().unwrap_or(&sink.name);
        let sub = gtk4::Label::new(Some(&format!("{} · State: {}", port_txt, sink.state)));
        sub.add_css_class("nyx-caption");
        sub.set_halign(gtk4::Align::Start);
        configure_ellipsize(&sub, 60);

        text_col.append(&title);
        text_col.append(&sub);

        let badge = gtk4::Label::new(Some(&format!(
            "{}{}%",
            if sink.is_default { "DEFAULT · " } else { "" },
            sink.volume_percent
        )));
        badge.add_css_class("nyx-badge");
        if sink.is_default {
            badge.add_css_class("nyx-badge-accent");
        }

        row.append(&icon);
        row.append(&text_col);
        row.append(&badge);
        btn.set_child(Some(&row));

        let sink_name = sink.name.clone();
        let rt_c = rt.clone();
        btn.connect_clicked(move |_| {
            if rt_c.read_only_mode {
                return;
            }
            let audio_c = rt_c.audio.clone();
            let target = sink_name.clone();
            rt_c.tokio_rt.spawn(async move {
                let _ = audio_c.set_default_sink(&target).await;
            });
        });

        container.append(&btn);
    }
}

fn rebuild_source_cards(container: &gtk4::Box, sources: &[SourceInfo], rt: &StudioRuntime) {
    clear_box_children(container);
    let phys_sources: Vec<&SourceInfo> = sources.iter().filter(|s| !s.is_monitor).collect();
    let list_to_show: Vec<&SourceInfo> = if phys_sources.is_empty() {
        sources.iter().collect()
    } else {
        phys_sources
    };

    for src in list_to_show {
        let btn = gtk4::Button::new();
        btn.add_css_class("nyx-subcard");
        if src.is_default {
            btn.add_css_class("selected");
        }
        set_pointer(&btn);

        let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
        let icon = gtk4::Image::from_icon_name("audio-input-microphone-symbolic");

        let title = gtk4::Label::new(Some(&src.description));
        title.add_css_class("nyx-nav-title");
        title.set_halign(gtk4::Align::Start);
        title.set_hexpand(true);
        configure_ellipsize(&title, 52);

        let badge = gtk4::Label::new(Some(if src.is_default {
            "DEFAULT MIC"
        } else {
            "INPUT"
        }));
        badge.add_css_class("nyx-badge");
        if src.is_default {
            badge.add_css_class("nyx-badge-accent");
        }

        row.append(&icon);
        row.append(&title);
        row.append(&badge);
        btn.set_child(Some(&row));

        let src_name = src.name.clone();
        let rt_c = rt.clone();
        btn.connect_clicked(move |_| {
            if rt_c.read_only_mode {
                return;
            }
            let audio_c = rt_c.audio.clone();
            let target = src_name.clone();
            rt_c.tokio_rt.spawn(async move {
                let _ = audio_c.set_default_source(&target).await;
            });
        });

        container.append(&btn);
    }
}

fn rebuild_stream_mixer(
    container: &gtk4::Box,
    streams: &[SinkInputInfo],
    sinks: &[SinkInfo],
    rt: &StudioRuntime,
) {
    clear_box_children(container);
    if streams.is_empty() {
        let empty_card = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
        empty_card.add_css_class("nyx-subcard");
        let icon = gtk4::Image::from_icon_name("multimedia-volume-control-symbolic");
        let lbl = gtk4::Label::new(Some(
            "当前暂无活跃的应用音频播放流 — 当浏览器、播放器或游戏发声时，将在此实时显示独立推子与路由下拉菜单。",
        ));
        lbl.add_css_class("nyx-caption");
        lbl.set_wrap(true);
        lbl.set_xalign(0.0);
        lbl.set_hexpand(true);
        empty_card.append(&icon);
        empty_card.append(&lbl);
        container.append(&empty_card);
        return;
    }

    let sink_labels: Vec<String> = sinks.iter().map(|s| s.description.clone()).collect();
    let sink_refs: Vec<&str> = sink_labels.iter().map(String::as_str).collect();

    for stream in streams {
        let row_card = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
        row_card.add_css_class("nyx-subcard");

        let top = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
        let icon = safe_icon(
            stream.icon_name.as_deref(),
            "audio-speakers-symbolic",
        );

        let app_txt = match stream.media_name {
            Some(ref media) if !media.is_empty() => format!("{} — {}", stream.app_name, media),
            _ => stream.app_name.clone(),
        };
        let app_lbl = gtk4::Label::new(Some(&app_txt));
        app_lbl.add_css_class("nyx-nav-title");
        app_lbl.set_halign(gtk4::Align::Start);
        app_lbl.set_hexpand(true);
        configure_ellipsize(&app_lbl, 44);

        let pid_badge = gtk4::Label::new(Some(&format!(
            "Stream #{} · PID {}",
            stream.index,
            stream.pid.unwrap_or(0)
        )));
        pid_badge.add_css_class("nyx-badge");

        top.append(&icon);
        top.append(&app_lbl);
        top.append(&pid_badge);

        let controls = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
        let s_mute = gtk4::ToggleButton::with_label(if stream.muted { "静音" } else { "发声" });
        s_mute.add_css_class("nyx-pill-btn");
        s_mute.set_active(stream.muted);
        set_pointer(&s_mute);

        let max_ceil = f64::from(rt.audio.max_volume_percent().max(stream.volume_percent));
        let s_adj = gtk4::Adjustment::new(
            f64::from(stream.volume_percent),
            0.0,
            max_ceil,
            1.0,
            5.0,
            0.0,
        );
        let s_scale = gtk4::Scale::new(gtk4::Orientation::Horizontal, Some(&s_adj));
        s_scale.add_css_class("nyx-tactile-slider");
        s_scale.set_draw_value(false);
        s_scale.set_hexpand(true);

        let s_val = gtk4::Label::new(Some(&format!("{}%", stream.volume_percent)));
        s_val.add_css_class("nyx-metric-sm");
        s_val.set_width_chars(5);

        let stream_idx = stream.index;
        {
            let rt_c = rt.clone();
            let val_lbl = s_val.clone();
            s_scale.connect_value_changed(move |sc| {
                let pct = sc.value().round().clamp(0.0, 150.0) as u16;
                val_lbl.set_text(&format!("{pct}%"));
                if rt_c.read_only_mode {
                    return;
                }
                let audio_c = rt_c.audio.clone();
                rt_c.tokio_rt.spawn(async move {
                    let _ = audio_c.set_sink_input_volume(stream_idx, pct).await;
                });
            });
        }
        {
            let rt_c = rt.clone();
            s_mute.connect_toggled(move |tb| {
                let muted = tb.is_active();
                tb.set_label(if muted { "静音" } else { "发声" });
                if rt_c.read_only_mode {
                    return;
                }
                let audio_c = rt_c.audio.clone();
                rt_c.tokio_rt.spawn(async move {
                    let _ = audio_c.set_sink_input_mute(stream_idx, muted).await;
                });
            });
        }

        controls.append(&s_mute);
        controls.append(&s_scale);
        controls.append(&s_val);

        if !sink_refs.is_empty() {
            let route_dd = gtk4::DropDown::from_strings(&sink_refs);
            if let Some(cur_sink_pos) = sinks.iter().position(|s| s.index == stream.sink_index) {
                route_dd.set_selected(cur_sink_pos as u32);
            }
            let sinks_owned: Vec<String> = sinks.iter().map(|s| s.name.clone()).collect();
            let rt_c = rt.clone();
            route_dd.connect_selected_notify(move |dd| {
                if rt_c.read_only_mode {
                    return;
                }
                let pos = dd.selected() as usize;
                if let Some(target_sink) = sinks_owned.get(pos).cloned() {
                    let audio_c = rt_c.audio.clone();
                    rt_c.tokio_rt.spawn(async move {
                        let _ = audio_c.move_sink_input_to_sink(stream_idx, &target_sink).await;
                    });
                }
            });
            controls.append(&route_dd);
        }

        row_card.append(&top);
        row_card.append(&controls);
        container.append(&row_card);
    }
}
