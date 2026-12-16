//! Domain 4 — Audio & Screen Capture (`StudioTab::AudioCapture`):
//! - PipeWire Output/Input devices, `150%` Overamp, Low-Latency Clock Quantum, Per-App Stream Mixer
//! - Capture & OCR Center:
//!   - Native `selandia-capture` Region/Window/Screen Screenshot + inline annotation
//!   - Hardware Screen Recorder (`gpu-screen-recorder` VA-API start/stop, FPS, codec, desktop/mic audio)
//!   - Offline Screen OCR (`selandia-capture` / `tesseract` `chi_sim+eng` / `eng`)
//!   - 24-Color Picked Swatch History (`pick_screen_color_and_store` + 1-click `#RRGGBB` copy)

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use gtk4::prelude::*;
use selandia_design::tr;
use selandia_ipc::{DaemonRequest, UiLocale};
use selandia_sys::{
    AudioGuardStatus, AudioSnapshot, CaptureError, PickedColorSwatch, RecordCodec, RecordFps,
    RecordTarget, ScreenRecorderConfig, ScreenRecorderController, ScreenshotTarget, SinkInfo,
    SinkInputInfo, SourceInfo, StateStore, apply_audio_xrun_guard, capture_region_screenshot,
    default_color_swatches_json_path, default_recordings_dir, default_state_db_path,
    is_selandia_capture_available, load_swatches_json, probe_audio_xrun_guard_status,
    pulse_library_version, record_picked_color_swatch, run_screen_ocr, trigger_niri_screenshot,
};

use crate::domains::{
    BadgeKind, DomainCoordinator, build_domain_hero, build_section_card, clear_box_children,
    configure_ellipsize, create_domain_scroller, make_pill_button, safe_icon, set_badge_state,
    set_pill_active, set_pointer,
};
use crate::i18n_helpers::{localize_audio_device_name, localize_audio_stream_name};
use crate::runtime::{StudioInitialData, StudioRuntime};

pub fn build_audio_capture_domain(
    runtime: &StudioRuntime,
    initial: &StudioInitialData,
    coord: &DomainCoordinator,
) -> gtk4::ScrolledWindow {
    let (scroller, page) = create_domain_scroller();
    let loc = runtime.theme_state.borrow().locale;

    let pa_ver = pulse_library_version();
    let active_vol = initial
        .audio_snapshot
        .active_sink()
        .map_or(initial.shell_snapshot.audio_volume_percent, |s| s.volume_percent);

    let (hero, hero_badge) = build_domain_hero(
        tr(loc, "音频与屏幕捕获", "AUDIO & MEDIA CAPTURE"),
        tr(loc, "音频与录屏", "Audio & Capture"),
        tr(
            loc,
            "管理 PipeWire 输出输入设备与应用独立混音，集成区域截图、VA-API 硬件录屏、离线 OCR 识字与屏幕取色盘。",
            "Manage PipeWire audio devices and per-app mixing alongside screenshots, VA-API screen recording, offline OCR, and color swatches.",
        ),
        &format!("PipeWire · libpulse {pa_ver} · {active_vol}%"),
    );
    page.append(&hero);

    let suppress_feedback = Rc::new(Cell::new(false));
    let stream_mixer_cache: Rc<RefCell<StreamMixerCache>> =
        Rc::new(RefCell::new(StreamMixerCache::default()));

    // ========================================================================
    // Card 1: Master Output Sinks, Tactile Volume & `150%` Over-Amplification
    // ========================================================================
    let (out_card, out_actions, out_body) = build_section_card(
        tr(loc, "输出设备与音量上限", "Output Devices & Over-Amplification"),
        Some(tr(
            loc,
            "点击设备切换默认音频输出，并将正在播放的音频流无缝迁移至目标声卡。",
            "Select an output sink to switch default playback and migrate active audio streams seamlessly.",
        )),
    );
    coord.register_card("audio-master", &scroller, &out_card);

    let overamp_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    let overamp_lbl = gtk4::Label::new(Some(tr(loc, "150% 音量增益", "150% Over-Amplification")));
    overamp_lbl.add_css_class("nyx-caption");
    let overamp_switch = gtk4::Switch::builder()
        .active(initial.audio_snapshot.overamp_enabled || active_vol > 100)
        .valign(gtk4::Align::Center)
        .build();
    overamp_switch.update_relation(&[gtk4::accessible::Relation::LabelledBy(&[overamp_lbl.upcast_ref()])]);
    overamp_switch.set_tooltip_text(Some(tr(
        loc,
        "超过 100% 音量可能产生音频削波失真",
        "Boost above 100% (may clip audio)",
    )));
    if runtime.read_only_mode {
        overamp_switch.set_sensitive(false);
        overamp_switch.set_tooltip_text(Some(tr(loc, "只读预览模式", "Read-only preview")));
    }
    set_pointer(&overamp_switch);
    overamp_box.append(&overamp_lbl);
    overamp_box.append(&overamp_switch);
    out_actions.append(&overamp_box);

    let master_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
    let init_muted = initial.audio_snapshot.active_sink().is_some_and(|s| s.muted);
    let mute_btn = gtk4::Button::with_label(if init_muted {
        tr(loc, "已静音", "Muted")
    } else {
        tr(loc, "主音量", "Master Volume")
    });
    mute_btn.add_css_class("nyx-pill-btn");
    set_pointer(&mute_btn);

    let init_max = if overamp_switch.is_active() { 150.0 } else { 100.0 };
    let vol_adj = gtk4::Adjustment::new(f64::from(active_vol), 0.0, init_max, 1.0, 5.0, 0.0);
    let vol_scale = gtk4::Scale::new(gtk4::Orientation::Horizontal, Some(&vol_adj));
    vol_scale.add_css_class("nyx-tactile-slider");
    vol_scale.set_draw_value(false);
    vol_scale.set_hexpand(true);
    set_pointer(&vol_scale);
    vol_scale.update_property(&[gtk4::accessible::Property::Label(tr(
        loc,
        "主输出音量",
        "Master Output Volume",
    ))]);
    vol_scale.set_tooltip_text(Some(tr(loc, "调节默认输出设备音量", "Adjust master output volume")));

    let vol_readout = gtk4::Label::new(Some(&format!("{active_vol}%")));
    vol_readout.add_css_class("nyx-metric-sm");
    vol_readout.set_width_chars(5);
    vol_readout.set_xalign(1.0);
    apply_mute_and_overamp_visuals(&mute_btn, &vol_scale, &vol_readout, active_vol, init_muted, true);

    master_row.append(&mute_btn);
    master_row.append(&vol_scale);
    master_row.append(&vol_readout);
    out_body.append(&master_row);

    let sinks_list_box = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    out_body.append(&sinks_list_box);
    page.append(&out_card);

    // ========================================================================
    // Card 2: Input Microphones & PipeWire Low-Latency Clock Quantum
    // ========================================================================
    let (in_card, in_actions, in_body) = build_section_card(
        tr(loc, "麦克风输入与低延迟缓冲帧", "Input Microphones & Low-Latency Clock"),
        Some(tr(
            loc,
            "管理录音输入设备，并按场景锁定 PipeWire 采样缓冲帧大小。",
            "Select recording input devices and configure PipeWire low-latency clock buffer frames.",
        )),
    );
    coord.register_card("audio-input-quantum", &scroller, &in_card);

    let init_rate = initial.audio_snapshot.clock.rate.unwrap_or(48_000);
    let init_q = initial
        .audio_snapshot
        .clock
        .force_quantum
        .or(initial.audio_snapshot.clock.quantum)
        .unwrap_or(1024);
    let clock_badge = gtk4::Label::new(Some(&format!("{init_q} · {init_rate}Hz")));
    clock_badge.add_css_class("nyx-badge");
    in_actions.append(&clock_badge);

    let active_src = initial.audio_snapshot.active_source();
    let init_mic_vol = active_src.map_or(100, |s| s.volume_percent);
    let init_mic_muted = active_src.is_some_and(|s| s.muted);

    let mic_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
    let mic_mute_btn = gtk4::Button::with_label(if init_mic_muted {
        tr(loc, "麦克风已静音", "Mic Muted")
    } else {
        tr(loc, "麦克风增益", "Mic Gain")
    });
    mic_mute_btn.add_css_class("nyx-pill-btn");
    set_pointer(&mic_mute_btn);

    let mic_adj = gtk4::Adjustment::new(f64::from(init_mic_vol), 0.0, 120.0, 1.0, 5.0, 0.0);
    let mic_scale = gtk4::Scale::new(gtk4::Orientation::Horizontal, Some(&mic_adj));
    mic_scale.add_css_class("nyx-tactile-slider");
    mic_scale.set_draw_value(false);
    mic_scale.set_hexpand(true);
    set_pointer(&mic_scale);
    mic_scale.update_property(&[gtk4::accessible::Property::Label(tr(
        loc,
        "麦克风增益",
        "Microphone Gain",
    ))]);
    mic_scale.set_tooltip_text(Some(tr(loc, "调节默认麦克风输入增益", "Adjust microphone input gain")));

    let mic_readout = gtk4::Label::new(Some(&format!("{init_mic_vol}%")));
    mic_readout.add_css_class("nyx-metric-sm");
    mic_readout.set_width_chars(5);
    mic_readout.set_xalign(1.0);
    apply_mute_and_overamp_visuals(
        &mic_mute_btn,
        &mic_scale,
        &mic_readout,
        init_mic_vol,
        init_mic_muted,
        false,
    );

    mic_row.append(&mic_mute_btn);
    mic_row.append(&mic_scale);
    mic_row.append(&mic_readout);
    in_body.append(&mic_row);

    let sources_list_box = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    in_body.append(&sources_list_box);

    let quantum_row = gtk4::FlowBox::builder()
        .selection_mode(gtk4::SelectionMode::None)
        .min_children_per_line(1)
        .max_children_per_line(5)
        .column_spacing(6)
        .row_spacing(6)
        .homogeneous(false)
        .hexpand(true)
        .build();
    let q_lbl = gtk4::Label::new(Some(tr(loc, "PipeWire 采样缓冲帧", "Clock Quantum")));
    q_lbl.add_css_class("nyx-caption");
    q_lbl.set_valign(gtk4::Align::Center);
    quantum_row.insert(&q_lbl, -1);

    let quantum_choices: [Option<u32>; 4] = [None, Some(256), Some(512), Some(1024)];
    let quantum_btns: Vec<(Option<u32>, gtk4::Button)> = quantum_choices
        .iter()
        .map(|q_opt| {
            let lbl = format_quantum_choice_label(*q_opt, init_rate, loc);
            let b = make_pill_button(&lbl, *q_opt == initial.audio_snapshot.clock.force_quantum);
            b.add_css_class("nyx-tabular");
            quantum_row.insert(&b, -1);
            (*q_opt, b)
        })
        .collect();
    let mut q_idx = 0;
    while let Some(child) = quantum_row.child_at_index(q_idx) {
        child.set_focusable(false);
        q_idx += 1;
    }
    let quantum_btns_rc = Rc::new(quantum_btns);

    for (q_opt, btn) in quantum_btns_rc.iter() {
        let target_q = *q_opt;
        let rt = runtime.clone();
        let all_q = Rc::clone(&quantum_btns_rc);
        let c_badge = clock_badge.clone();
        let coord_c = coord.clone();
        btn.connect_clicked(move |_| {
            if rt.read_only_mode {
                coord_c.toast(tr(loc, "只读预览模式：无法更改缓冲帧。", "Read-only preview mode."));
                return;
            }
            let audio_c = rt.audio.clone();
            let c_badge_done = c_badge.clone();
            let all_q_done = Rc::clone(&all_q);
            let coord_done = coord_c.clone();
            rt.spawn_on_main(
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
                    if let Some(s) = snap_opt {
                        let q = s.clock.force_quantum.or(s.clock.quantum).unwrap_or(1024);
                        let r = s.clock.rate.unwrap_or(48_000);
                        c_badge_done.set_text(&format!("{q} · {r}Hz"));
                        for (opt, b) in all_q_done.iter() {
                            b.set_label(&format_quantum_choice_label(*opt, r, loc));
                            set_pill_active(b, *opt == s.clock.force_quantum);
                        }
                    }
                },
            );
        });
    }

    in_body.append(&quantum_row);

    // Universal High-Rate USB & Gaming Anti-Crackle Guard (Rule 1 + Rule 2)
    let guard_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
    guard_row.add_css_class("nyx-subcard");
    guard_row.set_hexpand(true);

    let guard_text_col = gtk4::Box::new(gtk4::Orientation::Vertical, 3);
    guard_text_col.set_hexpand(true);

    let guard_title_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let guard_title = gtk4::Label::new(Some(tr(
        loc,
        "高采样率 USB 与游戏防爆音保护",
        "High-Rate USB & Gaming Anti-Crackle Guard",
    )));
    guard_title.add_css_class("nyx-nav-title");
    guard_title.set_halign(gtk4::Align::Start);

    let guard_badge = gtk4::Label::new(Some(tr(loc, "检测中", "Probing")));
    guard_badge.add_css_class("nyx-badge");
    guard_badge.add_css_class("nyx-tabular");
    guard_title_row.append(&guard_title);
    guard_title_row.append(&guard_badge);

    let guard_desc = gtk4::Label::new(Some(tr(
        loc,
        "自动按 USB 硬件采样率等比扩展 ALSA 缓冲余量，并为 Wine 游戏设置 10.7ms 安全底线。",
        "Proportionally scales ALSA headroom for >= 96 kHz USB sinks (~10.7 ms) and sets a 512/48000 floor for Wine/games.",
    )));
    guard_desc.add_css_class("nyx-caption");
    guard_desc.set_halign(gtk4::Align::Start);
    guard_desc.set_wrap(true);
    guard_desc.set_xalign(0.0);

    let guard_hw_lbl = gtk4::Label::new(None);
    guard_hw_lbl.add_css_class("nyx-caption");
    guard_hw_lbl.add_css_class("nyx-tabular");
    guard_hw_lbl.add_css_class("nyx-user-content");
    guard_hw_lbl.set_halign(gtk4::Align::Start);
    guard_hw_lbl.set_wrap(true);
    guard_hw_lbl.set_xalign(0.0);
    guard_hw_lbl.set_visible(false);

    guard_text_col.append(&guard_title_row);
    guard_text_col.append(&guard_desc);
    guard_text_col.append(&guard_hw_lbl);

    let guard_switch = gtk4::Switch::new();
    guard_switch.set_valign(gtk4::Align::Center);
    guard_switch.update_property(&[gtk4::accessible::Property::Label(tr(
        loc,
        "高采样率 USB 与游戏防爆音保护开关",
        "High-rate USB and gaming anti-crackle guard switch",
    ))]);
    set_pointer(&guard_switch);
    if runtime.read_only_mode {
        guard_switch.set_sensitive(false);
        guard_switch.set_tooltip_text(Some(tr(loc, "只读预览模式", "Read-only preview")));
    }

    guard_row.append(&guard_text_col);
    guard_row.append(&guard_switch);
    in_body.append(&guard_row);

    let guard_suppress = Rc::new(Cell::new(false));
    let render_guard_status = {
        let badge_w = guard_badge.clone();
        let hw_w = guard_hw_lbl.clone();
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
        let sup = Rc::clone(&guard_suppress);
        let render_fn = Rc::clone(&render_guard_status);
        let c_badge = clock_badge.clone();
        let all_q = Rc::clone(&quantum_btns_rc);
        guard_switch.connect_state_set(move |sw, active| {
            if sup.get() || rt.read_only_mode {
                return glib::Propagation::Proceed;
            }
            sw.set_sensitive(false);
            let sw_done = sw.clone();
            let render_done = Rc::clone(&render_fn);
            let coord_done = coord_c.clone();
            let audio_c = rt.audio.clone();
            let c_badge_done = c_badge.clone();
            let all_q_done = Rc::clone(&all_q);
            rt.spawn_on_main(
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
                    if let Some(s) = snap_opt {
                        let q = s.clock.force_quantum.or(s.clock.quantum).unwrap_or(1024);
                        let r = s.clock.rate.unwrap_or(48_000);
                        c_badge_done.set_text(&format!("{q} · {r}Hz"));
                        for (opt, b) in all_q_done.iter() {
                            b.set_label(&format_quantum_choice_label(*opt, r, loc));
                            set_pill_active(b, *opt == s.clock.force_quantum);
                        }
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

    page.append(&in_card);

    // ========================================================================
    // Card 3: Per-Application Stream Mixer (`SinkInputInfo`)
    // ========================================================================
    let (mix_card, mix_actions, mix_body) = build_section_card(
        tr(loc, "应用独立混音器", "Per-Application Stream Mixer"),
        Some(tr(
            loc,
            "单独调节每个正在发声应用的音量、静音开关与目标输出设备。",
            "Adjust individual volume, mute, and output device routing for each active application stream.",
        )),
    );
    coord.register_card("audio-mixer", &scroller, &mix_card);

    let stream_count_badge = gtk4::Label::new(Some(&format_stream_count(
        initial.audio_snapshot.sink_inputs.len(),
        loc,
    )));
    stream_count_badge.add_css_class("nyx-badge");

    let refresh_audio_btn = gtk4::Button::with_label(tr(loc, "刷新音频列表", "Refresh Audio"));
    refresh_audio_btn.add_css_class("nyx-pill-btn");
    set_pointer(&refresh_audio_btn);

    mix_actions.append(&stream_count_badge);
    mix_actions.append(&refresh_audio_btn);

    let streams_list_box = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
    mix_body.append(&streams_list_box);
    page.append(&mix_card);

    // ========================================================================
    // Card 4: Capture, Hardware Screen Recorder, Offline OCR & 24-Color Swatches
    // ========================================================================
    let native_capture_available =
        initial.wallpaper_library.backends.selandia_capture || is_selandia_capture_available();
    let cap_subtitle = if native_capture_available {
        tr(
            loc,
            "使用原生 selandia-capture 进行区域截图、画笔标注与离线 OCR 识字，集成 gpu-screen-recorder 硬件录屏与 24 色取色历史。",
            "Native selandia-capture for region screenshots, inline annotation, and offline OCR alongside VA-API screen recording and 24-color swatches.",
        )
    } else {
        tr(
            loc,
            "调用合成器原生截图、gpu-screen-recorder 硬件录屏、离线 OCR 识字及 24 色取色历史。",
            "Capture screenshots, record VA-API MP4 video, run offline OCR, and pick screen color swatches.",
        )
    };
    let (cap_card, cap_actions, cap_body) = build_section_card(
        tr(
            loc,
            "截图、硬件录屏、离线 OCR 与取色盘",
            "Screenshots, Screen Recorder, Offline OCR & Color Swatches",
        ),
        Some(cap_subtitle),
    );
    coord.register_card("capture-center", &scroller, &cap_card);

    let (cap_eng_kind, cap_eng_txt, cap_eng_tip) =
        format_capture_engine_badge(native_capture_available, loc);
    let cap_engine_badge = gtk4::Label::new(None);
    set_badge_state(&cap_engine_badge, cap_eng_kind, cap_eng_txt);
    cap_engine_badge.set_tooltip_text(Some(cap_eng_tip));
    cap_actions.append(&cap_engine_badge);

    let rec_installed = ScreenRecorderController::is_installed();
    let rec_badge = gtk4::Label::new(None);
    if rec_installed {
        set_badge_state(
            &rec_badge,
            BadgeKind::Ok,
            tr(loc, "VA-API 录屏就绪", "VA-API Recorder Ready"),
        );
    } else {
        set_badge_state(&rec_badge, BadgeKind::Warn, tr(loc, "未安装", "Not installed"));
        rec_badge.set_tooltip_text(Some(tr(
            loc,
            "未安装 gpu-screen-recorder",
            "gpu-screen-recorder is not installed",
        )));
    }
    cap_actions.append(&rec_badge);

    // Subsection A: Screenshot + Native Annotation (`selandia-capture`)
    let shot_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    shot_box.add_css_class("nyx-subcard");
    let shot_lbl = gtk4::Label::new(Some(tr(loc, "快速截图：", "Screenshots:")));
    shot_lbl.add_css_class("nyx-nav-title");

    let btn_shot_region =
        gtk4::Button::with_label(tr(loc, "框选区域截图", "Region Screenshot"));
    btn_shot_region.add_css_class("nyx-action-primary");
    set_pointer(&btn_shot_region);

    let btn_shot_win =
        gtk4::Button::with_label(tr(loc, "当前聚焦窗口", "Focused Window"));
    btn_shot_win.add_css_class("nyx-pill-btn");
    set_pointer(&btn_shot_win);

    let btn_shot_screen =
        gtk4::Button::with_label(tr(loc, "整个显示器屏幕", "Full Display"));
    btn_shot_screen.add_css_class("nyx-pill-btn");
    set_pointer(&btn_shot_screen);

    let annotate_spacer = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
    annotate_spacer.set_hexpand(true);
    let annotate_lbl = gtk4::Label::new(Some(tr(
        loc,
        "截图后打开标注编辑器",
        "Open Annotation Editor",
    )));
    annotate_lbl.add_css_class("nyx-caption");
    let annotate_switch = gtk4::Switch::builder()
        .active(true)
        .valign(gtk4::Align::Center)
        .build();
    annotate_switch.update_relation(&[gtk4::accessible::Relation::LabelledBy(&[
        annotate_lbl.upcast_ref(),
    ])]);
    annotate_switch.set_tooltip_text(Some(if native_capture_available {
        tr(
            loc,
            "框选截图完成后在 selandia-capture 原生标注画布中编辑并复制",
            "Open the native selandia-capture annotation canvas after region selection",
        )
    } else {
        tr(
            loc,
            "区域截图完成后自动打开标注编辑器",
            "Open annotation editor automatically after region capture",
        )
    }));
    set_pointer(&annotate_switch);

    shot_box.append(&shot_lbl);
    shot_box.append(&btn_shot_region);
    shot_box.append(&btn_shot_win);
    shot_box.append(&btn_shot_screen);
    shot_box.append(&annotate_spacer);
    shot_box.append(&annotate_lbl);
    shot_box.append(&annotate_switch);
    cap_body.append(&shot_box);

    // Subsection B: Hardware Screen Recorder (`gpu-screen-recorder`)
    let rec_box = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
    rec_box.add_css_class("nyx-subcard");

    let rec_cfg: Rc<RefCell<ScreenRecorderConfig>> = Rc::new(RefCell::new(ScreenRecorderConfig {
        target: RecordTarget::Screen,
        fps: RecordFps::Fps60,
        codec: RecordCodec::Auto,
        include_desktop_audio: true,
        include_microphone: false,
        output_dir: default_recordings_dir(),
    }));

    let rec_top = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let rec_title = gtk4::Label::new(Some(tr(
        loc,
        "硬件加速屏幕录制 (gpu-screen-recorder)",
        "Hardware Screen Recorder (gpu-screen-recorder)",
    )));
    rec_title.add_css_class("nyx-nav-title");
    rec_title.set_halign(gtk4::Align::Start);
    rec_title.set_hexpand(true);

    let rec_toggle_btn =
        gtk4::Button::with_label(tr(loc, "开始硬件录屏", "Start Recording"));
    rec_toggle_btn.add_css_class("nyx-action-primary");
    if !rec_installed {
        rec_toggle_btn.set_sensitive(false);
        rec_toggle_btn.set_tooltip_text(Some(tr(
            loc,
            "未安装 gpu-screen-recorder，请在软件与安全页面安装",
            "gpu-screen-recorder not installed; install it in Packages & Security",
        )));
    } else if runtime.read_only_mode {
        rec_toggle_btn.set_sensitive(false);
        rec_toggle_btn.set_tooltip_text(Some(tr(loc, "只读预览模式", "Read-only preview")));
    }
    set_pointer(&rec_toggle_btn);
    rec_top.append(&rec_title);
    if !rec_installed {
        let rec_install_btn = make_pill_button(tr(loc, "前往安装", "Install Tool"), false);
        rec_install_btn.set_tooltip_text(Some(tr(
            loc,
            "跳转到软件与安全页安装录屏组件",
            "Open Packages & Security to install recorder",
        )));
        let coord_jump = coord.clone();
        rec_install_btn.connect_clicked(move |_| {
            coord_jump.navigate_to(selandia_ipc::StudioTab::PackagesSecurity, "pkg-inventory");
        });
        rec_top.append(&rec_install_btn);
    }
    rec_top.append(&rec_toggle_btn);

    let rec_opts = gtk4::FlowBox::builder()
        .selection_mode(gtk4::SelectionMode::None)
        .min_children_per_line(1)
        .max_children_per_line(6)
        .column_spacing(8)
        .row_spacing(6)
        .homogeneous(false)
        .hexpand(true)
        .build();
    let target_labels = [
        tr(loc, "全屏画面", "Full Screen"),
        tr(loc, "当前窗口", "Focused Window"),
        tr(loc, "XDG Portal", "XDG Portal"),
    ];
    let rec_target_dd = gtk4::DropDown::from_strings(&target_labels);
    rec_target_dd.set_selected(0);
    rec_target_dd.update_property(&[gtk4::accessible::Property::Label(tr(
        loc,
        "录屏采集目标",
        "Recording Target",
    ))]);
    rec_target_dd.set_tooltip_text(Some(tr(
        loc,
        "选择录制整个屏幕、当前焦点窗口或 Portal 会话",
        "Choose full screen, focused window, or portal capture target",
    )));
    set_pointer(&rec_target_dd);

    let fps_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 4);
    let fps_btns: Rc<RefCell<Vec<(RecordFps, gtk4::Button)>>> = Rc::new(RefCell::new(Vec::new()));
    for fps in RecordFps::ALL {
        let b = make_pill_button(&format!("{} FPS", fps.as_u32()), fps == RecordFps::Fps60);
        fps_box.append(&b);
        fps_btns.borrow_mut().push((fps, b));
    }

    let codec_labels = [
        tr(loc, "自动编码", "Auto Codec"),
        "AV1",
        "HEVC",
        "H.264",
    ];
    let rec_codec_dd = gtk4::DropDown::from_strings(&codec_labels);
    rec_codec_dd.set_selected(0);
    rec_codec_dd.update_property(&[gtk4::accessible::Property::Label(tr(
        loc,
        "硬件编码格式",
        "Video Codec",
    ))]);
    rec_codec_dd.set_tooltip_text(Some(tr(
        loc,
        "选择硬件视频编码格式（自动、AV1、HEVC 或 H.264）",
        "Choose hardware video codec (Auto, AV1, HEVC, or H.264)",
    )));
    set_pointer(&rec_codec_dd);

    let rec_desk_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    let rec_desk_lbl = gtk4::Label::new(Some(tr(loc, "系统内录声", "Desktop Audio")));
    rec_desk_lbl.add_css_class("nyx-caption");
    let rec_desk_sw = gtk4::Switch::builder()
        .active(true)
        .valign(gtk4::Align::Center)
        .build();
    rec_desk_sw.update_relation(&[gtk4::accessible::Relation::LabelledBy(&[rec_desk_lbl.upcast_ref()])]);
    set_pointer(&rec_desk_sw);
    rec_desk_box.append(&rec_desk_lbl);
    rec_desk_box.append(&rec_desk_sw);

    let rec_mic_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    let rec_mic_lbl = gtk4::Label::new(Some(tr(loc, "录制麦克风", "Microphone")));
    rec_mic_lbl.add_css_class("nyx-caption");
    let rec_mic_sw = gtk4::Switch::builder()
        .active(false)
        .valign(gtk4::Align::Center)
        .build();
    rec_mic_sw.update_relation(&[gtk4::accessible::Relation::LabelledBy(&[rec_mic_lbl.upcast_ref()])]);
    set_pointer(&rec_mic_sw);
    rec_mic_box.append(&rec_mic_lbl);
    rec_mic_box.append(&rec_mic_sw);

    rec_opts.insert(&rec_target_dd, -1);
    rec_opts.insert(&fps_box, -1);
    rec_opts.insert(&rec_codec_dd, -1);
    rec_opts.insert(&rec_desk_box, -1);
    rec_opts.insert(&rec_mic_box, -1);
    let mut rec_flow_idx = 0;
    while let Some(child) = rec_opts.child_at_index(rec_flow_idx) {
        child.set_focusable(false);
        rec_flow_idx += 1;
    }

    if rec_installed {
        let rec_arc = Arc::clone(&runtime.screen_recorder);
        let btn_init = rec_toggle_btn.clone();
        let badge_init = rec_badge.clone();
        let opts_init = rec_opts.clone();
        coord.spawn_scoped(
            runtime,
            async move { rec_arc.lock().await.status().active },
            move |active| {
                if active {
                    btn_init.remove_css_class("nyx-action-primary");
                    btn_init.add_css_class("nyx-action-danger");
                    btn_init.set_label(tr(loc, "停止并保存录屏", "Stop Recording"));
                    set_badge_state(&badge_init, BadgeKind::Err, "● REC");
                    opts_init.set_sensitive(false);
                }
            },
        );
    }

    rec_box.append(&rec_top);
    rec_box.append(&rec_opts);
    cap_body.append(&rec_box);

    // Subsection C: Offline Screen OCR (`tesseract`) + 24-Color Picked Swatch History
    let ocr_swatch_grid = gtk4::Grid::builder()
        .column_spacing(12)
        .row_spacing(8)
        .column_homogeneous(true)
        .hexpand(true)
        .build();

    let ocr_pane = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    ocr_pane.add_css_class("nyx-subcard");
    let ocr_hdr = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let ocr_title = gtk4::Label::new(Some(if native_capture_available {
        tr(
            loc,
            "离线屏幕识字 OCR (selandia-capture)",
            "Offline Screen OCR (selandia-capture)",
        )
    } else {
        tr(
            loc,
            "离线屏幕识字 OCR (tesseract)",
            "Offline Screen OCR (tesseract)",
        )
    }));
    ocr_title.add_css_class("nyx-nav-title");
    ocr_title.set_halign(gtk4::Align::Start);
    ocr_title.set_hexpand(true);

    let has_tesseract = !initial.tesseract_langs.is_empty();
    let has_chi_sim = initial.tesseract_langs.iter().any(|l| l == "chi_sim");
    let ocr_ready = native_capture_available || has_tesseract;
    let (ocr_badge_kind, ocr_badge_txt) =
        format_ocr_engine_badge(native_capture_available, has_tesseract, has_chi_sim, loc);
    let ocr_lang_badge = gtk4::Label::new(None);
    set_badge_state(&ocr_lang_badge, ocr_badge_kind, ocr_badge_txt);

    let copy_ocr_btn = gtk4::Button::with_label(tr(loc, "复制", "Copy"));
    copy_ocr_btn.add_css_class("nyx-pill-btn");
    copy_ocr_btn.set_tooltip_text(Some(tr(loc, "复制识别文本", "Copy recognized text")));
    set_pointer(&copy_ocr_btn);

    let run_ocr_btn = gtk4::Button::with_label(tr(loc, "框选识字", "Capture OCR"));
    run_ocr_btn.add_css_class("nyx-action-primary");
    if !ocr_ready {
        run_ocr_btn.set_sensitive(false);
        run_ocr_btn.set_tooltip_text(Some(tr(
            loc,
            "未检测到 selandia-capture 或离线 OCR 语言包",
            "selandia-capture or offline OCR language packs not detected",
        )));
    } else if runtime.read_only_mode {
        run_ocr_btn.set_sensitive(false);
        run_ocr_btn.set_tooltip_text(Some(tr(loc, "只读预览模式", "Read-only preview")));
    }
    set_pointer(&run_ocr_btn);

    ocr_hdr.append(&ocr_title);
    ocr_hdr.append(&ocr_lang_badge);
    ocr_hdr.append(&copy_ocr_btn);
    ocr_hdr.append(&run_ocr_btn);

    let ocr_scroll = gtk4::ScrolledWindow::builder()
        .hscrollbar_policy(gtk4::PolicyType::Never)
        .vscrollbar_policy(gtk4::PolicyType::Automatic)
        .min_content_height(64)
        .hexpand(true)
        .build();
    ocr_scroll.add_css_class("nyx-code-scroll");
    let ocr_view = gtk4::TextView::builder()
        .editable(true)
        .wrap_mode(gtk4::WrapMode::WordChar)
        .top_margin(6)
        .bottom_margin(6)
        .left_margin(8)
        .right_margin(8)
        .build();
    ocr_view.add_css_class("nyx-code-editor");
    ocr_scroll.set_child(Some(&ocr_view));

    ocr_pane.append(&ocr_hdr);
    ocr_pane.append(&ocr_scroll);

    // 24-Color Swatch Ring Buffer Pane
    let swatch_pane = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    swatch_pane.add_css_class("nyx-subcard");
    let swatch_hdr = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let swatch_title = gtk4::Label::new(Some(tr(
        loc,
        "屏幕取色与 24 色历史记录",
        "Screen Color Picker & 24-Swatch History",
    )));
    swatch_title.add_css_class("nyx-nav-title");
    swatch_title.set_halign(gtk4::Align::Start);
    swatch_title.set_hexpand(true);

    let pick_color_btn = gtk4::Button::with_label(tr(loc, "屏幕吸管取色", "Pick Color"));
    pick_color_btn.add_css_class("nyx-action-primary");
    set_pointer(&pick_color_btn);
    swatch_hdr.append(&swatch_title);
    swatch_hdr.append(&pick_color_btn);

    let swatch_flow = gtk4::FlowBox::builder()
        .max_children_per_line(4)
        .min_children_per_line(3)
        .selection_mode(gtk4::SelectionMode::None)
        .column_spacing(6)
        .row_spacing(6)
        .hexpand(true)
        .build();

    let last_capture_dir: Rc<RefCell<std::path::PathBuf>> =
        Rc::new(RefCell::new(default_recordings_dir()));

    let cap_status_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    cap_status_row.set_hexpand(true);

    let cap_status_lbl = gtk4::Label::new(Some(tr(
        loc,
        "点击任意历史色块即可复制 HEX 颜色代码至剪贴板。",
        "Click any swatch chip to copy its HEX color code to the clipboard.",
    )));
    cap_status_lbl.add_css_class("nyx-caption");
    cap_status_lbl.set_halign(gtk4::Align::Start);
    cap_status_lbl.set_hexpand(true);
    cap_status_lbl.set_ellipsize(pango::EllipsizeMode::Middle);
    cap_status_lbl.set_max_width_chars(76);

    let open_cap_dir_btn = make_pill_button(tr(loc, "打开目录", "Open Folder"), false);
    open_cap_dir_btn.set_tooltip_text(Some(tr(
        loc,
        "在文件管理器中打开最近的截图或录屏保存目录",
        "Open the screenshot or recording output folder",
    )));
    {
        let dir_ref = Rc::clone(&last_capture_dir);
        let coord_open = coord.clone();
        open_cap_dir_btn.connect_clicked(move |_| {
            let mut target = dir_ref.borrow().clone();
            if !target.exists()
                && let Some(parent) = target.parent()
                && parent.exists()
            {
                target = parent.to_path_buf();
            }
            if !target.exists() {
                target = std::env::var_os("HOME")
                    .map(std::path::PathBuf::from)
                    .unwrap_or_else(|| std::path::PathBuf::from("/"));
            }
            let uri = gtk4::gio::File::for_path(&target).uri();
            if let Err(err) = gtk4::gio::AppInfo::launch_default_for_uri(
                &uri,
                gtk4::gio::AppLaunchContext::NONE,
            ) {
                coord_open.toast(&match loc {
                    UiLocale::ZhCn => format!("无法打开目录：{err}"),
                    UiLocale::EnUs => format!("Failed to open folder: {err}"),
                });
            }
        });
    }

    populate_swatch_flow(&swatch_flow, &initial.color_swatches, &cap_status_lbl, loc);

    swatch_pane.append(&swatch_hdr);
    swatch_pane.append(&swatch_flow);

    ocr_swatch_grid.attach(&ocr_pane, 0, 0, 1, 1);
    ocr_swatch_grid.attach(&swatch_pane, 1, 0, 1, 1);
    cap_body.append(&ocr_swatch_grid);
    cap_status_row.append(&cap_status_lbl);
    cap_status_row.append(&open_cap_dir_btn);
    cap_body.append(&cap_status_row);
    page.append(&cap_card);

    // Wire Screenshots, Recorder, OCR, and Color Picker
    {
        let rt = runtime.clone();
        let annotate_sw = annotate_switch;
        let st_lbl = cap_status_lbl.clone();
        let dir_ref = Rc::clone(&last_capture_dir);
        let coord_c = coord.clone();
        btn_shot_region.connect_clicked(move |_| {
            if rt.read_only_mode {
                return;
            }
            let open_annotation = annotate_sw.is_active();
            let st_done = st_lbl.clone();
            let dir_done = Rc::clone(&dir_ref);
            let coord_done = coord_c.clone();
            rt.spawn_on_main(
                async move { capture_region_screenshot(None, open_annotation).await },
                move |res| match res {
                    Ok(out) => {
                        if let Some(parent) = out.saved_path.parent() {
                            *dir_done.borrow_mut() = parent.to_path_buf();
                        }
                        st_done.set_text(&out.saved_path.display().to_string());
                    }
                    Err(CaptureError::Cancelled) => {
                        st_done.set_text(tr(loc, "区域截图已取消。", "Region capture cancelled."));
                    }
                    Err(err) => {
                        let msg = match loc {
                            UiLocale::ZhCn => {
                                "区域截图未完成，请确认 selandia-capture 与 Wayland 合成器运行正常。"
                                    .to_string()
                            }
                            UiLocale::EnUs => format!("Region capture failed: {err}"),
                        };
                        st_done.set_text(&msg);
                        coord_done.toast(&msg);
                    }
                },
            );
        });
    }
    for (btn, target) in [
        (&btn_shot_win, ScreenshotTarget::FocusedWindow),
        (&btn_shot_screen, ScreenshotTarget::FocusedScreen),
    ] {
        let rt = runtime.clone();
        let st_lbl = cap_status_lbl.clone();
        btn.connect_clicked(move |_| {
            if rt.read_only_mode {
                return;
            }
            let Some(client) = rt.niri.clone() else {
                return;
            };
            let st_done = st_lbl.clone();
            rt.spawn_on_main(
                async move { trigger_niri_screenshot(&client, target, false, None).await },
                move |res| {
                    if res.is_ok() {
                        st_done.set_text(tr(loc, "已执行合成器原生截图。", "Screenshot captured."));
                    }
                },
            );
        });
    }

    // Recorder config controls
    {
        let cfg = Rc::clone(&rec_cfg);
        rec_target_dd.connect_selected_notify(move |dd| {
            cfg.borrow_mut().target = match dd.selected() {
                1 => RecordTarget::FocusedWindow,
                2 => RecordTarget::Portal,
                _ => RecordTarget::Screen,
            };
        });
    }
    for (fps, btn) in fps_btns.borrow().iter() {
        let target_fps = *fps;
        let cfg = Rc::clone(&rec_cfg);
        let all_f = Rc::clone(&fps_btns);
        btn.connect_clicked(move |_| {
            cfg.borrow_mut().fps = target_fps;
            for (f, b) in all_f.borrow().iter() {
                set_pill_active(b, *f == target_fps);
            }
        });
    }
    {
        let cfg = Rc::clone(&rec_cfg);
        rec_codec_dd.connect_selected_notify(move |dd| {
            cfg.borrow_mut().codec = match dd.selected() {
                1 => RecordCodec::Av1,
                2 => RecordCodec::Hevc,
                3 => RecordCodec::H264,
                _ => RecordCodec::Auto,
            };
        });
    }
    {
        let cfg = Rc::clone(&rec_cfg);
        rec_desk_sw.connect_state_set(move |_, a| {
            cfg.borrow_mut().include_desktop_audio = a;
            glib::Propagation::Proceed
        });
    }
    {
        let cfg = Rc::clone(&rec_cfg);
        rec_mic_sw.connect_state_set(move |_, a| {
            cfg.borrow_mut().include_microphone = a;
            glib::Propagation::Proceed
        });
    }
    {
        let rt = runtime.clone();
        let cfg = Rc::clone(&rec_cfg);
        let btn_c = rec_toggle_btn.clone();
        let badge_c = rec_badge;
        let opts_c = rec_opts;
        let st_lbl = cap_status_lbl.clone();
        let coord_c = coord.clone();
        let dir_rec = Rc::clone(&last_capture_dir);

        rec_toggle_btn.connect_clicked(move |_| {
            if rt.read_only_mode {
                return;
            }
            btn_c.set_sensitive(false);
            let rec_arc = Arc::clone(&rt.screen_recorder);
            let snap_cfg = cfg.borrow().clone();
            let btn_done = btn_c.clone();
            let badge_done = badge_c.clone();
            let opts_done = opts_c.clone();
            let st_done = st_lbl.clone();
            let coord_done = coord_c.clone();
            let dir_done = Rc::clone(&dir_rec);
            let rt_ipc = rt.clone();

            rt.spawn_on_main(
                async move {
                    let mut guard = rec_arc.lock().await;
                    if guard.status().active {
                        guard.stop().await.map(Err).map_err(|e| e.to_string())
                    } else {
                        guard.start(&snap_cfg).map(Ok).map_err(|e| e.to_string())
                    }
                },
                move |res| {
                    btn_done.set_sensitive(true);
                    match res {
                        Ok(Ok(status)) => {
                            btn_done.remove_css_class("nyx-action-primary");
                            btn_done.add_css_class("nyx-action-danger");
                            btn_done.set_label(tr(loc, "停止并保存录屏", "Stop Recording"));
                            set_badge_state(&badge_done, BadgeKind::Err, "● REC");
                            opts_done.set_sensitive(false);
                            st_done.set_text(&match loc {
                                UiLocale::ZhCn => format!("硬件录屏已开始 · {} FPS", status.fps),
                                UiLocale::EnUs => format!("Recording started · {} FPS", status.fps),
                            });
                            st_done.set_tooltip_text(None);
                            rt_ipc.send_daemon_ipc(DaemonRequest::ScreenRecordToggle);
                        }
                        Ok(Err(Some(done))) => {
                            btn_done.remove_css_class("nyx-action-danger");
                            btn_done.add_css_class("nyx-action-primary");
                            btn_done.set_label(tr(loc, "开始硬件录屏", "Start Recording"));
                            set_badge_state(
                                &badge_done,
                                BadgeKind::Ok,
                                tr(loc, "录屏已保存", "Recording Saved"),
                            );
                            opts_done.set_sensitive(true);
                            if let Some(parent) = done.output_path.parent() {
                                *dir_done.borrow_mut() = parent.to_path_buf();
                            }
                            let full_path = done.output_path.display().to_string();
                            st_done.set_text(&full_path);
                            st_done.set_tooltip_text(Some(&full_path));
                            coord_done.toast(tr(loc, "录屏文件已保存。", "Screen recording saved."));
                            rt_ipc.send_daemon_ipc(DaemonRequest::ScreenRecordToggle);
                        }
                        Ok(Err(None)) => {
                            btn_done.remove_css_class("nyx-action-danger");
                            btn_done.add_css_class("nyx-action-primary");
                            btn_done.set_label(tr(loc, "开始硬件录屏", "Start Recording"));
                            opts_done.set_sensitive(true);
                            set_badge_state(
                                &badge_done,
                                BadgeKind::Ok,
                                tr(loc, "VA-API 录屏就绪", "VA-API Recorder Ready"),
                            );
                        }
                        Err(err) => {
                            btn_done.remove_css_class("nyx-action-danger");
                            btn_done.add_css_class("nyx-action-primary");
                            opts_done.set_sensitive(true);
                            let msg = match loc {
                                UiLocale::ZhCn => format!("录屏操作失败：{err}"),
                                UiLocale::EnUs => format!("Screen recorder failed: {err}"),
                            };
                            st_done.set_text(&msg);
                            st_done.set_tooltip_text(Some(&msg));
                            coord_done.toast(&msg);
                        }
                    }
                },
            );
        });
    }

    // Wire Offline Screen OCR + Copy Text
    {
        let buf = ocr_view.buffer();
        let st_lbl = cap_status_lbl.clone();
        let coord_c = coord.clone();
        copy_ocr_btn.connect_clicked(move |_| {
            let text = buf.text(&buf.start_iter(), &buf.end_iter(), false);
            if text.trim().is_empty() {
                coord_c.toast(tr(loc, "当前没有可复制的识别文本。", "No OCR text to copy."));
                return;
            }
            if let Some(display) = gdk4::Display::default() {
                display.clipboard().set_text(&text);
            }
            let msg = tr(loc, "已复制识字文本至剪贴板。", "Copied OCR text to clipboard.");
            st_lbl.set_text(msg);
            coord_c.toast(msg);
        });
    }
    {
        let rt = runtime.clone();
        let buf = ocr_view.buffer();
        let st_lbl = cap_status_lbl.clone();
        let coord_c = coord.clone();
        run_ocr_btn.connect_clicked(move |btn| {
            if rt.read_only_mode {
                return;
            }
            btn.set_sensitive(false);
            let ocr_lang = if has_chi_sim { "chi_sim+eng" } else { "eng" };
            let buf_done = buf.clone();
            let st_done = st_lbl.clone();
            let btn_done = btn.clone();
            let coord_done = coord_c.clone();
            rt.spawn_on_main(
                async move { run_screen_ocr(Some(ocr_lang), true).await.map_err(|e| e.to_string()) },
                move |res| {
                    btn_done.set_sensitive(true);
                    match res {
                        Ok(out) => {
                            buf_done.set_text(&out.text);
                            let msg = tr(
                                loc,
                                "识字完成，文本已自动复制至剪贴板。",
                                "OCR complete; recognized text copied to clipboard.",
                            );
                            st_done.set_text(msg);
                            coord_done.toast(msg);
                        }
                        Err(err) => {
                            let msg = match loc {
                                UiLocale::ZhCn => format!("屏幕识字未完成：{err}"),
                                UiLocale::EnUs => format!("Screen OCR failed: {err}"),
                            };
                            st_done.set_text(&msg);
                            st_done.set_tooltip_text(Some(&msg));
                            coord_done.toast(&msg);
                        }
                    }
                },
            );
        });
    }

    // Wire Screen Color Picker
    {
        let rt = runtime.clone();
        let flow_c = swatch_flow;
        let st_lbl = cap_status_lbl;
        let coord_c = coord.clone();
        pick_color_btn.connect_clicked(move |btn| {
            if rt.read_only_mode {
                return;
            }
            let Some(client) = rt.niri.clone() else {
                let msg = tr(
                    loc,
                    "未连接到 Niri 合成器，无法取色。",
                    "Niri compositor IPC unavailable for color picking.",
                );
                st_lbl.set_text(msg);
                coord_c.toast(msg);
                return;
            };
            btn.set_sensitive(false);
            let flow_done = flow_c.clone();
            let st_done = st_lbl.clone();
            let btn_done = btn.clone();
            let coord_done = coord_c.clone();
            rt.spawn_on_main(
                async move {
                    let (r, g, b) = client
                        .pick_color()
                        .await
                        .map_err(|e| e.to_string())?
                        .ok_or_else(|| "color pick cancelled".to_string())?;
                    let json_path = default_color_swatches_json_path();
                    let picked = {
                        let store = StateStore::open_wal(default_state_db_path())
                            .map_err(|e| e.to_string())?;
                        record_picked_color_swatch(&store, Some(&json_path), r, g, b, 255)
                            .map_err(|e| e.to_string())?
                    };
                    let list = load_swatches_json(&json_path);
                    Ok::<_, String>((picked, list))
                },
                move |res| {
                    btn_done.set_sensitive(true);
                    match res {
                        Ok((picked, list)) => {
                            if let Some(display) = gdk4::Display::default() {
                                display.clipboard().set_text(&picked.info.hex);
                            }
                            populate_swatch_flow(&flow_done, &list, &st_done, loc);
                            st_done.set_text(&picked.info.hex);
                            st_done.set_tooltip_text(Some(&picked.info.hex));
                            coord_done.toast(&match loc {
                                UiLocale::ZhCn => format!("已取色并复制：{}", picked.info.hex),
                                UiLocale::EnUs => format!("Picked & copied {}", picked.info.hex),
                            });
                        }
                        Err(err) => {
                            let msg = match loc {
                                UiLocale::ZhCn => format!("屏幕取色失败：{err}"),
                                UiLocale::EnUs => format!("Color pick failed: {err}"),
                            };
                            st_done.set_text(&msg);
                            coord_done.toast(&msg);
                        }
                    }
                },
            );
        });
    }

    // Audio Snapshot UI Populator
    let apply_snapshot_to_ui: Rc<dyn Fn(&AudioSnapshot)> = {
        let rt = runtime.clone();
        let guard_fb = Rc::clone(&suppress_feedback);
        let mixer_cache = Rc::clone(&stream_mixer_cache);
        let hero_badge = hero_badge.clone();
        let mute_btn = mute_btn.clone();
        let vol_adj = vol_adj.clone();
        let vol_scale_ref = vol_scale.clone();
        let vol_readout = vol_readout.clone();
        let mic_mute_btn = mic_mute_btn.clone();
        let mic_adj = mic_adj.clone();
        let mic_scale_ref = mic_scale.clone();
        let mic_readout = mic_readout.clone();
        let clock_badge = clock_badge;
        let stream_count_badge = stream_count_badge;
        let sinks_list_box = sinks_list_box;
        let sources_list_box = sources_list_box;
        let streams_list_box = streams_list_box;

        Rc::new(move |snap: &AudioSnapshot| {
            guard_fb.set(true);

            if let Some(sink) = snap.active_sink() {
                hero_badge.set_text(&format!(
                    "PipeWire · libpulse {pa_ver} · {}%",
                    sink.volume_percent
                ));
                mute_btn.set_label(if sink.muted {
                    tr(loc, "已静音", "Muted")
                } else {
                    tr(loc, "主音量", "Master Volume")
                });
                let displayed_vol = if !vol_scale_ref.state_flags().contains(gtk4::StateFlags::ACTIVE) {
                    vol_adj.set_value(f64::from(sink.volume_percent));
                    vol_readout.set_text(&format!("{}%", sink.volume_percent));
                    sink.volume_percent
                } else {
                    clamp_volume_percent(vol_adj.value())
                };
                apply_mute_and_overamp_visuals(
                    &mute_btn,
                    &vol_scale_ref,
                    &vol_readout,
                    displayed_vol,
                    sink.muted,
                    true,
                );
            }

            if let Some(src) = snap.active_source() {
                mic_mute_btn.set_label(if src.muted {
                    tr(loc, "麦克风已静音", "Mic Muted")
                } else {
                    tr(loc, "麦克风增益", "Mic Gain")
                });
                let displayed_mic = if !mic_scale_ref.state_flags().contains(gtk4::StateFlags::ACTIVE) {
                    mic_adj.set_value(f64::from(src.volume_percent));
                    mic_readout.set_text(&format!("{}%", src.volume_percent));
                    src.volume_percent
                } else {
                    clamp_volume_percent(mic_adj.value())
                };
                apply_mute_and_overamp_visuals(
                    &mic_mute_btn,
                    &mic_scale_ref,
                    &mic_readout,
                    displayed_mic,
                    src.muted,
                    false,
                );
            }

            let q = snap.clock.force_quantum.or(snap.clock.quantum).unwrap_or(1024);
            let r = snap.clock.rate.unwrap_or(48_000);
            clock_badge.set_text(&format!("{q} · {r}Hz"));
            stream_count_badge.set_text(&format_stream_count(snap.sink_inputs.len(), loc));

            rebuild_sink_cards(&sinks_list_box, &snap.sinks, &rt, loc);
            rebuild_source_cards(&sources_list_box, &snap.sources, &rt, loc);
            sync_stream_mixer_in_place(
                &streams_list_box,
                &mut mixer_cache.borrow_mut(),
                &snap.sink_inputs,
                &snap.sinks,
                &rt,
                &guard_fb,
                loc,
            );

            guard_fb.set(false);
        })
    };

    apply_snapshot_to_ui(&initial.audio_snapshot);

    // Wire Master Overamp, Volume, Mute, Mic Volume, Mic Mute, and Refresh
    {
        let rt = runtime.clone();
        let adj = vol_adj;
        let mixer_cache = Rc::clone(&stream_mixer_cache);
        overamp_switch.connect_state_set(move |_, enabled| {
            if rt.read_only_mode {
                return glib::Propagation::Stop;
            }
            rt.audio.set_overamp_enabled(enabled);
            let max_v = if enabled { 150.0 } else { 100.0 };
            if adj.value() > max_v {
                adj.set_value(max_v);
            }
            adj.set_upper(max_v);
            for w in mixer_cache.borrow().rows.values() {
                if w.adj.value() > max_v {
                    w.adj.set_value(max_v);
                }
                w.adj.set_upper(max_v);
            }
            glib::Propagation::Proceed
        });
    }
    {
        let rt = runtime.clone();
        let fb = Rc::clone(&suppress_feedback);
        let ro = vol_readout;
        let vol_seq = Rc::new(Cell::new(0_u64));
        vol_scale.connect_value_changed(move |sc| {
            let pct = sc.value().round().clamp(0.0, 150.0) as u16;
            ro.set_text(&format!("{pct}%"));
            if pct > 100 {
                ro.add_css_class("nyx-badge-warn");
            } else {
                ro.remove_css_class("nyx-badge-warn");
            }
            if fb.get() || rt.read_only_mode {
                return;
            }
            let seq = vol_seq.get().wrapping_add(1);
            vol_seq.set(seq);
            let seq_check = Rc::clone(&vol_seq);
            let rt_c = rt.clone();
            glib::timeout_add_local_once(Duration::from_millis(150), move || {
                if seq_check.get() == seq {
                    let audio_c = rt_c.audio.clone();
                    rt_c.tokio_rt.spawn(async move {
                        let _ = audio_c.set_sink_volume(None, pct).await;
                    });
                }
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
        let mic_seq = Rc::new(Cell::new(0_u64));
        mic_scale.connect_value_changed(move |sc| {
            let pct = sc.value().round().clamp(0.0, 120.0) as u16;
            ro.set_text(&format!("{pct}%"));
            if fb.get() || rt.read_only_mode {
                return;
            }
            let seq = mic_seq.get().wrapping_add(1);
            mic_seq.set(seq);
            let seq_check = Rc::clone(&mic_seq);
            let rt_c = rt.clone();
            glib::timeout_add_local_once(Duration::from_millis(150), move || {
                if seq_check.get() == seq {
                    let audio_c = rt_c.audio.clone();
                    rt_c.tokio_rt.spawn(async move {
                        let _ = audio_c.set_source_volume(None, pct).await;
                    });
                }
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

    if !runtime.read_only_mode {
        let (mut rx, sub_handle) = {
            let _guard = runtime.tokio_rt.enter();
            runtime.audio.subscribe()
        };
        let sub_slot = Rc::new(RefCell::new(Some(sub_handle)));
        let sub_for_destroy = Rc::clone(&sub_slot);
        scroller.connect_destroy(move |_| {
            if let Some(h) = sub_for_destroy.borrow_mut().take() {
                h.abort();
            }
        });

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
        let sub_keep = Rc::clone(&sub_slot);
        glib::MainContext::default().spawn_local(async move {
            let _keep_sub_alive = sub_keep;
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

fn format_stream_count(count: usize, locale: UiLocale) -> String {
    match locale {
        UiLocale::ZhCn => format!("{count} 个活动音频流"),
        UiLocale::EnUs => format!("{count} Active Streams"),
    }
}

fn format_quantum_choice_label(q_opt: Option<u32>, rate_hz: u32, locale: UiLocale) -> String {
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

fn populate_swatch_flow(
    flow: &gtk4::FlowBox,
    swatches: &[PickedColorSwatch],
    status_lbl: &gtk4::Label,
    locale: UiLocale,
) {
    while let Some(c) = flow.first_child() {
        flow.remove(&c);
    }

    if swatches.is_empty() {
        let empty = gtk4::Label::new(Some(tr(
            locale,
            "尚无取色记录",
            "No colors picked yet",
        )));
        empty.add_css_class("nyx-caption");
        flow.insert(&empty, -1);
        return;
    }

    for swatch in swatches.iter().take(24) {
        let hex = swatch.info.hex.clone();
        let btn = gtk4::Button::new();
        btn.add_css_class("nyx-swatch-chip");
        set_pointer(&btn);

        let chip_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        let preview = gtk4::DrawingArea::builder()
            .content_width(16)
            .content_height(16)
            .valign(gtk4::Align::Center)
            .build();
        let parsed = gdk4::RGBA::parse(&hex).ok();
        preview.set_draw_func(move |_, cr, w, h| {
            if let Some(rgba) = parsed {
                cr.set_source_rgba(
                    f64::from(rgba.red()),
                    f64::from(rgba.green()),
                    f64::from(rgba.blue()),
                    f64::from(rgba.alpha()),
                );
            } else {
                cr.set_source_rgb(0.4, 0.4, 0.4);
            }
            cr.rectangle(0.0, 0.0, f64::from(w), f64::from(h));
            let _ = cr.fill();
        });
        let hex_lbl = gtk4::Label::new(Some(&hex));
        hex_lbl.add_css_class("nyx-tabular");
        chip_box.append(&preview);
        chip_box.append(&hex_lbl);
        btn.set_child(Some(&chip_box));

        let hex_c = hex.clone();
        let st_c = status_lbl.clone();
        btn.connect_clicked(move |_| {
            if let Some(display) = gdk4::Display::default() {
                display.clipboard().set_text(&hex_c);
            }
            let msg = match locale {
                UiLocale::ZhCn => format!("已复制颜色代码 {hex_c}"),
                UiLocale::EnUs => format!("Copied color {hex_c}"),
            };
            st_c.set_text(&msg);
            st_c.set_tooltip_text(Some(&msg));
        });
        flow.insert(&btn, -1);
    }
}

fn rebuild_sink_cards(
    container: &gtk4::Box,
    sinks: &[SinkInfo],
    rt: &StudioRuntime,
    locale: UiLocale,
) {
    clear_box_children(container);
    if sinks.is_empty() {
        let empty = gtk4::Label::new(Some(tr(
            locale,
            "当前未检测到 PipeWire 输出设备。",
            "No active PipeWire output devices detected.",
        )));
        empty.add_css_class("nyx-caption");
        empty.set_halign(gtk4::Align::Start);
        container.append(&empty);
        return;
    }

    for (idx, sink) in sinks.iter().enumerate() {
        let btn = gtk4::Button::new();
        btn.add_css_class("nyx-subcard");
        if sink.is_default {
            btn.add_css_class("selected");
        }
        set_pointer(&btn);

        let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
        let icon = safe_icon(sink.icon_name.as_deref(), "audio-speakers-symbolic");

        let disp_name = localize_audio_device_name(&sink.description, false, idx, locale);
        let title = gtk4::Label::new(Some(&disp_name));
        title.add_css_class("nyx-nav-title");
        title.set_halign(gtk4::Align::Start);
        title.set_hexpand(true);
        configure_ellipsize(&title, 48);

        let badge_txt = if sink.is_default {
            match locale {
                UiLocale::ZhCn => format!("默认输出 · {}%", sink.volume_percent),
                UiLocale::EnUs => format!("Default · {}%", sink.volume_percent),
            }
        } else {
            format!("{}%", sink.volume_percent)
        };
        let badge = gtk4::Label::new(Some(&badge_txt));
        badge.add_css_class("nyx-badge");
        if sink.is_default {
            badge.add_css_class("nyx-badge-accent");
        }

        row.append(&icon);
        row.append(&title);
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

fn rebuild_source_cards(
    container: &gtk4::Box,
    sources: &[SourceInfo],
    rt: &StudioRuntime,
    locale: UiLocale,
) {
    clear_box_children(container);
    let phys_sources: Vec<&SourceInfo> = sources.iter().filter(|s| !s.is_monitor).collect();
    let list_to_show: Vec<&SourceInfo> = if phys_sources.is_empty() {
        sources.iter().collect()
    } else {
        phys_sources
    };
    if list_to_show.is_empty() {
        let empty = gtk4::Label::new(Some(tr(
            locale,
            "未检测到可用麦克风或音频输入设备。",
            "No microphone or audio input devices detected.",
        )));
        empty.add_css_class("nyx-caption");
        empty.set_halign(gtk4::Align::Start);
        container.append(&empty);
        return;
    }

    for (idx, src) in list_to_show.into_iter().enumerate() {
        let btn = gtk4::Button::new();
        btn.add_css_class("nyx-subcard");
        if src.is_default {
            btn.add_css_class("selected");
        }
        set_pointer(&btn);

        let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
        let icon = gtk4::Image::from_icon_name("audio-input-microphone-symbolic");

        let disp_name = localize_audio_device_name(&src.description, true, idx, locale);
        let title = gtk4::Label::new(Some(&disp_name));
        title.add_css_class("nyx-nav-title");
        title.set_halign(gtk4::Align::Start);
        title.set_hexpand(true);
        configure_ellipsize(&title, 48);

        let badge = gtk4::Label::new(Some(if src.is_default {
            tr(locale, "默认麦克风", "Default Mic")
        } else {
            tr(locale, "输入源", "Input")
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
                w.mute_btn.set_label(if stream.muted {
                    tr(locale, "已静音", "Muted")
                } else {
                    tr(locale, "发声中", "Playing")
                });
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
        let empty_card = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
        empty_card.add_css_class("nyx-subcard");
        let icon = gtk4::Image::from_icon_name("multimedia-volume-control-symbolic");
        let lbl = gtk4::Label::new(Some(tr(
            locale,
            "当前没有正在播放声音的应用程序。当应用发声时，此处将显示独立音量滑杆与声卡切换菜单。",
            "No applications are currently playing audio. Active playback streams appear here automatically.",
        )));
        lbl.add_css_class("nyx-caption");
        lbl.set_wrap(true);
        lbl.set_xalign(0.0);
        lbl.set_hexpand(true);
        empty_card.append(&icon);
        empty_card.append(&lbl);
        container.append(&empty_card);
        return;
    }

    let sink_labels: Vec<String> = sinks
        .iter()
        .enumerate()
        .map(|(i, s)| localize_audio_device_name(&s.description, false, i, locale))
        .collect();
    let sink_refs: Vec<&str> = sink_labels.iter().map(String::as_str).collect();

    for stream in streams {
        let row_card = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
        row_card.add_css_class("nyx-subcard");

        let top = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
        let icon = safe_icon(stream.icon_name.as_deref(), "audio-speakers-symbolic");

        let app_txt = localize_audio_stream_name(
            &stream.app_name,
            stream.media_name.as_deref(),
            stream.pid,
            locale,
        );
        let app_lbl = gtk4::Label::new(Some(&app_txt));
        app_lbl.add_css_class("nyx-nav-title");
        app_lbl.set_halign(gtk4::Align::Start);
        app_lbl.set_hexpand(true);
        configure_ellipsize(&app_lbl, 44);

        top.append(&icon);
        top.append(&app_lbl);
        if let Some(pid) = stream.pid.filter(|&p| p > 0) {
            let pid_badge = gtk4::Label::new(Some(&format!("PID {pid}")));
            pid_badge.add_css_class("nyx-badge");
            top.append(&pid_badge);
        }

        let controls = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
        let s_mute = gtk4::ToggleButton::with_label(if stream.muted {
            tr(locale, "已静音", "Muted")
        } else {
            tr(locale, "发声中", "Playing")
        });
        s_mute.add_css_class("nyx-pill-btn");
        s_mute.set_active(stream.muted);
        set_pointer(&s_mute);

        let max_ceil = f64::from(rt.audio.max_volume_percent().max(stream.volume_percent));
        let s_adj =
            gtk4::Adjustment::new(f64::from(stream.volume_percent), 0.0, max_ceil, 1.0, 5.0, 0.0);
        let s_scale = gtk4::Scale::new(gtk4::Orientation::Horizontal, Some(&s_adj));
        s_scale.add_css_class("nyx-tactile-slider");
        s_scale.set_draw_value(false);
        s_scale.set_hexpand(true);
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
        s_val.add_css_class("nyx-metric-sm");
        s_val.set_width_chars(5);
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
                tb.set_label(if muted {
                    tr(locale, "已静音", "Muted")
                } else {
                    tr(locale, "发声中", "Playing")
                });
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
                    let _ = audio_c.set_sink_input_mute(stream_idx, muted).await;
                });
            });
        }

        controls.append(&s_mute);
        controls.append(&s_scale);
        controls.append(&s_val);

        let route_dd_opt = if !sink_refs.is_empty() {
            let route_dd = gtk4::DropDown::from_strings(&sink_refs);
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
            set_pointer(&route_dd);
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
                        let _ = audio_c.move_sink_input_to_sink(stream_idx, &target_sink).await;
                    });
                }
            });
            controls.append(&route_dd);
            Some(route_dd)
        } else {
            None
        };

        row_card.append(&top);
        row_card.append(&controls);
        container.append(&row_card);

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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct AudioControlVisualState {
    muted: bool,
    overamp: bool,
    scale_opacity_pct: u8,
}

impl AudioControlVisualState {
    fn from_level(volume_percent: u16, muted: bool, track_overamp: bool) -> Self {
        Self {
            muted,
            overamp: track_overamp && volume_percent > 100,
            scale_opacity_pct: if muted { 45 } else { 100 },
        }
    }

    fn scale_opacity(self) -> f64 {
        f64::from(self.scale_opacity_pct) / 100.0
    }
}

fn apply_mute_and_overamp_visuals(
    mute_widget: &impl IsA<gtk4::Widget>,
    scale: &gtk4::Scale,
    readout: &gtk4::Label,
    volume_percent: u16,
    muted: bool,
    track_overamp: bool,
) {
    let st = AudioControlVisualState::from_level(volume_percent, muted, track_overamp);
    scale.set_opacity(st.scale_opacity());
    if st.muted {
        mute_widget.add_css_class("active");
        readout.add_css_class("dim");
    } else {
        mute_widget.remove_css_class("active");
        readout.remove_css_class("dim");
    }
    if st.overamp {
        readout.add_css_class("nyx-badge-warn");
    } else {
        readout.remove_css_class("nyx-badge-warn");
    }
}

fn format_capture_engine_badge(
    native_available: bool,
    locale: UiLocale,
) -> (BadgeKind, &'static str, &'static str) {
    if native_available {
        (
            BadgeKind::Ok,
            tr(locale, "selandia-capture 就绪", "selandia-capture Ready"),
            tr(
                locale,
                "原生 selandia-capture 引擎负责区域截图、即时标注与离线 OCR 识字。",
                "Native selandia-capture engine powers region screenshots, inline annotation, and offline OCR.",
            ),
        )
    } else {
        (
            BadgeKind::Neutral,
            tr(locale, "合成器截图模式", "Compositor Capture Mode"),
            tr(
                locale,
                "当前使用 Niri 合成器原生截图与系统兼容后端。",
                "Using native Niri compositor screenshots and system fallback tools.",
            ),
        )
    }
}

fn format_ocr_engine_badge(
    native_capture: bool,
    has_tesseract: bool,
    has_chi_sim: bool,
    locale: UiLocale,
) -> (BadgeKind, &'static str) {
    match (native_capture, has_tesseract, has_chi_sim) {
        (true, _, true) => (
            BadgeKind::Ok,
            tr(locale, "原生中英双语就绪", "Native ZH+EN Ready"),
        ),
        (true, true, false) => (
            BadgeKind::Ok,
            tr(locale, "原生英文识字就绪", "Native EN Ready"),
        ),
        (true, false, false) => (
            BadgeKind::Ok,
            tr(
                locale,
                "selandia-capture OCR 就绪",
                "selandia-capture OCR Ready",
            ),
        ),
        (false, _, true) => (
            BadgeKind::Ok,
            tr(locale, "中英双语包已就绪", "Chinese + English Ready"),
        ),
        (false, true, false) => (
            BadgeKind::Accent,
            tr(locale, "英文识别包已就绪", "English Pack Ready"),
        ),
        (false, false, false) => (
            BadgeKind::Warn,
            tr(locale, "未安装 OCR 语言包", "OCR Language Pack Missing"),
        ),
    }
}

fn clamp_volume_percent(raw: f64) -> u16 {
    if !raw.is_finite() {
        return 0;
    }
    raw.round().clamp(0.0, 150.0) as u16
}

fn format_audio_guard_badge(st: &AudioGuardStatus, loc: UiLocale) -> (BadgeKind, &'static str) {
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
    fn audio_formatting_and_volume_clamp_work_in_both_locales() {
        assert_eq!(format_stream_count(0, UiLocale::ZhCn), "0 个活动音频流");
        assert_eq!(format_stream_count(3, UiLocale::EnUs), "3 Active Streams");

        assert_eq!(format_quantum_choice_label(None, 48000, UiLocale::ZhCn), "自动适应");
        assert_eq!(format_quantum_choice_label(None, 48000, UiLocale::EnUs), "Automatic");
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

        assert_eq!(clamp_volume_percent(-12.0), 0);
        assert_eq!(clamp_volume_percent(99.6), 100);
        assert_eq!(clamp_volume_percent(210.0), 150);
        assert_eq!(clamp_volume_percent(f64::NAN), 0);
    }

    #[test]
    fn audio_mute_dimming_and_overamp_threshold_work_accurately() {
        let normal = AudioControlVisualState::from_level(100, false, true);
        assert!(!normal.muted);
        assert!(!normal.overamp);
        assert!((normal.scale_opacity() - 1.0).abs() < f64::EPSILON);

        let overamp = AudioControlVisualState::from_level(101, false, true);
        assert!(!overamp.muted);
        assert!(overamp.overamp);
        assert!((overamp.scale_opacity() - 1.0).abs() < f64::EPSILON);

        let muted_overamp = AudioControlVisualState::from_level(125, true, true);
        assert!(muted_overamp.muted);
        assert!(muted_overamp.overamp);
        assert!((muted_overamp.scale_opacity() - 0.45).abs() < f64::EPSILON);

        let mic_untracked = AudioControlVisualState::from_level(120, true, false);
        assert!(mic_untracked.muted);
        assert!(!mic_untracked.overamp);
        assert!((mic_untracked.scale_opacity() - 0.45).abs() < f64::EPSILON);
    }

    #[test]
    fn selandia_capture_and_ocr_badges_obey_single_language_copy_without_legacy_warnings() {
        for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
            let d_loc = match loc {
                UiLocale::ZhCn => selandia_design::UiLocale::ZhCn,
                UiLocale::EnUs => selandia_design::UiLocale::EnUs,
            };
            for avail in [true, false] {
                let (kind, text, tip) = format_capture_engine_badge(avail, loc);
                assert_eq!(kind, if avail { BadgeKind::Ok } else { BadgeKind::Neutral });
                assert_eq!(selandia_design::validate_single_language_copy(d_loc, text), Ok(()));
                assert_eq!(selandia_design::validate_single_language_copy(d_loc, tip), Ok(()));
                for removed in ["grim", "slurp", "satty"] {
                    assert!(!text.contains(removed) && !tip.contains(removed));
                }
            }
            for (native, tess, chi) in [
                (true, true, true),
                (true, true, false),
                (true, false, false),
                (false, true, true),
                (false, true, false),
                (false, false, false),
            ] {
                let (_kind, txt) = format_ocr_engine_badge(native, tess, chi, loc);
                assert_eq!(selandia_design::validate_single_language_copy(d_loc, txt), Ok(()));
            }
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
                        vec![selandia_sys::UsbAudioSinkGuardInfo {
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
                assert_eq!(selandia_design::validate_single_language_copy(d_loc, txt), Ok(()));
            }
        }
    }
}
