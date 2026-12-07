//! Domain 4 — Audio & Screen Capture (`StudioTab::AudioCapture`):
//! - PipeWire Output/Input devices, `150%` Overamp, Low-Latency Clock Quantum, Per-App Stream Mixer
//! - Capture & OCR Center:
//!   - Region/Window/Screen Screenshot + `satty` annotation
//!   - Hardware Screen Recorder (`gpu-screen-recorder` VA-API start/stop, FPS, codec, desktop/mic audio)
//!   - Offline Screen OCR (`tesseract` `chi_sim+eng` / `eng`)
//!   - 24-Color Picked Swatch History (`pick_screen_color_and_store` + 1-click `#RRGGBB` copy)

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;

use gtk4::prelude::*;
use selandia_design::tr;
use selandia_ipc::{DaemonRequest, UiLocale};
use selandia_sys::{
    AudioSnapshot, PickedColorSwatch, RecordCodec, RecordFps, RecordTarget, ScreenRecorderConfig,
    ScreenRecorderController, ScreenshotTarget, SinkInfo, SinkInputInfo, SourceInfo, StateStore,
    capture_region_screenshot, default_color_swatches_json_path, default_recordings_dir,
    default_state_db_path, load_swatches_json, pulse_library_version, record_picked_color_swatch,
    run_screen_ocr, trigger_niri_screenshot,
};

use crate::domains::{
    DomainCoordinator, build_domain_hero, build_section_card, clear_box_children,
    configure_ellipsize, create_domain_scroller, make_pill_button, safe_icon, set_pill_active,
    set_pointer,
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

    let quantum_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let q_lbl = gtk4::Label::new(Some(tr(loc, "PipeWire 采样缓冲帧：", "Clock Quantum:")));
    q_lbl.add_css_class("nyx-caption");
    quantum_row.append(&q_lbl);

    let quantum_choices: [(Option<u32>, &str, &str); 4] = [
        (None, "自动适应", "Automatic"),
        (Some(256), "256 (5.3ms 超低延迟)", "256 (5.3ms Ultra-Low)"),
        (Some(512), "512 (10.7ms 均衡)", "512 (10.7ms Balanced)"),
        (Some(1024), "1024 (21.3ms 节能)", "1024 (21.3ms Power-Save)"),
    ];
    let quantum_btns: Vec<(Option<u32>, gtk4::Button)> = quantum_choices
        .iter()
        .map(|(q_opt, zh_t, en_t)| {
            let b = make_pill_button(
                tr(loc, zh_t, en_t),
                *q_opt == initial.audio_snapshot.clock.force_quantum,
            );
            b.add_css_class("nyx-tabular");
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
                set_pill_active(b, *q == target_q);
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
                        c_badge_done.set_text(&format!("{q} · {r}Hz"));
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
    let (cap_card, cap_actions, cap_body) = build_section_card(
        tr(
            loc,
            "截图、硬件录屏、离线 OCR 与取色盘",
            "Screenshots, Screen Recorder, Offline OCR & Color Swatches",
        ),
        Some(tr(
            loc,
            "调用合成器截图与 satty 标注、gpu-screen-recorder 硬件录屏、tesseract 屏幕识字及 24 色取色历史。",
            "Capture screenshots with satty annotation, record VA-API MP4 video, run offline Tesseract OCR, and pick screen colors.",
        )),
    );
    coord.register_card("capture-center", &scroller, &cap_card);

    let rec_installed = ScreenRecorderController::is_installed();
    let rec_badge = gtk4::Label::new(Some(if rec_installed {
        tr(loc, "VA-API 录屏就绪", "VA-API Recorder Ready")
    } else {
        tr(loc, "录屏待安装", "Recorder Optional")
    }));
    rec_badge.add_css_class("nyx-badge");
    if rec_installed {
        rec_badge.add_css_class("nyx-badge-ok");
    }
    cap_actions.append(&rec_badge);

    // Subsection A: Screenshot + `satty`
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

    let satty_spacer = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
    satty_spacer.set_hexpand(true);
    let satty_lbl = gtk4::Label::new(Some(tr(loc, "截图后打开 satty 标注", "Annotate in satty")));
    satty_lbl.add_css_class("nyx-caption");
    let satty_switch = gtk4::Switch::builder()
        .active(true)
        .valign(gtk4::Align::Center)
        .build();
    set_pointer(&satty_switch);

    shot_box.append(&shot_lbl);
    shot_box.append(&btn_shot_region);
    shot_box.append(&btn_shot_win);
    shot_box.append(&btn_shot_screen);
    shot_box.append(&satty_spacer);
    shot_box.append(&satty_lbl);
    shot_box.append(&satty_switch);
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
    set_pointer(&rec_toggle_btn);
    rec_top.append(&rec_title);
    rec_top.append(&rec_toggle_btn);

    let rec_opts = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let target_labels = [
        tr(loc, "全屏画面", "Full Screen"),
        tr(loc, "当前窗口", "Focused Window"),
        tr(loc, "XDG Portal", "XDG Portal"),
    ];
    let rec_target_dd = gtk4::DropDown::from_strings(&target_labels);
    rec_target_dd.set_selected(0);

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

    let rec_desk_lbl = gtk4::Label::new(Some(tr(loc, "系统内录声", "Desktop Audio")));
    rec_desk_lbl.add_css_class("nyx-caption");
    let rec_desk_sw = gtk4::Switch::builder()
        .active(true)
        .valign(gtk4::Align::Center)
        .build();
    set_pointer(&rec_desk_sw);

    let rec_mic_lbl = gtk4::Label::new(Some(tr(loc, "录制麦克风", "Microphone")));
    rec_mic_lbl.add_css_class("nyx-caption");
    let rec_mic_sw = gtk4::Switch::builder()
        .active(false)
        .valign(gtk4::Align::Center)
        .build();
    set_pointer(&rec_mic_sw);

    rec_opts.append(&rec_target_dd);
    rec_opts.append(&fps_box);
    rec_opts.append(&rec_codec_dd);
    rec_opts.append(&rec_desk_lbl);
    rec_opts.append(&rec_desk_sw);
    rec_opts.append(&rec_mic_lbl);
    rec_opts.append(&rec_mic_sw);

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
    let ocr_title = gtk4::Label::new(Some(tr(
        loc,
        "离线屏幕识字 OCR (tesseract)",
        "Offline Screen OCR (tesseract)",
    )));
    ocr_title.add_css_class("nyx-nav-title");
    ocr_title.set_halign(gtk4::Align::Start);
    ocr_title.set_hexpand(true);

    let has_chi_sim = initial.tesseract_langs.iter().any(|l| l == "chi_sim");
    let ocr_lang_badge = gtk4::Label::new(Some(if has_chi_sim {
        tr(loc, "中英双语包已就绪", "Chinese + English Ready")
    } else {
        tr(loc, "英文识别包已就绪", "English Pack Ready")
    }));
    ocr_lang_badge.add_css_class("nyx-badge");

    let run_ocr_btn = gtk4::Button::with_label(tr(loc, "框选识字", "Capture OCR"));
    run_ocr_btn.add_css_class("nyx-action-primary");
    set_pointer(&run_ocr_btn);

    ocr_hdr.append(&ocr_title);
    ocr_hdr.append(&ocr_lang_badge);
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

    let cap_status_lbl = gtk4::Label::new(Some(tr(
        loc,
        "点击任意历史色块即可复制 HEX 颜色代码至剪贴板。",
        "Click any swatch chip to copy its HEX color code to the clipboard.",
    )));
    cap_status_lbl.add_css_class("nyx-caption");
    cap_status_lbl.set_halign(gtk4::Align::Start);

    populate_swatch_flow(&swatch_flow, &initial.color_swatches, &cap_status_lbl, loc);

    swatch_pane.append(&swatch_hdr);
    swatch_pane.append(&swatch_flow);

    ocr_swatch_grid.attach(&ocr_pane, 0, 0, 1, 1);
    ocr_swatch_grid.attach(&swatch_pane, 1, 0, 1, 1);
    cap_body.append(&ocr_swatch_grid);
    cap_body.append(&cap_status_lbl);
    page.append(&cap_card);

    // Wire Screenshots, Recorder, OCR, and Color Picker
    {
        let rt = runtime.clone();
        let satty_sw = satty_switch;
        let st_lbl = cap_status_lbl.clone();
        btn_shot_region.connect_clicked(move |_| {
            if rt.read_only_mode {
                return;
            }
            let use_satty = satty_sw.is_active();
            let st_done = st_lbl.clone();
            rt.spawn_on_main(
                async move { capture_region_screenshot(None, use_satty).await },
                move |res| match res {
                    Ok(out) => st_done.set_text(&out.saved_path.display().to_string()),
                    Err(_) => st_done.set_text(tr(loc, "区域截图已取消。", "Region capture cancelled.")),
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
        let st_lbl = cap_status_lbl.clone();

        rec_toggle_btn.connect_clicked(move |_| {
            if rt.read_only_mode {
                return;
            }
            let rec_arc = Arc::clone(&rt.screen_recorder);
            let snap_cfg = cfg.borrow().clone();
            let btn_done = btn_c.clone();
            let badge_done = badge_c.clone();
            let st_done = st_lbl.clone();
            let rt_ipc = rt.clone();

            rt.spawn_on_main(
                async move {
                    let mut guard = rec_arc.lock().await;
                    if guard.status().active {
                        guard.stop().await.map(Err)
                    } else {
                        guard.start(&snap_cfg).map(Ok)
                    }
                },
                move |res| match res {
                    Ok(Ok(status)) => {
                        btn_done.set_label(tr(loc, "停止并保存录屏", "Stop Recording"));
                        badge_done.set_text(&match loc {
                            UiLocale::ZhCn => format!("录制中 · {} FPS", status.fps),
                            UiLocale::EnUs => format!("Recording · {} FPS", status.fps),
                        });
                        rt_ipc.send_daemon_ipc(DaemonRequest::ScreenRecordToggle);
                    }
                    Ok(Err(Some(done))) => {
                        btn_done.set_label(tr(loc, "开始硬件录屏", "Start Recording"));
                        badge_done.set_text(tr(loc, "录屏已保存", "Recording Saved"));
                        st_done.set_text(&done.output_path.display().to_string());
                        rt_ipc.send_daemon_ipc(DaemonRequest::ScreenRecordToggle);
                    }
                    _ => {
                        st_done.set_text(tr(
                            loc,
                            "未安装 gpu-screen-recorder，可在软件页面一键安装。",
                            "gpu-screen-recorder is not installed; install it in Packages & Security.",
                        ));
                    }
                },
            );
        });
    }

    // Wire Offline Screen OCR
    {
        let rt = runtime.clone();
        let buf = ocr_view.buffer();
        let st_lbl = cap_status_lbl.clone();
        run_ocr_btn.connect_clicked(move |_| {
            if rt.read_only_mode {
                return;
            }
            let buf_done = buf.clone();
            let st_done = st_lbl.clone();
            rt.spawn_on_main(
                async move { run_screen_ocr(Some("chi_sim+eng"), true).await },
                move |res| match res {
                    Ok(out) => {
                        buf_done.set_text(&out.text);
                        st_done.set_text(tr(
                            loc,
                            "识字完成，文本已自动复制至剪贴板。",
                            "OCR complete; recognized text copied to clipboard.",
                        ));
                    }
                    Err(_) => {
                        st_done.set_text(tr(
                            loc,
                            "屏幕识字已取消或缺少 tesseract 组件。",
                            "Screen OCR cancelled or tesseract not installed.",
                        ));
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
        pick_color_btn.connect_clicked(move |_| {
            if rt.read_only_mode {
                return;
            }
            let Some(client) = rt.niri.clone() else {
                return;
            };
            let flow_done = flow_c.clone();
            let st_done = st_lbl.clone();
            rt.spawn_on_main(
                async move {
                    let (r, g, b) = client.pick_color().await.ok()??;
                    let json_path = default_color_swatches_json_path();
                    let picked = {
                        let store = StateStore::open_wal(default_state_db_path()).ok()?;
                        record_picked_color_swatch(&store, Some(&json_path), r, g, b, 255).ok()?
                    };
                    let list = load_swatches_json(&json_path);
                    Some((picked, list))
                },
                move |res_opt| {
                    if let Some((picked, list)) = res_opt {
                        if let Some(display) = gdk4::Display::default() {
                            display.clipboard().set_text(&picked.info.hex);
                        }
                        populate_swatch_flow(&flow_done, &list, &st_done, loc);
                        st_done.set_text(&picked.info.hex);
                    }
                },
            );
        });
    }

    // Audio Snapshot UI Populator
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
                vol_adj.set_value(f64::from(sink.volume_percent));
                vol_readout.set_text(&format!("{}%", sink.volume_percent));
            }

            if let Some(src) = snap.active_source() {
                mic_mute_btn.set_label(if src.muted {
                    tr(loc, "麦克风已静音", "Mic Muted")
                } else {
                    tr(loc, "麦克风增益", "Mic Gain")
                });
                mic_adj.set_value(f64::from(src.volume_percent));
                mic_readout.set_text(&format!("{}%", src.volume_percent));
            }

            let q = snap.clock.force_quantum.or(snap.clock.quantum).unwrap_or(1024);
            let r = snap.clock.rate.unwrap_or(48_000);
            clock_badge.set_text(&format!("{q} · {r}Hz"));
            stream_count_badge.set_text(&format_stream_count(snap.sink_inputs.len(), loc));

            rebuild_sink_cards(&sinks_list_box, &snap.sinks, &rt, loc);
            rebuild_source_cards(&sources_list_box, &snap.sources, &rt, loc);
            rebuild_stream_mixer(&streams_list_box, &snap.sink_inputs, &snap.sinks, &rt, loc);

            guard_fb.set(false);
        })
    };

    apply_snapshot_to_ui(&initial.audio_snapshot);

    // Wire Master Overamp, Volume, Mute, Mic Volume, Mic Mute, and Refresh
    {
        let rt = runtime.clone();
        let adj = vol_adj;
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

fn format_stream_count(count: usize, locale: UiLocale) -> String {
    match locale {
        UiLocale::ZhCn => format!("{count} 个活动音频流"),
        UiLocale::EnUs => format!("{count} Active Streams"),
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

    let seed_hexes = ["#39C5BB", "#FF4D97", "#7DD3FC", "#CBA6F7", "#F0C674", "#4ADEB2"];
    let display_hexes: Vec<String> = if swatches.is_empty() {
        seed_hexes.into_iter().map(ToOwned::to_owned).collect()
    } else {
        swatches
            .iter()
            .take(24)
            .map(|s| s.info.hex.clone())
            .collect()
    };

    for hex in display_hexes {
        let btn = gtk4::Button::with_label(&hex);
        btn.add_css_class("nyx-swatch-chip");
        btn.add_css_class("nyx-tabular");
        set_pointer(&btn);

        let hex_c = hex.clone();
        let st_c = status_lbl.clone();
        btn.connect_clicked(move |b| {
            if let Some(display) = gdk4::Display::default() {
                display.clipboard().set_text(&hex_c);
            }
            let _ = b;
            st_c.set_text(&match locale {
                UiLocale::ZhCn => format!("已复制颜色代码 {hex_c}"),
                UiLocale::EnUs => format!("Copied color {hex_c}"),
            });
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

fn rebuild_stream_mixer(
    container: &gtk4::Box,
    streams: &[SinkInputInfo],
    sinks: &[SinkInfo],
    rt: &StudioRuntime,
    locale: UiLocale,
) {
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

        let pid_badge = gtk4::Label::new(Some(&format!("PID {}", stream.pid.unwrap_or(0))));
        pid_badge.add_css_class("nyx-badge");

        top.append(&icon);
        top.append(&app_lbl);
        top.append(&pid_badge);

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
                tb.set_label(if muted {
                    tr(locale, "已静音", "Muted")
                } else {
                    tr(locale, "发声中", "Playing")
                });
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
