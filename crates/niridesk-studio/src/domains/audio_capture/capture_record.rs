//! Domain 4 Submodule (Sub-tab 3 `"capture"`) — Native `niridesk-capture` Region/Window/Screen
//! Screenshots & `gpu-screen-recorder` VA-API Hardware Video Recording (`"capture-center"`).
//!
//! - **What this file owns**:
//!   - Quick screenshot triggers (`capture_region_screenshot` with inline annotation toggle,
//!     Niri `FocusedWindow` & `FocusedScreen` captures).
//!   - Hardware screen recording controls (`ScreenRecorderController` via `gpu-screen-recorder`:
//!     target selector, `build_segmented` FPS choice over `RecordFps::ALL`, codec selector
//!     `Auto/AV1/HEVC/H.264`, desktop audio & microphone toggles, and graceful install link to
//!     `PackagesSecurity`), laid out as two responsive `.nd-list` option columns.
//!   - Output path readout + icon-only "Open Folder" launcher.
//! - **Does NOT own**: Audio mixing/profiles (`devices_profiles.rs`, `mixer_guard.rs`) or offline
//!   OCR & 24-color swatch history (`ocr_colors.rs`).
//! - **Fault-isolation boundaries**: Disables recording/capture triggers cleanly when
//!   `gpu-screen-recorder` is absent or `runtime.read_only_mode` is active; never blocks the UI thread.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::{DaemonRequest, UiLocale};
use niridesk_sys::{
    CaptureError, RecordCodec, RecordFps, RecordTarget, ScreenRecorderConfig,
    ScreenRecorderController, ScreenshotTarget, capture_region_screenshot, default_recordings_dir,
    is_niridesk_capture_available, trigger_niri_screenshot,
};

use super::{build_icon_pill, set_switch_pointer};
use crate::domains::{
    BadgeKind, DomainCoordinator, append_tile_to_grid, build_group_label, build_list,
    build_list_row, build_section_card, build_segmented, build_tile_grid, make_pill_button,
    set_badge_state, set_pointer,
};
use crate::runtime::{StudioInitialData, StudioRuntime};

/// Minimum width of each recorder option column before the grid reflows to a single column.
const REC_OPTION_COLUMN_MIN_WIDTH: i32 = 320;

pub(super) fn build_capture_record_card(
    runtime: &StudioRuntime,
    initial: &StudioInitialData,
    coord: &DomainCoordinator,
    loc: UiLocale,
) -> gtk4::Box {
    let native_capture_available = initial.wallpaper_library.backends.niridesk_capture;
    let cap_subtitle = if native_capture_available {
        tr(
            loc,
            "使用原生 niridesk-capture 进行区域截图与即时标注，并集成 gpu-screen-recorder VA-API 硬件加速录屏。",
            "Native niridesk-capture region screenshots and inline annotation alongside gpu-screen-recorder VA-API MP4 recording.",
        )
    } else {
        tr(
            loc,
            "调用合成器原生截图，并集成 gpu-screen-recorder VA-API 硬件加速录屏。",
            "Capture native compositor screenshots and record VA-API hardware MP4 video.",
        )
    };

    let (cap_card, cap_actions, cap_body) = build_section_card(
        tr(
            loc,
            "区域截图与 VA-API 硬件录屏",
            "Screenshots & VA-API Hardware Recorder",
        ),
        Some(cap_subtitle),
    );

    let (cap_eng_kind, cap_eng_txt, cap_eng_tip) =
        format_capture_engine_badge(native_capture_available, loc);
    let cap_engine_badge = gtk4::Label::new(None);
    set_badge_state(&cap_engine_badge, cap_eng_kind, cap_eng_txt);
    cap_engine_badge.set_tooltip_text(Some(cap_eng_tip));
    cap_actions.append(&cap_engine_badge);

    let rec_badge = gtk4::Label::new(None);
    set_badge_state(
        &rec_badge,
        BadgeKind::Neutral,
        tr(loc, "检测中…", "Checking..."),
    );
    cap_actions.append(&rec_badge);

    // Subsection A: Screenshot + Native Annotation (two calm list rows, no nested subcard)
    let shot_list = build_list();
    let shot_row = build_list_row(
        Some("camera-photo-symbolic"),
        tr(loc, "快速截图", "Screenshots"),
        None,
        false,
    );

    let btn_shot_region = gtk4::Button::with_label(tr(loc, "框选区域", "Region"));
    btn_shot_region.add_css_class("nd-action-primary");
    btn_shot_region.set_valign(gtk4::Align::Center);
    btn_shot_region.set_tooltip_text(Some(tr(loc, "框选区域截图", "Region Screenshot")));
    set_pointer(&btn_shot_region);

    let btn_shot_win = make_pill_button(tr(loc, "窗口", "Window"), false);
    btn_shot_win.set_valign(gtk4::Align::Center);
    btn_shot_win.set_tooltip_text(Some(tr(loc, "截取当前聚焦窗口", "Capture the focused window")));

    let btn_shot_screen = make_pill_button(tr(loc, "全屏", "Screen"), false);
    btn_shot_screen.set_valign(gtk4::Align::Center);
    btn_shot_screen.set_tooltip_text(Some(tr(
        loc,
        "截取当前显示器整个屏幕",
        "Capture the entire focused display",
    )));

    shot_row.trailing.append(&btn_shot_region);
    shot_row.trailing.append(&btn_shot_win);
    shot_row.trailing.append(&btn_shot_screen);
    shot_list.append(&shot_row.root);

    let annotate_tip = if native_capture_available {
        tr(
            loc,
            "框选截图完成后在 niridesk-capture 原生标注画布中编辑并复制",
            "Open the native niridesk-capture annotation canvas after region selection",
        )
    } else {
        tr(
            loc,
            "区域截图完成后自动打开标注编辑器",
            "Open annotation editor automatically after region capture",
        )
    };
    let annotate_row = build_list_row(
        Some("document-edit-symbolic"),
        tr(loc, "截图后打开标注编辑器", "Open Annotation Editor"),
        Some(annotate_tip),
        false,
    );
    let annotate_switch = gtk4::Switch::builder()
        .active(true)
        .valign(gtk4::Align::Center)
        .build();
    annotate_switch.update_relation(&[gtk4::accessible::Relation::LabelledBy(&[annotate_row
        .title
        .upcast_ref()])]);
    annotate_switch.set_tooltip_text(Some(annotate_tip));
    set_switch_pointer(&annotate_switch);
    annotate_row.trailing.append(&annotate_switch);
    shot_list.append(&annotate_row.root);
    cap_body.append(&shot_list);

    // Subsection B: Hardware Screen Recorder (`gpu-screen-recorder`)
    cap_body.append(&build_group_label(tr(loc, "硬件录屏", "Hardware Recording")));

    let rec_cfg: Rc<RefCell<ScreenRecorderConfig>> = Rc::new(RefCell::new(ScreenRecorderConfig {
        target: RecordTarget::Screen,
        fps: RecordFps::Fps60,
        codec: RecordCodec::Auto,
        include_desktop_audio: true,
        include_microphone: false,
        output_dir: default_recordings_dir(),
    }));

    let rec_head_list = build_list();
    let rec_head = build_list_row(
        Some("media-record-symbolic"),
        tr(loc, "硬件加速屏幕录制", "Hardware Screen Recorder"),
        Some(tr(
            loc,
            "gpu-screen-recorder · VA-API 硬件编码",
            "gpu-screen-recorder · VA-API hardware encoding",
        )),
        false,
    );

    let rec_toggle_btn =
        gtk4::Button::with_label(tr(loc, "开始硬件录屏", "Start Recording"));
    rec_toggle_btn.add_css_class("nd-action-primary");
    rec_toggle_btn.set_valign(gtk4::Align::Center);
    rec_toggle_btn.set_sensitive(false);
    if runtime.read_only_mode {
        rec_toggle_btn.set_tooltip_text(Some(tr(loc, "只读预览模式", "Read-only preview")));
    }
    set_pointer(&rec_toggle_btn);
    let rec_install_btn = make_pill_button(tr(loc, "前往商店安装", "Install in Store"), false);
    rec_install_btn.set_valign(gtk4::Align::Center);
    rec_install_btn.set_visible(false);
    rec_install_btn.set_tooltip_text(Some(tr(
        loc,
        "跳转到软件精选商店一键安装 gpu-screen-recorder 录屏组件",
        "Open App Store to install gpu-screen-recorder with 1 click",
    )));
    {
        let coord_jump = coord.clone();
        rec_install_btn.connect_clicked(move |_| {
            coord_jump.navigate_to(niridesk_ipc::StudioTab::PackagesSecurity, "pkg-app-store");
        });
    }
    rec_head.trailing.append(&rec_install_btn);
    rec_head.trailing.append(&rec_toggle_btn);
    rec_head_list.append(&rec_head.root);

    // Recorder options: two responsive `.nd-list` columns (capture format | audio sources) that
    // reflow to one column on narrow windows. The whole grid is disabled while recording.
    let rec_opts = build_tile_grid(2);
    let fmt_list = build_list();
    let audio_list = build_list();

    let target_labels = [
        tr(loc, "全屏画面", "Full Screen"),
        tr(loc, "当前窗口", "Focused Window"),
        tr(loc, "XDG Portal", "XDG Portal"),
    ];
    let rec_target_dd = gtk4::DropDown::from_strings(&target_labels);
    rec_target_dd.set_selected(0);
    rec_target_dd.set_valign(gtk4::Align::Center);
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
    let target_row = build_list_row(None, tr(loc, "录制目标", "Target"), None, false);
    target_row.trailing.append(&rec_target_dd);
    fmt_list.append(&target_row.root);

    let fps_labels: Vec<String> = RecordFps::ALL
        .iter()
        .map(|f| format!("{} FPS", f.as_u32()))
        .collect();
    let fps_opts: Vec<(RecordFps, &str, Option<&str>)> = RecordFps::ALL
        .iter()
        .zip(fps_labels.iter())
        .map(|(f, l)| (*f, l.as_str(), None))
        .collect();
    let fps_seg = {
        let cfg = Rc::clone(&rec_cfg);
        build_segmented(&fps_opts, RecordFps::Fps60, move |fps| {
            cfg.borrow_mut().fps = fps;
        })
    };
    fps_seg.container.add_css_class("nd-tabular");
    let fps_row = build_list_row(None, tr(loc, "帧率", "Frame Rate"), None, false);
    fps_row.trailing.append(&fps_seg.container);
    fmt_list.append(&fps_row.root);

    let codec_labels = [tr(loc, "自动编码", "Auto Codec"), "AV1", "HEVC", "H.264"];
    let rec_codec_dd = gtk4::DropDown::from_strings(&codec_labels);
    rec_codec_dd.set_selected(0);
    rec_codec_dd.set_valign(gtk4::Align::Center);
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
    let codec_row = build_list_row(None, tr(loc, "视频编码", "Video Codec"), None, false);
    codec_row.trailing.append(&rec_codec_dd);
    fmt_list.append(&codec_row.root);

    let rec_desk_row = build_list_row(
        Some("audio-speakers-symbolic"),
        tr(loc, "系统内录声", "Desktop Audio"),
        None,
        false,
    );
    let rec_desk_sw = gtk4::Switch::builder()
        .active(true)
        .valign(gtk4::Align::Center)
        .build();
    rec_desk_sw.update_relation(&[gtk4::accessible::Relation::LabelledBy(&[rec_desk_row
        .title
        .upcast_ref()])]);
    set_switch_pointer(&rec_desk_sw);
    rec_desk_row.trailing.append(&rec_desk_sw);
    audio_list.append(&rec_desk_row.root);

    let rec_mic_row = build_list_row(
        Some("audio-input-microphone-symbolic"),
        tr(loc, "录制麦克风", "Microphone"),
        None,
        false,
    );
    let rec_mic_sw = gtk4::Switch::builder()
        .active(false)
        .valign(gtk4::Align::Center)
        .build();
    rec_mic_sw.update_relation(&[gtk4::accessible::Relation::LabelledBy(&[rec_mic_row
        .title
        .upcast_ref()])]);
    set_switch_pointer(&rec_mic_sw);
    rec_mic_row.trailing.append(&rec_mic_sw);
    audio_list.append(&rec_mic_row.root);

    let fmt_col = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    fmt_col.set_valign(gtk4::Align::Start);
    fmt_col.append(&fmt_list);
    let audio_col = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    audio_col.set_valign(gtk4::Align::Start);
    audio_col.append(&audio_list);
    append_tile_to_grid(&rec_opts, &fmt_col, REC_OPTION_COLUMN_MIN_WIDTH);
    append_tile_to_grid(&rec_opts, &audio_col, REC_OPTION_COLUMN_MIN_WIDTH);
    {
        let rt_load = runtime.clone();
        let cfg_load = Rc::clone(&rec_cfg);
        let target_dd_w = rec_target_dd.downgrade();
        let codec_dd_w = rec_codec_dd.downgrade();
        let desk_sw_w = rec_desk_sw.downgrade();
        let mic_sw_w = rec_mic_sw.downgrade();
        let fps_seg_load = fps_seg.clone();
        coord.spawn_scoped(
            &rt_load,
            async move {
                tokio::task::spawn_blocking(ScreenRecorderConfig::load_default)
                    .await
                    .ok()
            },
            move |loaded_opt| {
                let Some(loaded) = loaded_opt else {
                    return;
                };
                if let Some(dd) = target_dd_w.upgrade() {
                    dd.set_selected(match loaded.target {
                        RecordTarget::FocusedWindow => 1,
                        RecordTarget::Portal => 2,
                        RecordTarget::Screen | RecordTarget::Output(_) => 0,
                    });
                }
                if let Some(dd) = codec_dd_w.upgrade() {
                    dd.set_selected(match loaded.codec {
                        RecordCodec::Av1 => 1,
                        RecordCodec::Hevc => 2,
                        RecordCodec::H264 => 3,
                        RecordCodec::Auto => 0,
                    });
                }
                if let Some(sw) = desk_sw_w.upgrade() {
                    sw.set_active(loaded.include_desktop_audio);
                }
                if let Some(sw) = mic_sw_w.upgrade() {
                    sw.set_active(loaded.include_microphone);
                }
                fps_seg_load.set_active(loaded.fps);
                *cfg_load.borrow_mut() = loaded;
            },
        );
    }

    {
        // Probe PATH availability and authoritative shell `recording_active` state off the GTK main thread.
        let rec_arc = Arc::clone(&runtime.screen_recorder);
        let sock_init = runtime.socket_path.clone();
        let ro_init = runtime.read_only_mode;
        let btn_init = rec_toggle_btn.clone();
        let inst_init = rec_install_btn;
        let badge_init = rec_badge.clone();
        let cap_badge_init = cap_engine_badge;
        let opts_init = rec_opts.clone();
        coord.spawn_scoped(
            runtime,
            async move {
                let (rec_ok, cap_ok) = tokio::task::spawn_blocking(move || {
                    let rec_ok = ScreenRecorderController::is_installed();
                    let cap_ok = native_capture_available || is_niridesk_capture_available();
                    (rec_ok, cap_ok)
                })
                .await
                .unwrap_or((false, native_capture_available));
                let active = if rec_ok {
                    // Prefer `niridesk-shell`'s authoritative `recording_active` state so recordings
                    // started via hotkey or Rail pill show accurately inside Studio immediately.
                    let daemon_active = match tokio::time::timeout(
                        std::time::Duration::from_millis(450),
                        niridesk_ipc::IpcClient::send_oneshot(
                            &sock_init,
                            DaemonRequest::GetStateSnapshot,
                        ),
                    )
                    .await
                    {
                        Ok(Ok(niridesk_ipc::DaemonResponse::StateSnapshot(snap))) => {
                            Some(snap.recording_active)
                        }
                        _ => None,
                    };
                    match daemon_active {
                        Some(active) => active,
                        None => rec_arc.lock().await.status().active,
                    }
                } else {
                    false
                };
                (rec_ok, cap_ok, active)
            },
            move |(rec_ok, cap_ok, active)| {
                let (ek, et, etip) = format_capture_engine_badge(cap_ok, loc);
                set_badge_state(&cap_badge_init, ek, et);
                cap_badge_init.set_tooltip_text(Some(etip));
                if !rec_ok {
                    inst_init.set_visible(true);
                    btn_init.set_sensitive(false);
                    btn_init.set_tooltip_text(Some(tr(
                        loc,
                        "未安装 gpu-screen-recorder，请在软件与安全页面安装",
                        "gpu-screen-recorder not installed; install it in Packages & Security",
                    )));
                    set_badge_state(
                        &badge_init,
                        BadgeKind::Warn,
                        tr(loc, "未安装", "Not installed"),
                    );
                    badge_init.set_tooltip_text(Some(tr(
                        loc,
                        "未安装 gpu-screen-recorder",
                        "gpu-screen-recorder is not installed",
                    )));
                    return;
                }
                inst_init.set_visible(false);
                btn_init.set_sensitive(!ro_init);
                if active {
                    btn_init.remove_css_class("nd-action-primary");
                    btn_init.add_css_class("nd-action-danger");
                    btn_init.set_label(tr(loc, "停止并保存录屏", "Stop Recording"));
                    set_badge_state(
                        &badge_init,
                        BadgeKind::Err,
                        tr(loc, "● 录制中", "● REC"),
                    );
                    opts_init.set_sensitive(false);
                } else {
                    set_badge_state(
                        &badge_init,
                        BadgeKind::Ok,
                        tr(loc, "VA-API 录屏就绪", "VA-API Recorder Ready"),
                    );
                    badge_init.set_tooltip_text(None);
                }
            },
        );
    }

    cap_body.append(&rec_head_list);
    cap_body.append(&rec_opts);

    // Output status line + Open Folder
    let last_capture_dir: Rc<RefCell<std::path::PathBuf>> =
        Rc::new(RefCell::new(default_recordings_dir()));

    let cap_status_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    cap_status_row.set_hexpand(true);

    let cap_status_lbl = gtk4::Label::new(Some(tr(
        loc,
        "截图与录屏保存路径将在操作完成后显示于此。",
        "Saved screenshot and recording paths appear here after capture.",
    )));
    cap_status_lbl.add_css_class("nd-caption");
    cap_status_lbl.set_halign(gtk4::Align::Fill);
    cap_status_lbl.set_xalign(0.0);
    cap_status_lbl.set_hexpand(true);
    cap_status_lbl.set_single_line_mode(true);
    cap_status_lbl.set_ellipsize(pango::EllipsizeMode::Middle);
    cap_status_lbl.set_width_chars(1);

    let open_cap_dir_btn = build_icon_pill(
        "folder-open-symbolic",
        "folder-symbolic",
        tr(
            loc,
            "在文件管理器中打开最近的截图或录屏保存目录",
            "Open the screenshot or recording output folder",
        ),
    );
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

    cap_status_row.append(&cap_status_lbl);
    cap_status_row.append(&open_cap_dir_btn);
    cap_body.append(&cap_status_row);

    // Wire Screenshots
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
            coord_c.spawn_scoped(
                &rt,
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
                                "区域截图未完成，请确认 niridesk-capture 与 Wayland 合成器运行正常。"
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
        let coord_c = coord.clone();
        btn.connect_clicked(move |_| {
            if rt.read_only_mode {
                return;
            }
            let Some(client) = rt.niri.clone() else {
                return;
            };
            let st_done = st_lbl.clone();
            let coord_done = coord_c.clone();
            coord_c.spawn_scoped(
                &rt,
                async move { trigger_niri_screenshot(&client, target, false, None).await },
                move |res| match res {
                    Ok(_) => {
                        st_done.set_text(tr(loc, "已执行合成器原生截图。", "Screenshot captured."));
                    }
                    Err(err) => {
                        let msg = match loc {
                            UiLocale::ZhCn => format!("合成器截图失败：{err}"),
                            UiLocale::EnUs => format!("Compositor screenshot failed: {err}"),
                        };
                        st_done.set_text(&msg);
                        coord_done.toast(&msg);
                    }
                },
            );
        });
    }

    // Recorder options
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
        let btn_c = rec_toggle_btn;
        let badge_c = rec_badge;
        let opts_c = rec_opts;
        let st_lbl = cap_status_lbl;
        let coord_c = coord.clone();
        let dir_rec = last_capture_dir;

        btn_c.clone().connect_clicked(move |_| {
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

            coord_c.spawn_scoped(
                &rt,
                async move {
                    // Always persist the selected recording config (`screen-recorder.json`) first
                    // so `niridesk-shell` (single authoritative recorder owner) and `Mod+Shift+R`
                    // use the exact FPS/codec/target/audio settings chosen in Studio.
                    let save_cfg = snap_cfg.clone();
                    if let Err(err) = tokio::task::spawn_blocking(move || save_cfg.save_default())
                        .await
                        .map_err(|e| e.to_string())
                        .and_then(|r| r.map_err(|e| e.to_string()))
                    {
                        tracing::warn!(%err, "failed saving screen-recorder.json");
                    }

                    // Prefer delegating to `niridesk-shell` when online so Studio, `Mod+Shift+R`,
                    // and the Rail `● REC` pill share ONE `gpu-screen-recorder` process (zero
                    // duplicate encoder contention or split-brain toggle inversion).
                    let daemon_res = tokio::time::timeout(
                        std::time::Duration::from_millis(800),
                        niridesk_ipc::IpcClient::send_oneshot(
                            &rt_ipc.socket_path,
                            DaemonRequest::ScreenRecordToggle,
                        ),
                    )
                    .await;
                    if let Ok(Ok(niridesk_ipc::DaemonResponse::Ack { .. })) = daemon_res {
                        // Brief settle so `ScreenRecorderState::toggle` updates `recording_active`.
                        tokio::time::sleep(std::time::Duration::from_millis(120)).await;
                        let now_active = match tokio::time::timeout(
                            std::time::Duration::from_millis(500),
                            niridesk_ipc::IpcClient::send_oneshot(
                                &rt_ipc.socket_path,
                                DaemonRequest::GetStateSnapshot,
                            ),
                        )
                        .await
                        {
                            Ok(Ok(niridesk_ipc::DaemonResponse::StateSnapshot(snap))) => {
                                snap.recording_active
                            }
                            Ok(Ok(other)) => {
                                return Err(format!(
                                    "{}: {other:?}",
                                    tr(loc, "未收到录屏状态确认", "unexpected daemon reply")
                                ));
                            }
                            Ok(Err(err)) => return Err(err.to_string()),
                            Err(_) => {
                                return Err(tr(
                                    loc,
                                    "无法确认桌面守护录屏状态（超时）",
                                    "Timed out verifying shell recorder state",
                                )
                                .to_string());
                            }
                        };
                        if now_active {
                            return Ok(Ok(niridesk_sys::ScreenRecorderStatus {
                                installed: true,
                                active: true,
                                pid: None,
                                elapsed_ms: 0,
                                fps: snap_cfg.fps.as_u32(),
                                output_path: Some(snap_cfg.output_dir.clone()),
                            }));
                        }
                        return Ok(Err(None));
                    }

                    // Fallback to local Studio-owned recorder ONLY when `niridesk-shell` is offline.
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
                            btn_done.remove_css_class("nd-action-primary");
                            btn_done.add_css_class("nd-action-danger");
                            btn_done.set_label(tr(loc, "停止并保存录屏", "Stop Recording"));
                            set_badge_state(
                                &badge_done,
                                BadgeKind::Err,
                                tr(loc, "● 录制中", "● REC"),
                            );
                            opts_done.set_sensitive(false);
                            st_done.set_text(&match loc {
                                UiLocale::ZhCn => format!("硬件录屏已开始 · {} FPS", status.fps),
                                UiLocale::EnUs => format!("Recording started · {} FPS", status.fps),
                            });
                            st_done.set_tooltip_text(None);
                        }
                        Ok(Err(Some(done))) => {
                            btn_done.remove_css_class("nd-action-danger");
                            btn_done.add_css_class("nd-action-primary");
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
                        }
                        Ok(Err(None)) => {
                            btn_done.remove_css_class("nd-action-danger");
                            btn_done.add_css_class("nd-action-primary");
                            btn_done.set_label(tr(loc, "开始硬件录屏", "Start Recording"));
                            opts_done.set_sensitive(true);
                            set_badge_state(
                                &badge_done,
                                BadgeKind::Ok,
                                tr(loc, "VA-API 录屏就绪", "VA-API Recorder Ready"),
                            );
                            st_done.set_text(tr(
                                loc,
                                "录屏已停止并由桌面守护进程保存。",
                                "Screen recording stopped and saved by shell daemon.",
                            ));
                        }
                        Err(err) => {
                            btn_done.remove_css_class("nd-action-danger");
                            btn_done.add_css_class("nd-action-primary");
                            btn_done.set_label(tr(loc, "开始硬件录屏", "Start Recording"));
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

    cap_card
}

pub(super) fn format_capture_engine_badge(
    native_available: bool,
    locale: UiLocale,
) -> (BadgeKind, &'static str, &'static str) {
    if native_available {
        (
            BadgeKind::Ok,
            tr(locale, "niridesk-capture 就绪", "niridesk-capture Ready"),
            tr(
                locale,
                "原生 niridesk-capture 引擎负责区域截图、即时标注与离线 OCR 识字。",
                "Native niridesk-capture engine powers region screenshots, inline annotation, and offline OCR.",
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn capture_engine_badges_obey_single_language_copy_without_legacy_warnings() {
        for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
            let d_loc = match loc {
                UiLocale::ZhCn => niridesk_design::UiLocale::ZhCn,
                UiLocale::EnUs => niridesk_design::UiLocale::EnUs,
            };
            for avail in [true, false] {
                let (kind, text, tip) = format_capture_engine_badge(avail, loc);
                assert_eq!(kind, if avail { BadgeKind::Ok } else { BadgeKind::Neutral });
                assert_eq!(
                    niridesk_design::validate_single_language_copy(d_loc, text),
                    Ok(())
                );
                assert_eq!(
                    niridesk_design::validate_single_language_copy(d_loc, tip),
                    Ok(())
                );
                for removed in ["grim", "slurp", "satty"] {
                    assert!(!text.contains(removed) && !tip.contains(removed));
                }
            }
        }
    }
}
