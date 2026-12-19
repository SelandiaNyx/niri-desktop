//! Domain 2 Submodule (Sub-tab 2 `"scene-controls"`) — Display Fit Adaptation, Focal Alignment,
//! Zoom, Playback Speed, Audio Volume/Mute, Dynamic Scene Layer/FPS, and `project.json` Editor
//! (`wallpapers-display-fit` + `wallpapers-scene`).
//!
//! - **What this file owns**:
//!   - Card `"wallpapers-display-fit"`: Global `WallpaperFitMode` pills (`Auto`, `Contain`, `Cover`,
//!     `Stretch`, `Center`), horizontal/vertical focal alignment sliders (`-100%..+100%`), zoom scale
//!     (`50%..250%`), `Reset Center` button, and blurred ambient letterbox fill switch.
//!   - Card `"wallpapers-scene"`: Render layer (`Bottom (X-Ray Input)` vs `Background`), target FPS
//!     (`30..160`), playback speed (`0.25x..2.00x`), wallpaper audio volume/mute (bidirectionally
//!     synced with Sub-tab 3), mouse/parallax/particles toggles, and interactive `project.json`
//!     property editor (`bool`, `slider`, `combo`, `color`, `textinput`) + `Reset Scene Props`.
//! - **Explicitly does NOT own**: Gallery thumbnail grid (`gallery.rs`), playlist queue
//!   (`playlist_schedule.rs`), or per-output assignment (`output_policies.rs`).
//! - **Fault-isolation & safety boundaries**: Uses debounced async persistence to `wallpaper.json`
//!   + `WallpaperReloadDisplay` IPC; caches last rendered `selected_key` so slider drags never
//!     recreate scene property widgets; marks dynamic scene labels/combos with `.nyx-user-content`.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use gtk4::prelude::*;
use selandia_design::tr;
use selandia_ipc::{DaemonRequest, IpcClient, UiLocale};
use selandia_sys::{
    ScenePropertyKind, WallpaperFitMode, WallpaperItem, WallpaperKind, parse_scene_properties,
};

use crate::domains::{
    DomainCoordinator, build_section_card, confirm_destructive, configure_ellipsize,
    make_pill_button, set_pill_active, set_pointer,
};
use crate::i18n_helpers::localize_wallpaper_title;
use crate::runtime::{StudioInitialData, StudioRuntime};

use super::{
    WallpaperDomainShared, build_fit_slider_card, build_toggle_subcard, fit_mode_label,
    fit_mode_tooltip, resolve_primary_output_info, set_flow_children_unfocusable,
    sync_audio_mute_visual,
};

pub(super) fn build_display_fit_card(
    runtime: &StudioRuntime,
    initial: &StudioInitialData,
    shared: &WallpaperDomainShared,
    loc: UiLocale,
) -> gtk4::Box {
    let primary_out_info =
        resolve_primary_output_info(&initial.niri_outputs, initial.primary_output_name.as_deref());

    let (fit_card, fit_actions, fit_body) = build_section_card(
        tr(loc, "画面适配与分辨率调节", "Display Fit & Resolution Adaptation"),
        Some(tr(
            loc,
            "针对不同显示器分辨率与横竖屏比例自动适配壁纸，避免裁切或显示不全；所有调节实时生效。",
            "Adapt wallpapers cleanly to any display resolution or orientation without cropping; all adjustments apply live.",
        )),
    );

    let out_badge_txt = match primary_out_info {
        Some((_, w, h, scale)) => match loc {
            UiLocale::ZhCn => format!("当前屏幕 {w}x{h} · {scale:.2}×"),
            UiLocale::EnUs => format!("Display {w}x{h} · {scale:.2}×"),
        },
        None => tr(loc, "自适应当前屏幕", "Adaptive Display").to_string(),
    };
    let out_res_badge = gtk4::Label::new(Some(&out_badge_txt));
    out_res_badge.add_css_class("nyx-badge");
    out_res_badge.add_css_class("nyx-tabular");
    fit_actions.append(&out_res_badge);

    let reset_fit_btn = gtk4::Button::with_label(tr(loc, "重置居中", "Reset Center"));
    reset_fit_btn.add_css_class("nyx-pill-btn");
    set_pointer(&reset_fit_btn);
    fit_actions.append(&reset_fit_btn);

    let init_disp = initial.wallpaper_state.display.clone();
    let init_mode = init_disp.fit_mode();

    let mode_row = gtk4::FlowBox::builder()
        .selection_mode(gtk4::SelectionMode::None)
        .min_children_per_line(1)
        .max_children_per_line(6)
        .column_spacing(6)
        .row_spacing(6)
        .homogeneous(false)
        .hexpand(true)
        .build();
    let mode_lbl = gtk4::Label::new(Some(tr(loc, "默认适配模式", "Default Fit Mode")));
    mode_lbl.add_css_class("nyx-nav-title");
    mode_lbl.set_valign(gtk4::Align::Center);
    mode_row.insert(&mode_lbl, -1);

    let global_mode_btns: Rc<RefCell<Vec<(WallpaperFitMode, gtk4::Button)>>> =
        Rc::new(RefCell::new(Vec::new()));
    for mode in WallpaperFitMode::ALL {
        let btn = make_pill_button(fit_mode_label(mode, loc), mode == init_mode);
        btn.set_tooltip_text(Some(fit_mode_tooltip(mode, loc)));
        mode_row.insert(&btn, -1);
        global_mode_btns.borrow_mut().push((mode, btn));
    }
    set_flow_children_unfocusable(&mode_row);
    fit_body.append(&mode_row);

    let mode_desc_lbl = gtk4::Label::new(Some(fit_mode_tooltip(init_mode, loc)));
    mode_desc_lbl.add_css_class("nyx-caption");
    mode_desc_lbl.set_halign(gtk4::Align::Start);
    mode_desc_lbl.set_wrap(true);
    mode_desc_lbl.set_xalign(0.0);
    fit_body.append(&mode_desc_lbl);

    let global_sliders_hint = gtk4::Label::new(Some(tr(
        loc,
        "下方位置与缩放滑块作用于全部壁纸：",
        "Applies to all wallpapers (global position & zoom):",
    )));
    global_sliders_hint.add_css_class("nyx-caption");
    global_sliders_hint.set_halign(gtk4::Align::Start);
    fit_body.append(&global_sliders_hint);

    let sliders_grid = gtk4::Grid::builder()
        .column_spacing(12)
        .row_spacing(8)
        .column_homogeneous(true)
        .hexpand(true)
        .build();

    let (ax_card, ax_scale, ax_val_lbl) = build_fit_slider_card(
        tr(loc, "水平位置（左 / 中 / 右）", "Horizontal Position"),
        -100.0,
        100.0,
        1.0,
        (init_disp.clamped_align_x() * 100.0).round(),
        format_signed_percent((init_disp.clamped_align_x() * 100.0).round() as i32),
    );
    ax_scale.add_mark(0.0, gtk4::PositionType::Bottom, Some("0%"));

    let (ay_card, ay_scale, ay_val_lbl) = build_fit_slider_card(
        tr(loc, "垂直位置（上 / 中 / 下）", "Vertical Position"),
        -100.0,
        100.0,
        1.0,
        (init_disp.clamped_align_y() * 100.0).round(),
        format_signed_percent((init_disp.clamped_align_y() * 100.0).round() as i32),
    );
    ay_scale.add_mark(0.0, gtk4::PositionType::Bottom, Some("0%"));

    let (zm_card, zm_scale, zm_val_lbl) = build_fit_slider_card(
        tr(loc, "画面缩放比例", "Zoom Scale"),
        50.0,
        250.0,
        5.0,
        (init_disp.clamped_zoom() * 100.0).round(),
        format!("{}%", (init_disp.clamped_zoom() * 100.0).round() as i32),
    );
    zm_scale.add_mark(100.0, gtk4::PositionType::Bottom, Some("100%"));

    sliders_grid.attach(&ax_card, 0, 0, 1, 1);
    sliders_grid.attach(&ay_card, 1, 0, 1, 1);
    sliders_grid.attach(&zm_card, 2, 0, 1, 1);
    fit_body.append(&sliders_grid);

    let blur_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
    blur_row.add_css_class("nyx-subcard");
    let blur_col = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
    blur_col.set_hexpand(true);
    let blur_title = gtk4::Label::new(Some(tr(
        loc,
        "留白区域模糊背景填充（静态壁纸）",
        "Blurred Ambient Fill for Letterbox Bars (Static)",
    )));
    blur_title.add_css_class("nyx-nav-title");
    blur_title.set_halign(gtk4::Align::Start);
    blur_title.set_wrap(true);
    blur_title.set_xalign(0.0);
    let blur_sub = gtk4::Label::new(Some(tr(
        loc,
        "当竖屏或非宽屏图片使用“完整显示 / 原始居中”时，用柔和 GPU 模糊延伸画面替代纯黑边。",
        "Fill exposed margins on portrait or non-16:9 images with a soft GPU-blurred backdrop instead of solid dark bars.",
    )));
    blur_sub.add_css_class("nyx-caption");
    blur_sub.set_halign(gtk4::Align::Start);
    blur_sub.set_wrap(true);
    blur_sub.set_xalign(0.0);
    blur_col.append(&blur_title);
    blur_col.append(&blur_sub);

    let blur_switch = gtk4::Switch::builder()
        .active(init_disp.blur_backdrop)
        .valign(gtk4::Align::Center)
        .build();
    blur_switch.update_relation(&[gtk4::accessible::Relation::LabelledBy(&[
        blur_title.upcast_ref(),
    ])]);
    blur_switch.set_tooltip_text(Some(tr(
        loc,
        "在非全屏比例壁纸两侧填充模糊背景替代纯黑边",
        "Fill non-16:9 margins with soft GPU-blurred backdrop instead of black bars",
    )));
    set_pointer(&blur_switch);
    blur_row.append(&blur_col);
    blur_row.append(&blur_switch);
    fit_body.append(&blur_row);

    // Debounced live display-prefs persister
    let display_sync_seq = Rc::new(Cell::new(0_u64));
    let persist_display_and_sync: Rc<dyn Fn(u64)> = {
        let rt = runtime.clone();
        let sh = shared.clone();
        let seq_ref = Rc::clone(&display_sync_seq);

        Rc::new(move |debounce_ms: u64| {
            if rt.read_only_mode {
                sh.notify_display_fit_changed();
                return;
            }
            let seq = seq_ref.get().wrapping_add(1);
            seq_ref.set(seq);
            let dispatch = {
                let rt_c = rt.clone();
                let st_c = Rc::clone(&sh.wp_state);
                let sh_c = sh.clone();
                move || {
                    sh_c.notify_display_fit_changed();
                    let (disp, wp_props) = {
                        let g = st_c.borrow();
                        (
                            g.display.clone(),
                            g.extra.get("wallpaper_properties").cloned(),
                        )
                    };
                    let ctrl = Arc::clone(&rt_c.wallpaper_ctrl);
                    let sock = rt_c.socket_path.clone();
                    rt_c.tokio_rt.spawn(async move {
                        {
                            let mut guard = ctrl.lock().await;
                            guard.state_mut().display = disp;
                            if let Some(props) = wp_props {
                                guard
                                    .state_mut()
                                    .extra
                                    .insert("wallpaper_properties".to_string(), props);
                            }
                            if let Err(err) = guard.save_state() {
                                tracing::warn!(%err, "failed saving wallpaper display fit state");
                            }
                        }
                        if let Err(err) = tokio::time::timeout(
                            Duration::from_millis(800),
                            IpcClient::send_oneshot(&sock, DaemonRequest::WallpaperReloadDisplay),
                        )
                        .await
                        .map_err(|_| "timeout".to_string())
                        .and_then(|r| r.map_err(|e| e.to_string()))
                        {
                            tracing::debug!(%err, "WallpaperReloadDisplay IPC after fit change failed");
                        }
                    });
                }
            };
            if debounce_ms == 0 {
                dispatch();
            } else {
                let seq_check = Rc::clone(&seq_ref);
                glib::timeout_add_local_once(Duration::from_millis(debounce_ms), move || {
                    if seq_check.get() == seq {
                        dispatch();
                    }
                });
            }
        })
    };

    for (mode, btn) in global_mode_btns.borrow().iter() {
        let target_mode = *mode;
        let all_m = Rc::clone(&global_mode_btns);
        let st_ref = Rc::clone(&shared.wp_state);
        let desc_lbl = mode_desc_lbl.clone();
        let sync_fn = Rc::clone(&persist_display_and_sync);
        btn.connect_clicked(move |_| {
            for (m, b) in all_m.borrow().iter() {
                set_pill_active(b, *m == target_mode);
            }
            st_ref.borrow_mut().display.mode = target_mode.as_str().to_string();
            desc_lbl.set_text(fit_mode_tooltip(target_mode, loc));
            sync_fn(0);
        });
    }

    let suppress_slider_sync = Rc::new(Cell::new(false));
    {
        let st_ref = Rc::clone(&shared.wp_state);
        let lbl = ax_val_lbl.clone();
        let sup = Rc::clone(&suppress_slider_sync);
        let sync_fn = Rc::clone(&persist_display_and_sync);
        ax_scale.connect_value_changed(move |sc| {
            let pct = sc.value().round().clamp(-100.0, 100.0);
            lbl.set_text(&format_signed_percent(pct as i32));
            if sup.get() {
                return;
            }
            st_ref.borrow_mut().display.align_x = pct / 100.0;
            sync_fn(50);
        });
    }
    {
        let st_ref = Rc::clone(&shared.wp_state);
        let lbl = ay_val_lbl.clone();
        let sup = Rc::clone(&suppress_slider_sync);
        let sync_fn = Rc::clone(&persist_display_and_sync);
        ay_scale.connect_value_changed(move |sc| {
            let pct = sc.value().round().clamp(-100.0, 100.0);
            lbl.set_text(&format_signed_percent(pct as i32));
            if sup.get() {
                return;
            }
            st_ref.borrow_mut().display.align_y = pct / 100.0;
            sync_fn(50);
        });
    }
    {
        let st_ref = Rc::clone(&shared.wp_state);
        let lbl = zm_val_lbl.clone();
        let sup = Rc::clone(&suppress_slider_sync);
        let sync_fn = Rc::clone(&persist_display_and_sync);
        zm_scale.connect_value_changed(move |sc| {
            let pct = sc.value().round().clamp(50.0, 250.0);
            lbl.set_text(&format!("{}%", pct as i32));
            if sup.get() {
                return;
            }
            st_ref.borrow_mut().display.zoom = pct / 100.0;
            sync_fn(50);
        });
    }
    {
        let st_ref = Rc::clone(&shared.wp_state);
        let sync_fn = Rc::clone(&persist_display_and_sync);
        blur_switch.connect_state_set(move |_, active| {
            st_ref.borrow_mut().display.blur_backdrop = active;
            sync_fn(0);
            glib::Propagation::Proceed
        });
    }
    {
        let st_ref = Rc::clone(&shared.wp_state);
        let sup = Rc::clone(&suppress_slider_sync);
        let ax_s = ax_scale;
        let ay_s = ay_scale;
        let zm_s = zm_scale;
        let ax_l = ax_val_lbl;
        let ay_l = ay_val_lbl;
        let zm_l = zm_val_lbl;
        let sync_fn = Rc::clone(&persist_display_and_sync);
        reset_fit_btn.connect_clicked(move |_| {
            sup.set(true);
            ax_s.set_value(0.0);
            ay_s.set_value(0.0);
            zm_s.set_value(100.0);
            ax_l.set_text("0%");
            ay_l.set_text("0%");
            zm_l.set_text("100%");
            sup.set(false);
            {
                let mut g = st_ref.borrow_mut();
                g.display.align_x = 0.0;
                g.display.align_y = 0.0;
                g.display.zoom = 1.0;
            }
            sync_fn(0);
        });
    }

    fit_card
}

pub(super) fn build_scene_engine_card(
    runtime: &StudioRuntime,
    initial: &StudioInitialData,
    coord: &DomainCoordinator,
    shared: &WallpaperDomainShared,
    loc: UiLocale,
) -> gtk4::Box {
    let (scene_card, scene_actions, scene_body) = build_section_card(
        tr(
            loc,
            "动态场景引擎、播放速率与交互属性",
            "Dynamic Scene Engine, Speed & Interactive Properties",
        ),
        Some(tr(
            loc,
            "调节视频与场景播放速率、音频音量、渲染层级与目标帧率，并自定义选中动态场景的交互属性。",
            "Adjust playback speed, wallpaper audio, rendering layer, FPS, and per-scene project.json interactive properties.",
        )),
    );

    let init_eng = initial.wallpaper_state.engine.clone();
    let init_layer_is_bottom = init_eng.sanitized_layer() == "bottom";
    let scene_layer_badge = gtk4::Label::new(Some(format_scene_layer_badge(
        init_layer_is_bottom,
        init_eng.mouse,
        loc,
    )));
    scene_layer_badge.add_css_class("nyx-badge");
    if init_layer_is_bottom && init_eng.mouse {
        scene_layer_badge.add_css_class("nyx-badge-accent");
    }
    scene_actions.append(&scene_layer_badge);

    let reset_scene_props_btn =
        gtk4::Button::with_label(tr(loc, "重置场景属性", "Reset Scene Props"));
    reset_scene_props_btn.add_css_class("nyx-action-danger");
    reset_scene_props_btn.set_visible(false);
    set_pointer(&reset_scene_props_btn);
    scene_actions.append(&reset_scene_props_btn);

    let lwe_installed = shared.backends.linux_wallpaperengine;
    if !lwe_installed {
        let preview_notice = gtk4::Label::new(Some(scene_preview_fallback_notice(loc)));
        preview_notice.add_css_class("nyx-badge");
        preview_notice.set_halign(gtk4::Align::Start);
        preview_notice.set_wrap(true);
        preview_notice.set_xalign(0.0);
        scene_body.append(&preview_notice);
    }

    // Layer toggle + FPS pills row
    let engine_top_row = gtk4::FlowBox::builder()
        .selection_mode(gtk4::SelectionMode::None)
        .min_children_per_line(1)
        .max_children_per_line(2)
        .column_spacing(12)
        .row_spacing(6)
        .homogeneous(false)
        .hexpand(true)
        .build();
    let layer_group = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    let layer_lbl = gtk4::Label::new(Some(tr(loc, "渲染层级", "Layer")));
    layer_lbl.add_css_class("nyx-caption");
    layer_group.append(&layer_lbl);

    let layer_bottom_btn = make_pill_button(
        tr(loc, "底部交互层（支持 X-Ray）", "Bottom (X-Ray Input)"),
        init_layer_is_bottom,
    );
    let layer_bg_btn = make_pill_button(
        tr(loc, "背景概览层", "Background (Overview)"),
        !init_layer_is_bottom,
    );
    layer_group.append(&layer_bottom_btn);
    layer_group.append(&layer_bg_btn);

    let fps_group = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    let fps_lbl = gtk4::Label::new(Some(tr(loc, "帧率上限", "Target FPS")));
    fps_lbl.add_css_class("nyx-caption");
    fps_group.append(&fps_lbl);

    let fps_choices: [u32; 5] = [30, 60, 120, 144, 160];
    let fps_btns: Rc<RefCell<Vec<(u32, gtk4::Button)>>> = Rc::new(RefCell::new(Vec::new()));
    for fps in fps_choices {
        let b = make_pill_button(&format!("{fps} FPS"), init_eng.fps == fps);
        b.add_css_class("nyx-tabular");
        fps_group.append(&b);
        fps_btns.borrow_mut().push((fps, b));
    }
    fps_group.set_sensitive(lwe_installed);
    layer_group.set_sensitive(lwe_installed || shared.backends.has_video_backend());
    engine_top_row.insert(&layer_group, -1);
    engine_top_row.insert(&fps_group, -1);
    set_flow_children_unfocusable(&engine_top_row);
    scene_body.append(&engine_top_row);

    // Playback Speed (0.25x..2.00x) + Wallpaper Audio Volume (0%..100%) & Mute
    let playback_audio_grid = gtk4::Grid::builder()
        .column_spacing(12)
        .row_spacing(8)
        .column_homogeneous(true)
        .hexpand(true)
        .build();

    let init_speed = if init_eng.speed.is_finite() {
        init_eng.speed.clamp(0.25, 2.0)
    } else {
        1.0
    };
    let (speed_card, speed_scale, speed_val_lbl) = build_fit_slider_card(
        tr(loc, "壁纸播放速率", "Playback Speed"),
        0.25,
        2.0,
        0.05,
        init_speed,
        format!("{init_speed:.2}×"),
    );
    speed_scale.add_mark(1.0, gtk4::PositionType::Bottom, Some("1.0×"));
    if let Some(top_row) = speed_card.first_child()
        && let Ok(top_box) = top_row.downcast::<gtk4::Box>()
    {
        let reset_spd_btn = gtk4::Button::with_label(tr(loc, "重置", "Reset"));
        reset_spd_btn.add_css_class("nyx-pill-btn");
        set_pointer(&reset_spd_btn);
        let spd_s = speed_scale.clone();
        reset_spd_btn.connect_clicked(move |_| {
            spd_s.set_value(1.0);
        });
        top_box.append(&reset_spd_btn);
    }

    let init_audio = initial.wallpaper_state.audio.clone();
    let audio_card = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
    audio_card.add_css_class("nyx-subcard");
    audio_card.set_hexpand(true);
    let audio_top = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    let audio_title = gtk4::Label::new(Some(tr(loc, "壁纸音频音量", "Wallpaper Audio Volume")));
    audio_title.add_css_class("nyx-caption");
    audio_title.set_halign(gtk4::Align::Start);
    audio_title.set_hexpand(true);
    let audio_vol_lbl = gtk4::Label::new(Some(&format!("{}%", init_audio.volume.min(100))));
    audio_vol_lbl.add_css_class("nyx-badge");
    audio_vol_lbl.add_css_class("nyx-tabular");
    let audio_mute_lbl = gtk4::Label::new(Some(tr(loc, "静音", "Mute")));
    audio_mute_lbl.add_css_class("nyx-caption");
    let audio_mute_sw = gtk4::Switch::builder()
        .active(init_audio.muted)
        .valign(gtk4::Align::Center)
        .build();
    audio_mute_sw.update_relation(&[gtk4::accessible::Relation::LabelledBy(&[
        audio_mute_lbl.upcast_ref(),
    ])]);
    set_pointer(&audio_mute_sw);
    audio_top.append(&audio_title);
    audio_top.append(&audio_vol_lbl);
    audio_top.append(&audio_mute_lbl);
    audio_top.append(&audio_mute_sw);

    let audio_adj =
        gtk4::Adjustment::new(f64::from(init_audio.volume.min(100)), 0.0, 100.0, 5.0, 10.0, 0.0);
    let audio_scale = gtk4::Scale::new(gtk4::Orientation::Horizontal, Some(&audio_adj));
    audio_scale.add_css_class("nyx-tactile-slider");
    audio_scale.set_draw_value(false);
    audio_scale.set_hexpand(true);
    audio_scale.update_property(&[gtk4::accessible::Property::Label(tr(
        loc,
        "壁纸音频音量滑块",
        "Wallpaper audio volume slider",
    ))]);
    set_pointer(&audio_scale);
    sync_audio_mute_visual(&audio_scale, &audio_vol_lbl, init_audio.muted);
    audio_card.append(&audio_top);
    audio_card.append(&audio_scale);

    playback_audio_grid.attach(&speed_card, 0, 0, 1, 1);
    playback_audio_grid.attach(&audio_card, 1, 0, 1, 1);
    scene_body.append(&playback_audio_grid);

    // Interactive switches: Mouse (X-Ray / eye tracking), Parallax, Particles
    let eng_switches_grid = gtk4::Grid::builder()
        .column_spacing(10)
        .row_spacing(8)
        .column_homogeneous(true)
        .hexpand(true)
        .build();

    let (mouse_card, mouse_switch) = build_toggle_subcard(
        tr(loc, "鼠标交互（X-Ray / 眼动）", "Mouse Input (X-Ray / Eye)"),
        tr(
            loc,
            "将桌面光标坐标传递给动态场景",
            "Forward pointer motion to live scenes",
        ),
        init_eng.mouse,
    );
    let (parallax_card, parallax_switch) = build_toggle_subcard(
        tr(loc, "视差效果", "Depth Parallax"),
        tr(
            loc,
            "随光标轻微平移多层景深画面",
            "Shift depth layers with cursor offset",
        ),
        init_eng.parallax,
    );
    let (particles_card, particles_switch) = build_toggle_subcard(
        tr(loc, "粒子特效", "Particle Effects"),
        tr(
            loc,
            "渲染花瓣、光点、雪花等动态粒子",
            "Render petals, glow dust, and snow particles",
        ),
        init_eng.particles,
    );
    eng_switches_grid.attach(&mouse_card, 0, 0, 1, 1);
    eng_switches_grid.attach(&parallax_card, 1, 0, 1, 1);
    eng_switches_grid.attach(&particles_card, 2, 0, 1, 1);
    eng_switches_grid.set_sensitive(lwe_installed);
    scene_body.append(&eng_switches_grid);

    // Per-scene dynamic `project.json` properties container
    let scene_props_hdr_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    let scene_props_hdr = gtk4::Label::new(Some(tr(
        loc,
        "当前选中场景自定义属性",
        "Selected Scene Properties",
    )));
    scene_props_hdr.add_css_class("nyx-nav-title");
    scene_props_hdr.set_halign(gtk4::Align::Start);
    scene_props_hdr_row.append(&scene_props_hdr);

    let scene_props_item_badge = gtk4::Label::new(None);
    scene_props_item_badge.add_css_class("nyx-badge");
    scene_props_item_badge.add_css_class("nyx-user-content");
    scene_props_item_badge.set_visible(false);
    scene_props_hdr_row.append(&scene_props_item_badge);
    scene_body.append(&scene_props_hdr_row);

    let scene_props_box = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    scene_props_box.set_hexpand(true);
    scene_props_box.set_sensitive(lwe_installed);
    scene_body.append(&scene_props_box);

    // Debounced live scene-engine & `scene_properties` persister + IPC reload
    let scene_sync_seq = Rc::new(Cell::new(0_u64));
    let persist_scene_and_sync: Rc<dyn Fn(u64)> = {
        let rt = runtime.clone();
        let st_ref = Rc::clone(&shared.wp_state);
        let seq_ref = Rc::clone(&scene_sync_seq);
        let layer_badge = scene_layer_badge.clone();

        Rc::new(move |debounce_ms: u64| {
            {
                let g = st_ref.borrow();
                let is_bottom = g.engine.sanitized_layer() == "bottom";
                layer_badge.set_text(format_scene_layer_badge(is_bottom, g.engine.mouse, loc));
                if is_bottom && g.engine.mouse {
                    layer_badge.add_css_class("nyx-badge-accent");
                } else {
                    layer_badge.remove_css_class("nyx-badge-accent");
                }
            }
            if rt.read_only_mode {
                return;
            }
            let seq = seq_ref.get().wrapping_add(1);
            seq_ref.set(seq);
            let dispatch = {
                let rt_c = rt.clone();
                let st_c = Rc::clone(&st_ref);
                move || {
                    let (eng, sc_props) = {
                        let g = st_c.borrow();
                        (g.engine.clone(), g.extra.get("scene_properties").cloned())
                    };
                    let ctrl = Arc::clone(&rt_c.wallpaper_ctrl);
                    let sock = rt_c.socket_path.clone();
                    rt_c.tokio_rt.spawn(async move {
                        {
                            let mut guard = ctrl.lock().await;
                            let target_eng = &mut guard.state_mut().engine;
                            target_eng.layer = eng.layer;
                            target_eng.fps = eng.fps;
                            target_eng.speed = eng.speed;
                            target_eng.mouse = eng.mouse;
                            target_eng.parallax = eng.parallax;
                            target_eng.particles = eng.particles;
                            if let Some(sp) = sc_props {
                                guard
                                    .state_mut()
                                    .extra
                                    .insert("scene_properties".to_string(), sp);
                            } else {
                                guard.state_mut().extra.remove("scene_properties");
                            }
                            if let Err(err) = guard.save_state() {
                                tracing::warn!(%err, "failed saving scene engine properties");
                            }
                        }
                        let _ = tokio::time::timeout(
                            Duration::from_millis(900),
                            IpcClient::send_oneshot(&sock, DaemonRequest::WallpaperReloadDisplay),
                        )
                        .await;
                    });
                }
            };
            if debounce_ms == 0 {
                dispatch();
            } else {
                let seq_check = Rc::clone(&seq_ref);
                glib::timeout_add_local_once(Duration::from_millis(debounce_ms), move || {
                    if seq_check.get() == seq {
                        dispatch();
                    }
                });
            }
        })
    };

    // Wire engine layer pills, FPS pills, speed slider, audio controls, and interactive switches
    {
        let st_ref = Rc::clone(&shared.wp_state);
        let b_bot = layer_bottom_btn.clone();
        let b_bg = layer_bg_btn.clone();
        let sync_fn = Rc::clone(&persist_scene_and_sync);
        layer_bottom_btn.connect_clicked(move |_| {
            set_pill_active(&b_bot, true);
            set_pill_active(&b_bg, false);
            st_ref.borrow_mut().engine.layer = "bottom".to_string();
            sync_fn(0);
        });
    }
    {
        let st_ref = Rc::clone(&shared.wp_state);
        let b_bot = layer_bottom_btn.clone();
        let b_bg = layer_bg_btn.clone();
        let sync_fn = Rc::clone(&persist_scene_and_sync);
        layer_bg_btn.connect_clicked(move |_| {
            set_pill_active(&b_bot, false);
            set_pill_active(&b_bg, true);
            st_ref.borrow_mut().engine.layer = "background".to_string();
            sync_fn(0);
        });
    }
    for (fps, btn) in fps_btns.borrow().iter() {
        let target_fps = *fps;
        let all_f = Rc::clone(&fps_btns);
        let st_ref = Rc::clone(&shared.wp_state);
        let sync_fn = Rc::clone(&persist_scene_and_sync);
        btn.connect_clicked(move |_| {
            for (f, b) in all_f.borrow().iter() {
                set_pill_active(b, *f == target_fps);
            }
            st_ref.borrow_mut().engine.fps = target_fps;
            sync_fn(0);
        });
    }
    {
        let st_ref = Rc::clone(&shared.wp_state);
        let lbl = speed_val_lbl;
        let sync_fn = Rc::clone(&persist_scene_and_sync);
        speed_scale.connect_value_changed(move |sc| {
            let spd = (sc.value().clamp(0.25, 2.0) * 20.0).round() / 20.0;
            lbl.set_text(&format!("{spd:.2}×"));
            st_ref.borrow_mut().engine.speed = spd;
            sync_fn(120);
        });
    }
    {
        let st_ref = Rc::clone(&shared.wp_state);
        let sync_fn = Rc::clone(&persist_scene_and_sync);
        mouse_switch.connect_state_set(move |_, active| {
            st_ref.borrow_mut().engine.mouse = active;
            sync_fn(0);
            glib::Propagation::Proceed
        });
    }
    {
        let st_ref = Rc::clone(&shared.wp_state);
        let sync_fn = Rc::clone(&persist_scene_and_sync);
        parallax_switch.connect_state_set(move |_, active| {
            st_ref.borrow_mut().engine.parallax = active;
            sync_fn(0);
            glib::Propagation::Proceed
        });
    }
    {
        let st_ref = Rc::clone(&shared.wp_state);
        let sync_fn = Rc::clone(&persist_scene_and_sync);
        particles_switch.connect_state_set(move |_, active| {
            st_ref.borrow_mut().engine.particles = active;
            sync_fn(0);
            glib::Propagation::Proceed
        });
    }

    // Audio Volume & Mute synced bidirectionally across Sub-tab 2 and Sub-tab 3
    let audio_debounce_seq = Rc::new(Cell::new(0_u64));
    let persist_audio_debounced: Rc<dyn Fn(u64)> = {
        let rt = runtime.clone();
        let st_ref = Rc::clone(&shared.wp_state);
        let seq_ref = Rc::clone(&audio_debounce_seq);

        Rc::new(move |delay_ms: u64| {
            let next_seq = seq_ref.get().wrapping_add(1);
            seq_ref.set(next_seq);
            let seq_check = Rc::clone(&seq_ref);
            let rt_c = rt.clone();
            let st_c = Rc::clone(&st_ref);
            glib::timeout_add_local_once(Duration::from_millis(delay_ms), move || {
                if seq_check.get() != next_seq || rt_c.read_only_mode {
                    return;
                }
                let audio_snap = st_c.borrow().audio.clone();
                let ctrl = Arc::clone(&rt_c.wallpaper_ctrl);
                let sock = rt_c.socket_path.clone();
                rt_c.tokio_rt.spawn(async move {
                    {
                        let mut guard = ctrl.lock().await;
                        guard.state_mut().audio = audio_snap;
                        if let Err(err) = guard.save_state() {
                            tracing::warn!(%err, "failed saving scene audio properties");
                        }
                    }
                    let _ = tokio::time::timeout(
                        Duration::from_millis(800),
                        IpcClient::send_oneshot(&sock, DaemonRequest::WallpaperReloadDisplay),
                    )
                    .await;
                });
            });
        })
    };
    {
        let sh = shared.clone();
        let lbl = audio_vol_lbl.clone();
        let sync_audio = Rc::clone(&persist_audio_debounced);
        audio_scale.connect_value_changed(move |sc| {
            let vol = sc.value().round().clamp(0.0, 100.0) as u8;
            lbl.set_text(&format!("{vol}%"));
            if sh.suppress_audio_feedback.get() {
                return;
            }
            let muted = {
                let mut g = sh.wp_state.borrow_mut();
                g.audio.volume = vol;
                g.audio.muted
            };
            sh.notify_audio_changed(vol, muted);
            sync_audio(150);
        });
    }
    {
        let sh = shared.clone();
        let sync_audio = Rc::clone(&persist_audio_debounced);
        let scale_c = audio_scale.clone();
        let lbl_c = audio_vol_lbl.clone();
        audio_mute_sw.connect_state_set(move |_, active| {
            sync_audio_mute_visual(&scale_c, &lbl_c, active);
            if sh.suppress_audio_feedback.get() {
                return glib::Propagation::Proceed;
            }
            let vol = {
                let mut g = sh.wp_state.borrow_mut();
                g.audio.muted = active;
                g.audio.volume
            };
            sh.notify_audio_changed(vol, active);
            sync_audio(0);
            glib::Propagation::Proceed
        });
    }
    {
        let scale_c = audio_scale;
        let lbl_c = audio_vol_lbl;
        let sw_c = audio_mute_sw;
        shared.on_audio_changed(Rc::new(move |vol: u8, muted: bool| {
            scale_c.set_value(f64::from(vol.min(100)));
            lbl_c.set_text(&format!("{}%", vol.min(100)));
            sw_c.set_active(muted);
            sync_audio_mute_visual(&scale_c, &lbl_c, muted);
        }));
    }

    // Track last rendered scene key so display/fit slider drags do not recreate scene widgets.
    let rendered_scene_key: Rc<RefCell<Option<String>>> = Rc::new(RefCell::new(None));
    let props_load_seq = Rc::new(Cell::new(0_u64));
    type ScenePropsRebuilder = Rc<dyn Fn(Option<(&WallpaperItem, &str)>, bool)>;
    let rebuild_scene_props: ScenePropsRebuilder = {
        let rt_p = runtime.clone();
        let coord_p = coord.clone();
        let st_ref = Rc::clone(&shared.wp_state);
        let box_w = scene_props_box;
        let item_badge = scene_props_item_badge;
        let reset_btn = reset_scene_props_btn.clone();
        let cache_key = Rc::clone(&rendered_scene_key);
        let seq_ref = Rc::clone(&props_load_seq);
        let sync_fn = Rc::clone(&persist_scene_and_sync);

        Rc::new(move |selected: Option<(&WallpaperItem, &str)>, force: bool| {
            let next_key = selected.map(|(it, _)| it.canonical_key.clone());
            if !force && *cache_key.borrow() == next_key {
                return;
            }
            *cache_key.borrow_mut() = next_key;
            let seq = seq_ref.get().wrapping_add(1);
            seq_ref.set(seq);

            while let Some(child) = box_w.first_child() {
                box_w.remove(&child);
            }

            let Some((item, display_title)) = selected else {
                item_badge.set_visible(false);
                reset_btn.set_visible(false);
                let hint = gtk4::Label::new(Some(tr(
                    loc,
                    "请在“壁纸画廊”子页面中选择一张动态场景壁纸以查看和调节属性。",
                    "Select a dynamic scene wallpaper in the Gallery sub-tab to inspect and adjust properties.",
                )));
                hint.add_css_class("nyx-caption");
                hint.set_halign(gtk4::Align::Start);
                hint.set_wrap(true);
                hint.set_xalign(0.0);
                box_w.append(&hint);
                return;
            };

            if !matches!(item.kind, WallpaperKind::Scene | WallpaperKind::Web) {
                item_badge.set_visible(false);
                reset_btn.set_visible(false);
                let hint = gtk4::Label::new(Some(tr(
                    loc,
                    "当前选中的是静态图片或视频壁纸；选中任意动态场景后，将在此显示 X-Ray、差分、眼动与滑块等专属属性。",
                    "Selected item is a static image or video; pick any dynamic scene to adjust X-Ray, variants, eye tracking, and sliders.",
                )));
                hint.add_css_class("nyx-caption");
                hint.set_halign(gtk4::Align::Start);
                hint.set_wrap(true);
                hint.set_xalign(0.0);
                box_w.append(&hint);
                return;
            }

            item_badge.set_text(display_title);
            item_badge.set_visible(true);
            let proj_dir = item
                .project_dir
                .as_deref()
                .unwrap_or(item.media_path.as_path())
                .to_path_buf();
            let canonical_key = item.canonical_key.clone();
            let seq_chk = Rc::clone(&seq_ref);
            let box_w = box_w.clone();
            let reset_btn = reset_btn.clone();
            let st_ref = Rc::clone(&st_ref);
            let sync_fn = Rc::clone(&sync_fn);

            // Parse `project.json` off the GTK main thread; discard stale results via `seq_chk`.
            coord_p.spawn_scoped(
                &rt_p,
                async move {
                    tokio::task::spawn_blocking(move || parse_scene_properties(&proj_dir))
                        .await
                        .unwrap_or_default()
                },
                move |defs| {
                    if seq_chk.get() != seq {
                        return;
                    }
                    while let Some(child) = box_w.first_child() {
                        box_w.remove(&child);
                    }
                    if defs.is_empty() {
                        reset_btn.set_visible(false);
                        let hint = gtk4::Label::new(Some(tr(
                            loc,
                            "此动态场景未声明额外自定义属性（仍支持上方的底部交互层、鼠标、视差与粒子开关）。",
                            "This scene declares no extra custom properties (layer, mouse, parallax, and particle toggles above still apply).",
                        )));
                        hint.add_css_class("nyx-caption");
                        hint.set_halign(gtk4::Align::Start);
                        hint.set_wrap(true);
                        hint.set_xalign(0.0);
                        box_w.append(&hint);
                        return;
                    }

                    reset_btn.set_visible(true);
                    let grid = gtk4::Grid::builder()
                        .column_spacing(10)
                        .row_spacing(8)
                        .column_homogeneous(true)
                        .hexpand(true)
                        .build();
                    let mut row_idx: i32 = 0;
                    let mut col_idx: i32 = 0;

            for def in defs {
                let saved_val = st_ref.borrow().scene_property_value(&canonical_key, &def.key);
                let is_scheme = def.key == "schemecolor";
                let label_text: String = if is_scheme {
                    tr(loc, "配色方案", "Scheme Color").to_string()
                } else {
                    def.label.clone()
                };

                let (widget, span_full) = match def.kind {
                    ScenePropertyKind::Bool { default } => {
                        let active = saved_val.as_deref().map_or(default, |s| {
                            matches!(s.trim().to_ascii_lowercase().as_str(), "1" | "true" | "yes")
                        });
                        let card = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
                        card.add_css_class("nyx-subcard");
                        card.set_hexpand(true);
                        let lbl = gtk4::Label::new(Some(&label_text));
                        lbl.add_css_class("nyx-nav-title");
                        if !is_scheme {
                            lbl.add_css_class("nyx-user-content");
                        }
                        lbl.set_halign(gtk4::Align::Start);
                        lbl.set_hexpand(true);
                        configure_ellipsize(&lbl, 26);
                        lbl.set_tooltip_text(Some(&label_text));
                        let sw = gtk4::Switch::builder()
                            .active(active)
                            .valign(gtk4::Align::Center)
                            .build();
                        sw.update_relation(&[gtk4::accessible::Relation::LabelledBy(&[
                            lbl.upcast_ref(),
                        ])]);
                        set_pointer(&sw);
                        let st_c = Rc::clone(&st_ref);
                        let ck = canonical_key.clone();
                        let pk = def.key.clone();
                        let sync_c = Rc::clone(&sync_fn);
                        sw.connect_state_set(move |_, is_on| {
                            st_c.borrow_mut().set_scene_property(
                                &ck,
                                &pk,
                                if is_on { "1" } else { "0" },
                            );
                            sync_c(0);
                            glib::Propagation::Proceed
                        });
                        card.append(&lbl);
                        card.append(&sw);
                        (card, false)
                    }
                    ScenePropertyKind::Slider {
                        default,
                        min,
                        max,
                        step,
                        precision,
                    } => {
                        let cur = saved_val
                            .as_deref()
                            .and_then(|s| s.trim().parse::<f64>().ok())
                            .filter(|v| v.is_finite())
                            .unwrap_or(default)
                            .clamp(min, max);
                        let prec = usize::from(precision);
                        let safe_step = if step.is_finite() && step > 0.0 {
                            step
                        } else {
                            10_f64.powi(-(prec.min(4) as i32))
                        };
                        let safe_max = max.max(min + safe_step);
                        let (card, scale, val_lbl) = build_fit_slider_card(
                            &label_text,
                            min,
                            safe_max,
                            safe_step,
                            cur,
                            format!("{cur:.prec$}"),
                        );
                        if !is_scheme
                            && let Some(top_row) = card.first_child()
                            && let Some(lbl_w) = top_row.first_child()
                        {
                            lbl_w.add_css_class("nyx-user-content");
                        }
                        let st_c = Rc::clone(&st_ref);
                        let ck = canonical_key.clone();
                        let pk = def.key.clone();
                        let sync_c = Rc::clone(&sync_fn);
                        scale.connect_value_changed(move |sc| {
                            let v = sc.value().clamp(min, max);
                            let formatted = format_scene_slider_value(v, prec);
                            val_lbl.set_text(&formatted);
                            st_c.borrow_mut().set_scene_property(&ck, &pk, &formatted);
                            sync_c(180);
                        });
                        (card, false)
                    }
                    ScenePropertyKind::Combo { default, options } => {
                        let cur = saved_val.unwrap_or(default);
                        let card = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
                        card.add_css_class("nyx-subcard");
                        card.set_hexpand(true);
                        let lbl = gtk4::Label::new(Some(&label_text));
                        lbl.add_css_class("nyx-nav-title");
                        if !is_scheme {
                            lbl.add_css_class("nyx-user-content");
                        }
                        lbl.set_halign(gtk4::Align::Start);
                        card.append(&lbl);

                        let flow_opts = gtk4::FlowBox::builder()
                            .selection_mode(gtk4::SelectionMode::None)
                            .column_spacing(6)
                            .row_spacing(6)
                            .max_children_per_line(8)
                            .min_children_per_line(2)
                            .hexpand(true)
                            .build();
                        let opt_btns: Rc<RefCell<Vec<(String, gtk4::Button)>>> =
                            Rc::new(RefCell::new(Vec::new()));
                        for opt in options {
                            let b = make_pill_button(&opt.label, opt.value == cur);
                            b.add_css_class("nyx-user-content");
                            b.set_tooltip_text(Some(&opt.value));
                            flow_opts.insert(&b, -1);
                            opt_btns.borrow_mut().push((opt.value, b));
                        }
                        for (val_str, btn) in opt_btns.borrow().iter() {
                            let target_val = val_str.clone();
                            let all_b = Rc::clone(&opt_btns);
                            let st_c = Rc::clone(&st_ref);
                            let ck = canonical_key.clone();
                            let pk = def.key.clone();
                            let sync_c = Rc::clone(&sync_fn);
                            btn.connect_clicked(move |_| {
                                for (v, b) in all_b.borrow().iter() {
                                    set_pill_active(b, v == &target_val);
                                }
                                st_c.borrow_mut()
                                    .set_scene_property(&ck, &pk, &target_val);
                                sync_c(0);
                            });
                        }
                        card.append(&flow_opts);
                        (card, true)
                    }
                    ScenePropertyKind::Color { default } => {
                        let cur = saved_val.unwrap_or(default);
                        let card = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
                        card.add_css_class("nyx-subcard");
                        card.set_hexpand(true);

                        let rgb_state = Rc::new(Cell::new(parse_lwe_rgb_tuple(&cur)));
                        let swatch = gtk4::DrawingArea::new();
                        swatch.set_content_width(18);
                        swatch.set_content_height(18);
                        swatch.set_valign(gtk4::Align::Center);
                        let rgb_draw = Rc::clone(&rgb_state);
                        swatch.set_draw_func(move |_, cr, w, h| {
                            let (r, g, b) = rgb_draw.get();
                            cr.set_source_rgb(r, g, b);
                            cr.rectangle(0.0, 0.0, f64::from(w), f64::from(h));
                            let _ = cr.fill();
                        });

                        let lbl = gtk4::Label::new(Some(&label_text));
                        lbl.add_css_class("nyx-caption");
                        if !is_scheme {
                            lbl.add_css_class("nyx-user-content");
                        }
                        lbl.set_halign(gtk4::Align::Start);
                        configure_ellipsize(&lbl, 18);

                        let entry = gtk4::Entry::builder()
                            .text(&cur)
                            .hexpand(true)
                            .max_width_chars(22)
                            .placeholder_text(tr(
                                loc,
                                "0.22 0.77 0.73 或十六进制色值",
                                "0.22 0.77 0.73 or hex",
                            ))
                            .build();
                        entry.add_css_class("nyx-user-content");
                        entry.add_css_class("nyx-tabular");
                        entry.set_tooltip_text(Some(tr(
                            loc,
                            "支持 0~1 三元组、0~255 三元组或十六进制色值",
                            "Accepts 0..1 RGB, 0..255 RGB, or hex color",
                        )));

                        let apply_btn = gtk4::Button::with_label(tr(loc, "应用", "Apply"));
                        apply_btn.add_css_class("nyx-pill-btn");
                        set_pointer(&apply_btn);

                        {
                            let sw_live = swatch.clone();
                            let rgb_live = Rc::clone(&rgb_state);
                            let apply_live = apply_btn.clone();
                            entry.connect_changed(move |e| {
                                if let Some(parsed) = parse_lwe_rgb_tuple_strict(&e.text()) {
                                    e.remove_css_class("error");
                                    apply_live.set_sensitive(true);
                                    rgb_live.set(parsed);
                                    sw_live.queue_draw();
                                } else {
                                    e.add_css_class("error");
                                    apply_live.set_sensitive(false);
                                }
                            });
                        }

                        let commit_color = {
                            let entry_c = entry.clone();
                            let sw_c = swatch.clone();
                            let rgb_c = Rc::clone(&rgb_state);
                            let st_c = Rc::clone(&st_ref);
                            let ck = canonical_key.clone();
                            let pk = def.key.clone();
                            let sync_c = Rc::clone(&sync_fn);
                            Rc::new(move || {
                                let Some((r, g, b)) = parse_lwe_rgb_tuple_strict(&entry_c.text())
                                else {
                                    entry_c.add_css_class("error");
                                    return;
                                };
                                entry_c.remove_css_class("error");
                                let norm = format!("{r:.4} {g:.4} {b:.4}");
                                rgb_c.set((r, g, b));
                                entry_c.set_text(&norm);
                                sw_c.queue_draw();
                                st_c.borrow_mut().set_scene_property(&ck, &pk, &norm);
                                sync_c(0);
                            })
                        };
                        {
                            let c = Rc::clone(&commit_color);
                            apply_btn.connect_clicked(move |_| c());
                        }
                        {
                            let c = Rc::clone(&commit_color);
                            let apply_act = apply_btn.clone();
                            entry.connect_activate(move |_| {
                                if apply_act.is_sensitive() {
                                    c();
                                }
                            });
                        }

                        card.append(&swatch);
                        card.append(&lbl);
                        card.append(&entry);
                        card.append(&apply_btn);
                        (card, false)
                    }
                    ScenePropertyKind::Text { default } => {
                        let cur = saved_val.unwrap_or(default);
                        let card = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
                        card.add_css_class("nyx-subcard");
                        card.set_hexpand(true);
                        let lbl = gtk4::Label::new(Some(&label_text));
                        lbl.add_css_class("nyx-caption");
                        lbl.add_css_class("nyx-user-content");
                        configure_ellipsize(&lbl, 18);
                        let entry = gtk4::Entry::builder().text(&cur).hexpand(true).build();
                        entry.add_css_class("nyx-user-content");
                        let apply_btn = gtk4::Button::with_label(tr(loc, "应用", "Apply"));
                        apply_btn.add_css_class("nyx-pill-btn");
                        set_pointer(&apply_btn);
                        let commit_txt = {
                            let entry_c = entry.clone();
                            let st_c = Rc::clone(&st_ref);
                            let ck = canonical_key.clone();
                            let pk = def.key.clone();
                            let sync_c = Rc::clone(&sync_fn);
                            Rc::new(move || {
                                let txt = entry_c.text().to_string();
                                st_c.borrow_mut().set_scene_property(&ck, &pk, &txt);
                                sync_c(0);
                            })
                        };
                        {
                            let c = Rc::clone(&commit_txt);
                            apply_btn.connect_clicked(move |_| c());
                        }
                        {
                            let c = Rc::clone(&commit_txt);
                            entry.connect_activate(move |_| c());
                        }
                        card.append(&lbl);
                        card.append(&entry);
                        card.append(&apply_btn);
                        (card, true)
                    }
                };

                if span_full {
                    if col_idx > 0 {
                        row_idx += 1;
                        col_idx = 0;
                    }
                    grid.attach(&widget, 0, row_idx, 2, 1);
                    row_idx += 1;
                } else {
                    grid.attach(&widget, col_idx, row_idx, 1, 1);
                    col_idx += 1;
                    if col_idx >= 2 {
                        col_idx = 0;
                        row_idx += 1;
                    }
                }
            }
            box_w.append(&grid);
                },
            );
        })
    };

    // Rebuild scene properties whenever Gallery selection changes
    {
        let sh = shared.clone();
        let reb_props = Rc::clone(&rebuild_scene_props);
        shared.on_selection_changed(Rc::new(move || {
            let sel = sh.selected_key.borrow().clone();
            let items = sh.library_items.borrow();
            let found = sel.as_deref().and_then(|k| {
                items.iter().enumerate().find(|(_, it)| {
                    it.canonical_key == k || it.media_path.to_string_lossy() == k
                })
            });
            if let Some((idx, it)) = found {
                let title = localize_wallpaper_title(it, idx, loc);
                reb_props(Some((it, &title)), false);
            } else {
                reb_props(None, false);
            }
        }));
    }

    // Wire `Reset Scene Props`
    {
        let sh = shared.clone();
        let reb_props = Rc::clone(&rebuild_scene_props);
        let sync_fn = Rc::clone(&persist_scene_and_sync);
        let coord_c = coord.clone();
        reset_scene_props_btn.connect_clicked(move |btn| {
            let Some(key) = sh.selected_key.borrow().clone() else {
                return;
            };
            let lib_c = Rc::clone(&sh.library_items);
            let st_c = Rc::clone(&sh.wp_state);
            let reb_c = Rc::clone(&reb_props);
            let sync_c = Rc::clone(&sync_fn);
            let coord_done = coord_c.clone();
            confirm_destructive(
                Some(btn),
                tr(loc, "重置场景属性？", "Reset Scene Properties?"),
                tr(
                    loc,
                    "这将清除当前动态场景的所有自定义滑块、开关与颜色覆盖，恢复默认参数。",
                    "This clears all customized sliders, toggles, and colors for the selected scene.",
                ),
                tr(loc, "重置属性", "Reset Props"),
                move || {
                    st_c.borrow_mut().reset_scene_properties(&key);
                    let items = lib_c.borrow();
                    let found = items.iter().enumerate().find(|(_, it)| {
                        it.canonical_key == key || it.media_path.to_string_lossy() == key
                    });
                    if let Some((idx, it)) = found {
                        let title = localize_wallpaper_title(it, idx, loc);
                        reb_c(Some((it, &title)), true);
                    }
                    sync_c(0);
                    coord_done.toast(tr(
                        loc,
                        "已恢复当前动态场景的默认属性。",
                        "Scene properties reset to defaults.",
                    ));
                },
            );
        });
    }

    scene_card
}

fn format_scene_layer_badge(is_bottom: bool, mouse_on: bool, locale: UiLocale) -> &'static str {
    match (is_bottom, mouse_on, locale) {
        (true, true, UiLocale::ZhCn) => "底部交互层 · X-Ray 鼠标可用",
        (true, false, UiLocale::ZhCn) => "底部交互层 · 鼠标交互已关闭",
        (false, _, UiLocale::ZhCn) => "背景概览层 · 不接收桌面鼠标",
        (true, true, UiLocale::EnUs) => "Bottom Layer · X-Ray Active",
        (true, false, UiLocale::EnUs) => "Bottom Layer · Mouse Disabled",
        (false, _, UiLocale::EnUs) => "Background Layer · No Pointer",
    }
}

fn format_scene_slider_value(v: f64, precision: usize) -> String {
    if precision == 0 {
        format!("{}", v.round() as i64)
    } else {
        let s = format!("{v:.precision$}");
        let trimmed = s.trim_end_matches('0').trim_end_matches('.');
        if trimmed.is_empty() || trimmed == "-0" {
            "0".to_string()
        } else {
            trimmed.to_string()
        }
    }
}

fn parse_lwe_rgb_tuple_strict(raw: &str) -> Option<(f64, f64, f64)> {
    let trimmed = raw.trim();
    if let Some(hex) = trimmed.strip_prefix('#') {
        if hex.len() == 6 && hex.chars().all(|c| c.is_ascii_hexdigit()) {
            let r = u8::from_str_radix(&hex[0..2], 16).ok()?;
            let g = u8::from_str_radix(&hex[2..4], 16).ok()?;
            let b = u8::from_str_radix(&hex[4..6], 16).ok()?;
            return Some((
                f64::from(r) / 255.0,
                f64::from(g) / 255.0,
                f64::from(b) / 255.0,
            ));
        }
        return None;
    }
    let parts: Vec<f64> = trimmed
        .split(|c: char| c.is_whitespace() || c == ',')
        .filter(|s| !s.is_empty())
        .map(|s| s.parse::<f64>().ok())
        .collect::<Option<Vec<f64>>>()?;
    if parts.len() != 3 || !parts.iter().all(|v| v.is_finite() && *v >= 0.0 && *v <= 255.0) {
        return None;
    }
    let (mut r, mut g, mut b) = (parts[0], parts[1], parts[2]);
    if r > 1.0 || g > 1.0 || b > 1.0 {
        r /= 255.0;
        g /= 255.0;
        b /= 255.0;
    }
    Some((r.clamp(0.0, 1.0), g.clamp(0.0, 1.0), b.clamp(0.0, 1.0)))
}

fn parse_lwe_rgb_tuple(raw: &str) -> (f64, f64, f64) {
    parse_lwe_rgb_tuple_strict(raw).unwrap_or((0.5, 0.6, 0.8))
}

fn format_signed_percent(pct: i32) -> String {
    if pct > 0 {
        format!("+{pct}%")
    } else {
        format!("{pct}%")
    }
}

fn scene_preview_fallback_notice(locale: UiLocale) -> &'static str {
    tr(
        locale,
        "创意工坊动态场景当前自动以高清静态预览图展示；高清视频壁纸由原生 selandia-wallpaperd 硬件加速驱动。",
        "Workshop scene items gracefully use static preview fallback; video wallpapers run on the native selandia-wallpaperd GPU daemon.",
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scene_fallback_fit_copy_and_rgb_parsing_are_strict() {
        for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
            let d_loc = match loc {
                UiLocale::ZhCn => selandia_design::UiLocale::ZhCn,
                UiLocale::EnUs => selandia_design::UiLocale::EnUs,
            };
            let notice = scene_preview_fallback_notice(loc);
            assert_eq!(
                selandia_design::validate_single_language_copy(d_loc, notice),
                Ok(())
            );
            assert!(!notice.contains("paru") && !notice.contains("linux-wallpaperengine-git"));
            for mode in WallpaperFitMode::ALL {
                assert_eq!(
                    selandia_design::validate_single_language_copy(
                        d_loc,
                        fit_mode_label(mode, loc)
                    ),
                    Ok(())
                );
                assert_eq!(
                    selandia_design::validate_single_language_copy(
                        d_loc,
                        fit_mode_tooltip(mode, loc)
                    ),
                    Ok(())
                );
            }
        }

        assert!(parse_lwe_rgb_tuple_strict("#39c5bb").is_some());
        assert_eq!(parse_lwe_rgb_tuple_strict("0.5 0.5 1.0"), Some((0.5, 0.5, 1.0)));
        assert_eq!(parse_lwe_rgb_tuple_strict("255, 0, 0"), Some((1.0, 0.0, 0.0)));
        assert_eq!(parse_lwe_rgb_tuple_strict("bad-color"), None);
        assert_eq!(format_scene_slider_value(1.500, 2), "1.5");
        assert_eq!(format_signed_percent(25), "+25%");
    }
}
