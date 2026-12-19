//! Domain 4 Submodule (Sub-tab 3 `"capture"`) — Native `selandia-capture` Region/Window/Screen
//! Screenshots & `gpu-screen-recorder` VA-API Hardware Video Recording (`"capture-center"`).
//!
//! - **What this file owns**:
//!   - Quick screenshot triggers (`capture_region_screenshot` with inline annotation toggle,
//!     Niri `FocusedWindow` & `FocusedScreen` captures).
//!   - Hardware screen recording controls (`ScreenRecorderController` via `gpu-screen-recorder`:
//!     target selector, FPS pills `30/60/120/144`, codec selector `Auto/AV1/HEVC/H.264`, desktop
//!     audio & microphone toggles, and graceful install link to `PackagesSecurity`).
//!   - Output path readout + "Open Folder" launcher.
//! - **Does NOT own**: Audio mixing/profiles (`devices_profiles.rs`, `mixer_guard.rs`) or offline
//!   OCR & 24-color swatch history (`ocr_colors.rs`).
//! - **Fault-isolation boundaries**: Disables recording/capture triggers cleanly when
//!   `gpu-screen-recorder` is absent or `runtime.read_only_mode` is active; never blocks the UI thread.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

use gtk4::prelude::*;
use selandia_design::tr;
use selandia_ipc::{DaemonRequest, UiLocale};
use selandia_sys::{
    CaptureError, RecordCodec, RecordFps, RecordTarget, ScreenRecorderConfig,
    ScreenRecorderController, ScreenshotTarget, capture_region_screenshot, default_recordings_dir,
    is_selandia_capture_available, trigger_niri_screenshot,
};

use super::{configure_flow_unfocusable, set_switch_pointer};
use crate::domains::{
    BadgeKind, DomainCoordinator, build_section_card, make_pill_button, set_badge_state,
    set_pill_active, set_pointer,
};
use crate::runtime::{StudioInitialData, StudioRuntime};

pub(super) fn build_capture_record_card(
    runtime: &StudioRuntime,
    initial: &StudioInitialData,
    coord: &DomainCoordinator,
    loc: UiLocale,
) -> gtk4::Box {
    let native_capture_available = initial.wallpaper_library.backends.selandia_capture;
    let cap_subtitle = if native_capture_available {
        tr(
            loc,
            "使用原生 selandia-capture 进行区域截图与即时标注，并集成 gpu-screen-recorder VA-API 硬件加速录屏。",
            "Native selandia-capture region screenshots and inline annotation alongside gpu-screen-recorder VA-API MP4 recording.",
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

    // Subsection A: Screenshot + Native Annotation
    let shot_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    shot_box.add_css_class("nyx-subcard");
    let shot_lbl = gtk4::Label::new(Some(tr(loc, "快速截图：", "Screenshots:")));
    shot_lbl.add_css_class("nyx-nav-title");

    let btn_shot_region =
        gtk4::Button::with_label(tr(loc, "框选区域截图", "Region Screenshot"));
    btn_shot_region.add_css_class("nyx-action-primary");
    set_pointer(&btn_shot_region);

    let btn_shot_win = gtk4::Button::with_label(tr(loc, "当前聚焦窗口", "Focused Window"));
    btn_shot_win.add_css_class("nyx-pill-btn");
    set_pointer(&btn_shot_win);

    let btn_shot_screen = gtk4::Button::with_label(tr(loc, "整个显示器屏幕", "Full Display"));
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
    set_switch_pointer(&annotate_switch);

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
    rec_toggle_btn.set_sensitive(false);
    if runtime.read_only_mode {
        rec_toggle_btn.set_tooltip_text(Some(tr(loc, "只读预览模式", "Read-only preview")));
    }
    set_pointer(&rec_toggle_btn);
    let rec_install_btn = make_pill_button(tr(loc, "前往商店安装", "Install in Store"), false);
    rec_install_btn.set_visible(false);
    rec_install_btn.set_tooltip_text(Some(tr(
        loc,
        "跳转到软件精选商店一键安装 gpu-screen-recorder 录屏组件",
        "Open App Store to install gpu-screen-recorder with 1 click",
    )));
    {
        let coord_jump = coord.clone();
        rec_install_btn.connect_clicked(move |_| {
            coord_jump.navigate_to(selandia_ipc::StudioTab::PackagesSecurity, "pkg-app-store");
        });
    }
    rec_top.append(&rec_title);
    rec_top.append(&rec_install_btn);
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

    let codec_labels = [tr(loc, "自动编码", "Auto Codec"), "AV1", "HEVC", "H.264"];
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
    rec_desk_sw.update_relation(&[gtk4::accessible::Relation::LabelledBy(&[
        rec_desk_lbl.upcast_ref(),
    ])]);
    set_switch_pointer(&rec_desk_sw);
    rec_desk_box.append(&rec_desk_lbl);
    rec_desk_box.append(&rec_desk_sw);

    let rec_mic_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    let rec_mic_lbl = gtk4::Label::new(Some(tr(loc, "录制麦克风", "Microphone")));
    rec_mic_lbl.add_css_class("nyx-caption");
    let rec_mic_sw = gtk4::Switch::builder()
        .active(false)
        .valign(gtk4::Align::Center)
        .build();
    rec_mic_sw.update_relation(&[gtk4::accessible::Relation::LabelledBy(&[
        rec_mic_lbl.upcast_ref(),
    ])]);
    set_switch_pointer(&rec_mic_sw);
    rec_mic_box.append(&rec_mic_lbl);
    rec_mic_box.append(&rec_mic_sw);

    rec_opts.insert(&rec_target_dd, -1);
    rec_opts.insert(&fps_box, -1);
    rec_opts.insert(&rec_codec_dd, -1);
    rec_opts.insert(&rec_desk_box, -1);
    rec_opts.insert(&rec_mic_box, -1);
    configure_flow_unfocusable(&rec_opts);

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
                    let cap_ok = native_capture_available || is_selandia_capture_available();
                    (rec_ok, cap_ok)
                })
                .await
                .unwrap_or((false, native_capture_available));
                let active = if rec_ok {
                    // Prefer `selandia-shell`'s authoritative `recording_active` state so recordings
                    // started via hotkey or Rail pill show accurately inside Studio immediately.
                    let daemon_active = match tokio::time::timeout(
                        std::time::Duration::from_millis(450),
                        selandia_ipc::IpcClient::send_oneshot(
                            &sock_init,
                            DaemonRequest::GetStateSnapshot,
                        ),
                    )
                    .await
                    {
                        Ok(Ok(selandia_ipc::DaemonResponse::StateSnapshot(snap))) => {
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
                    btn_init.remove_css_class("nyx-action-primary");
                    btn_init.add_css_class("nyx-action-danger");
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

    rec_box.append(&rec_top);
    rec_box.append(&rec_opts);
    cap_body.append(&rec_box);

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
        let coord_c = coord.clone();
        btn.connect_clicked(move |_| {
            if rt.read_only_mode {
                return;
            }
            let Some(client) = rt.niri.clone() else {
                return;
            };
            let st_done = st_lbl.clone();
            coord_c.spawn_scoped(
                &rt,
                async move { trigger_niri_screenshot(&client, target, false, None).await },
                move |res| {
                    if res.is_ok() {
                        st_done.set_text(tr(loc, "已执行合成器原生截图。", "Screenshot captured."));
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
                    // so `selandia-shell` (single authoritative recorder owner) and `Mod+Shift+R`
                    // use the exact FPS/codec/target/audio settings chosen in Studio.
                    let save_cfg = snap_cfg.clone();
                    if let Err(err) = tokio::task::spawn_blocking(move || save_cfg.save_default())
                        .await
                        .map_err(|e| e.to_string())
                        .and_then(|r| r.map_err(|e| e.to_string()))
                    {
                        tracing::warn!(%err, "failed saving screen-recorder.json");
                    }

                    // Prefer delegating to `selandia-shell` when online so Studio, `Mod+Shift+R`,
                    // and the Rail `● REC` pill share ONE `gpu-screen-recorder` process (zero
                    // duplicate encoder contention or split-brain toggle inversion).
                    let daemon_res = tokio::time::timeout(
                        std::time::Duration::from_millis(800),
                        selandia_ipc::IpcClient::send_oneshot(
                            &rt_ipc.socket_path,
                            DaemonRequest::ScreenRecordToggle,
                        ),
                    )
                    .await;
                    if let Ok(Ok(selandia_ipc::DaemonResponse::Ack { .. })) = daemon_res {
                        // Brief settle so `ScreenRecorderState::toggle` updates `recording_active`.
                        tokio::time::sleep(std::time::Duration::from_millis(120)).await;
                        let now_active = match tokio::time::timeout(
                            std::time::Duration::from_millis(500),
                            selandia_ipc::IpcClient::send_oneshot(
                                &rt_ipc.socket_path,
                                DaemonRequest::GetStateSnapshot,
                            ),
                        )
                        .await
                        {
                            Ok(Ok(selandia_ipc::DaemonResponse::StateSnapshot(snap))) => {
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
                            return Ok(Ok(selandia_sys::ScreenRecorderStatus {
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

                    // Fallback to local Studio-owned recorder ONLY when `selandia-shell` is offline.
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
                            st_done.set_text(tr(
                                loc,
                                "录屏已停止并由桌面守护进程保存。",
                                "Screen recording stopped and saved by shell daemon.",
                            ));
                        }
                        Err(err) => {
                            btn_done.remove_css_class("nyx-action-danger");
                            btn_done.add_css_class("nyx-action-primary");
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn capture_engine_badges_obey_single_language_copy_without_legacy_warnings() {
        for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
            let d_loc = match loc {
                UiLocale::ZhCn => selandia_design::UiLocale::ZhCn,
                UiLocale::EnUs => selandia_design::UiLocale::EnUs,
            };
            for avail in [true, false] {
                let (kind, text, tip) = format_capture_engine_badge(avail, loc);
                assert_eq!(kind, if avail { BadgeKind::Ok } else { BadgeKind::Neutral });
                assert_eq!(
                    selandia_design::validate_single_language_copy(d_loc, text),
                    Ok(())
                );
                assert_eq!(
                    selandia_design::validate_single_language_copy(d_loc, tip),
                    Ok(())
                );
                for removed in ["grim", "slurp", "satty"] {
                    assert!(!text.contains(removed) && !tip.contains(removed));
                }
            }
        }
    }
}
