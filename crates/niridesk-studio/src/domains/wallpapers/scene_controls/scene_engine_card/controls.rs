//! GTK widget builders for the `"wallpapers-scene"` card body.
//!
//! - **What this file owns**: Constructing the render-layer & FPS segmented list, playback speed
//!   and wallpaper audio volume/mute cards, interactive toggle list (mouse/parallax/particles),
//!   and the empty dynamic `project.json` properties container.
//! - **Explicitly does NOT touch**: Debounced persistence (`persistence.rs`) or cross-widget
//!   signal wiring and selection callbacks (`wiring.rs`), apart from the self-contained segmented
//!   control change callbacks and speed reset button.

use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;

use super::persistence::{
    SPEED_DEFAULT, SPEED_MAX, SPEED_MIN, clamp_playback_speed, layer_name_from_bottom,
};
use crate::domains::wallpapers::{
    WallpaperDomainShared, build_fit_slider_card, build_toggle_subcard, sync_audio_mute_visual,
};
use crate::domains::{build_group_label, build_list, build_list_row, build_segmented, set_pointer};
use crate::runtime::StudioInitialData;

/// Widget handles exposed to `wiring.rs` after building the card body.
pub(super) struct SceneEngineControls {
    pub(super) speed_scale: gtk4::Scale,
    pub(super) speed_val_lbl: gtk4::Label,
    pub(super) audio_scale: gtk4::Scale,
    pub(super) audio_vol_lbl: gtk4::Label,
    pub(super) audio_mute_sw: gtk4::Switch,
    pub(super) mouse_switch: gtk4::Switch,
    pub(super) parallax_switch: gtk4::Switch,
    pub(super) particles_switch: gtk4::Switch,
    pub(super) scene_props_box: gtk4::Box,
    pub(super) scene_props_item_badge: gtk4::Label,
}

/// Appends the engine controls, playback/audio grid, interactive switches, and dynamic property
/// host container into `scene_body`.
pub(super) fn build_scene_engine_controls(
    scene_body: &gtk4::Box,
    initial: &StudioInitialData,
    shared: &WallpaperDomainShared,
    persist_scene_and_sync: &Rc<dyn Fn(u64)>,
    loc: UiLocale,
) -> SceneEngineControls {
    let init_eng = initial.wallpaper_state.engine.clone();
    let init_layer_is_bottom = init_eng.sanitized_layer() == "bottom";

    // Borderless `.nd-list` for Render Layer + Target FPS segmented controls
    let engine_list = build_list();

    let layer_row = build_list_row(
        None,
        tr(loc, "渲染层级", "Render Layer"),
        Some(tr(
            loc,
            "底部交互层支持 X-Ray 光标交互，背景概览层在多工作区概览中保持显示。",
            "Bottom layer enables X-Ray pointer input; Background remains visible in Niri overview.",
        )),
        false,
    );
    let layer_opts: [(bool, &str, Option<&str>); 2] = [
        (
            true,
            tr(loc, "底部交互层", "Bottom"),
            Some(tr(loc, "支持 X-Ray 鼠标交互", "Enables X-Ray pointer input")),
        ),
        (
            false,
            tr(loc, "背景概览层", "Background"),
            Some(tr(loc, "在概览视图中常驻显示", "Visible during overview")),
        ),
    ];
    let layer_seg = {
        let st_ref = Rc::clone(&shared.wp_state);
        let sync_fn = Rc::clone(persist_scene_and_sync);
        build_segmented(&layer_opts, init_layer_is_bottom, move |is_bottom| {
            st_ref.borrow_mut().engine.layer = layer_name_from_bottom(is_bottom).to_string();
            sync_fn(0);
        })
    };
    layer_seg.set_sensitive(shared.backends.has_video_backend());
    layer_row.trailing.append(&layer_seg.container);
    engine_list.append(&layer_row.root);

    let fps_row = build_list_row(
        None,
        tr(loc, "目标帧率上限", "Target FPS Limit"),
        None,
        false,
    );
    let fps_choices: [u32; 5] = [30, 60, 120, 144, 160];
    let fps_labels: Vec<String> = fps_choices.iter().map(|f| format!("{f}")).collect();
    let fps_opts: Vec<(u32, &str, Option<&str>)> = fps_choices
        .iter()
        .zip(fps_labels.iter())
        .map(|(&f, l)| (f, l.as_str(), None))
        .collect();
    let fps_seg = {
        let st_ref = Rc::clone(&shared.wp_state);
        let sync_fn = Rc::clone(persist_scene_and_sync);
        build_segmented(&fps_opts, init_eng.fps, move |target_fps| {
            st_ref.borrow_mut().engine.fps = target_fps;
            sync_fn(0);
        })
    };
    fps_seg.container.add_css_class("nd-tabular");
    fps_seg.set_sensitive(false);
    fps_row.trailing.append(&fps_seg.container);
    engine_list.append(&fps_row.root);
    scene_body.append(&engine_list);

    // Playback Speed (0.25x..2.00x) + Wallpaper Audio Volume (0%..100%) & Mute
    let playback_audio_grid = gtk4::Grid::builder()
        .column_spacing(10)
        .row_spacing(8)
        .column_homogeneous(true)
        .hexpand(true)
        .build();

    let init_speed = clamp_playback_speed(init_eng.speed);
    let (speed_card, speed_scale, speed_val_lbl) = build_fit_slider_card(
        tr(loc, "壁纸播放速率", "Playback Speed"),
        SPEED_MIN,
        SPEED_MAX,
        0.05,
        init_speed,
        format!("{init_speed:.2}×"),
    );
    speed_scale.add_mark(SPEED_DEFAULT, gtk4::PositionType::Bottom, Some("1.0×"));
    if let Some(top_row) = speed_card.first_child()
        && let Ok(top_box) = top_row.downcast::<gtk4::Box>()
    {
        let reset_spd_btn = gtk4::Button::with_label(tr(loc, "重置", "Reset"));
        reset_spd_btn.add_css_class("nd-pill-btn");
        set_pointer(&reset_spd_btn);
        let spd_s = speed_scale.downgrade();
        reset_spd_btn.connect_clicked(move |_| {
            if let Some(scale) = spd_s.upgrade() {
                scale.set_value(SPEED_DEFAULT);
            }
        });
        top_box.append(&reset_spd_btn);
    }

    let init_audio = initial.wallpaper_state.audio.clone();
    let audio_card = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
    audio_card.add_css_class("nd-inset");
    audio_card.set_hexpand(true);
    let audio_top = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    let audio_title = gtk4::Label::new(Some(tr(loc, "壁纸音频音量", "Wallpaper Audio Volume")));
    audio_title.add_css_class("nd-caption");
    audio_title.set_halign(gtk4::Align::Start);
    audio_title.set_hexpand(true);
    let audio_vol_lbl = gtk4::Label::new(Some(&format!("{}%", init_audio.volume.min(100))));
    audio_vol_lbl.add_css_class("nd-badge");
    audio_vol_lbl.add_css_class("nd-tabular");
    let audio_mute_lbl = gtk4::Label::new(Some(tr(loc, "静音", "Mute")));
    audio_mute_lbl.add_css_class("nd-caption");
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
    audio_scale.add_css_class("nd-tactile-slider");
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

    // Interactive switches consolidated into a single borderless `.nd-list`
    let eng_switches_list = build_list();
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
    eng_switches_list.append(&mouse_card);
    eng_switches_list.append(&parallax_card);
    eng_switches_list.append(&particles_card);
    eng_switches_list.set_sensitive(false);
    scene_body.append(&eng_switches_list);

    // Per-scene dynamic `project.json` properties container
    let scene_props_hdr_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    let scene_props_hdr = build_group_label(tr(
        loc,
        "当前选中场景自定义属性",
        "Selected Scene Properties",
    ));
    scene_props_hdr.set_valign(gtk4::Align::Center);
    scene_props_hdr_row.append(&scene_props_hdr);

    let scene_props_item_badge = gtk4::Label::new(None);
    scene_props_item_badge.add_css_class("nd-badge");
    scene_props_item_badge.add_css_class("nd-user-content");
    scene_props_item_badge.set_visible(false);
    scene_props_hdr_row.append(&scene_props_item_badge);
    scene_body.append(&scene_props_hdr_row);

    let scene_props_box = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    scene_props_box.set_hexpand(true);
    scene_props_box.set_sensitive(false);
    scene_body.append(&scene_props_box);

    SceneEngineControls {
        speed_scale,
        speed_val_lbl,
        audio_scale,
        audio_vol_lbl,
        audio_mute_sw,
        mouse_switch,
        parallax_switch,
        particles_switch,
        scene_props_box,
        scene_props_item_badge,
    }
}
