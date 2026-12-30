//! Widget tree builder for Domain 4 card `"capture-center"` (screenshots, annotation toggle,
//! hardware recording controls, and output path bar).
//!
//! - **What this file owns**: [`CaptureRecordWidgets`] and [`build_capture_record_widgets`].
//! - **Does NOT own**: Async probing, IPC commands, or signal handlers (`wiring.rs`).

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{RecordFps, ScreenRecorderConfig};

use super::super::{build_icon_pill, set_switch_pointer};
use super::{REC_OPTION_COLUMN_MIN_WIDTH, format_capture_engine_badge};
use crate::domains::{
    BadgeKind, DomainCoordinator, SegmentedControl, append_tile_to_grid, build_group_label,
    build_list, build_list_row, build_section_card, build_segmented, build_tile_grid,
    make_pill_button, set_badge_state, set_pointer,
};
use crate::runtime::StudioRuntime;

pub(super) struct CaptureRecordWidgets {
    pub card: gtk4::Box,
    pub cap_engine_badge: gtk4::Label,
    pub rec_badge: gtk4::Label,
    pub shot_list: gtk4::Box,
    pub btn_shot_region: gtk4::Button,
    pub btn_pick_window: gtk4::Button,
    pub btn_shot_win: gtk4::Button,
    pub btn_shot_screen: gtk4::Button,
    pub annotate_switch: gtk4::Switch,
    pub rec_toggle_btn: gtk4::Button,
    pub rec_install_btn: gtk4::Button,
    pub rec_opts: gtk4::FlowBox,
    pub rec_save: gtk4::Button,
    pub rec_undo: gtk4::Button,
    pub rec_reload: gtk4::Button,
    pub rec_note: Option<gtk4::Label>,
    pub rec_target_dd: gtk4::DropDown,
    pub rec_source_hint: gtk4::Label,
    pub fps_seg: SegmentedControl<RecordFps>,
    pub rec_codec_dd: gtk4::DropDown,
    pub rec_desk_sw: gtk4::Switch,
    pub rec_mic_sw: gtk4::Switch,
    pub cap_status_lbl: gtk4::Label,
    pub open_cap_dir_btn: gtk4::Button,
    pub rec_cfg: std::rc::Rc<std::cell::RefCell<ScreenRecorderConfig>>,
}

pub(super) fn build_capture_record_widgets(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    native_capture_available: bool,
    loc: UiLocale,
) -> CaptureRecordWidgets {
    let cap_subtitle = if native_capture_available {
        tr(
            loc,
            "截取区域、窗口或整个屏幕，支持区域标注和硬件加速录屏。",
            "Capture a region, window or screen. Annotate a selection or record with hardware acceleration.",
        )
    } else {
        tr(
            loc,
            "调用合成器原生截图，并支持硬件加速 MP4 录屏。",
            "Capture native compositor screenshots and hardware-accelerated MP4 video.",
        )
    };

    let (card, cap_actions, cap_body) = build_section_card(
        tr(loc, "截图与录屏", "Screenshots and Recording"),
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
        if runtime.gallery {
            tr(loc, "只读预览", "Read-only preview")
        } else {
            tr(loc, "检测中…", "Checking...")
        },
    );
    cap_actions.append(&rec_badge);

    // Subsection A: Screenshot + Native Annotation
    let shot_list = build_list();
    shot_list.set_sensitive(!runtime.read_only_mode && !runtime.gallery);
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

    let btn_shot_win = make_pill_button(tr(loc, "当前窗口", "Active window"), false);
    btn_shot_win.set_valign(gtk4::Align::Center);
    btn_shot_win.set_tooltip_text(Some(tr(
        loc,
        "直接截取当前窗口，可能是本设置窗口。",
        "Capture the focused window, which may be this settings window.",
    )));

    let btn_shot_screen = make_pill_button(tr(loc, "全屏", "Screen"), false);
    btn_shot_screen.set_valign(gtk4::Align::Center);
    btn_shot_screen.set_tooltip_text(Some(tr(
        loc,
        "截取当前显示器整个屏幕",
        "Capture the entire focused display",
    )));

    shot_row.trailing.append(&btn_shot_region);
    shot_row.trailing.append(&btn_shot_screen);
    shot_list.append(&shot_row.root);

    // Preserve the immediate Niri action. The picker owns a separate
    // button so no click on an unsupported helper can capture Studio.
    let window_row = build_list_row(
        Some("focus-windows-symbolic"),
        tr(loc, "窗口截图", "Window screenshot"),
        Some(tr(
            loc,
            "点选窗口后复制并保存，按退出键取消。",
            "Pick to copy and save. Press Escape to cancel.",
        )),
        false,
    );
    let btn_pick_window = make_pill_button(tr(loc, "选择窗口", "Choose window"), false);
    btn_pick_window.set_valign(gtk4::Align::Center);
    btn_pick_window.set_tooltip_text(Some(tr(
        loc,
        "单击其他窗口，复制并保存该窗口的截图。按退出键取消。",
        "Click another window to copy and save its image. Press Escape to cancel.",
    )));
    window_row.trailing.append(&btn_pick_window);
    window_row.trailing.append(&btn_shot_win);
    shot_list.append(&window_row.root);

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
        tr(loc, "框选后打开标注编辑器", "Edit after region capture"),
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

    // Subsection B: Hardware Screen Recorder (`niridesk-capture record` + `ffmpeg`)
    cap_body.append(&build_group_label(tr(loc, "录屏", "Screen recording")));

    let rec_cfg = std::rc::Rc::new(std::cell::RefCell::new(ScreenRecorderConfig {
        target: niridesk_sys::RecordTarget::Screen,
        fps: RecordFps::Fps60,
        codec: niridesk_sys::RecordCodec::Auto,
        include_desktop_audio: true,
        include_microphone: false,
        output_dir: std::path::PathBuf::new(),
    }));

    let rec_head_list = build_list();
    let rec_head = build_list_row(
        Some("media-record-symbolic"),
        tr(loc, "屏幕录制", "Screen recording"),
        Some(tr(
            loc,
            "自动选择可用的硬件或软件编码器",
            "Automatically select a hardware or software encoder",
        )),
        false,
    );

    let rec_toggle_btn = gtk4::Button::with_label(tr(loc, "开始录屏", "Start recording"));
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
        "跳转到软件精选商店安装录屏编码组件 ffmpeg",
        "Open App Store to install ffmpeg encoding support",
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

    // A single index must never stand in for an unavailable saved display.
    // The monitored target list is attached when the options are loaded.
    let rec_target_dd = gtk4::DropDown::from_strings(&[]);
    rec_target_dd.set_valign(gtk4::Align::Center);
    rec_target_dd.update_property(&[gtk4::accessible::Property::Label(tr(
        loc,
        "录屏采集目标",
        "Recording Target",
    ))]);
    rec_target_dd.set_tooltip_text(Some(tr(
        loc,
        "选择单个屏幕或通过系统选择器确认录制来源",
        "Pick a display or confirm a source in the system chooser",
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
        let cfg = std::rc::Rc::clone(&rec_cfg);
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

    cap_body.append(&rec_head_list);
    cap_body.append(&rec_opts);
    let rec_source_hint = gtk4::Label::new(None);
    rec_source_hint.add_css_class("nd-caption");
    rec_source_hint.set_xalign(0.0);
    rec_source_hint.set_wrap(true);
    rec_source_hint.set_visible(false);
    cap_body.append(&rec_source_hint);

    // This row stays separate from the recording and chooser actions. A
    // preference save must never implicitly start capturing or request access.
    let settings = build_list();
    let prefs = build_list_row(
        None,
        tr(loc, "录屏设置", "Recording settings"),
        Some(tr(loc, "正在读取设置…", "Loading settings…")),
        false,
    );
    let rec_reload = build_icon_pill(
        "view-refresh-symbolic",
        "document-open-symbolic",
        tr(loc, "重新读取录屏设置", "Reload recording settings"),
    );
    let rec_undo = make_pill_button(tr(loc, "撤销", "Undo"), false);
    rec_undo.set_tooltip_text(Some(tr(
        loc,
        "撤销上次保存的录屏设置",
        "Undo the last saved recording settings",
    )));
    let rec_save = make_pill_button(tr(loc, "保存设置", "Save settings"), false);
    for button in [&rec_reload, &rec_undo, &rec_save] {
        button.set_sensitive(false);
        button.set_valign(gtk4::Align::Center);
        prefs.trailing.append(button);
    }
    settings.append(&prefs.root);
    cap_body.append(&settings);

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
    cap_status_row.append(&cap_status_lbl);
    cap_status_row.append(&open_cap_dir_btn);
    cap_body.append(&cap_status_row);

    CaptureRecordWidgets {
        card,
        cap_engine_badge,
        rec_badge,
        shot_list,
        btn_shot_region,
        btn_pick_window,
        btn_shot_win,
        btn_shot_screen,
        annotate_switch,
        rec_toggle_btn,
        rec_install_btn,
        rec_opts,
        rec_save,
        rec_undo,
        rec_reload,
        rec_note: prefs.subtitle,
        rec_target_dd,
        rec_source_hint,
        fps_seg,
        rec_codec_dd,
        rec_desk_sw,
        rec_mic_sw,
        cap_status_lbl,
        open_cap_dir_btn,
        rec_cfg,
    }
}
