//! Card `"wallpapers-scene"` — Render layer, target FPS, playback speed, wallpaper audio
//! volume/mute (bidirectionally synced with Sub-tab 3), interactive toggles, and wiring for
//! `scene_props_panel`.
//!
//! - **What this file owns**: Building the scene engine section card, debounced IPC persistence,
//!   audio feedback sync, selection-change callback, and "Reset Scene Props" confirmation.
//! - **Explicitly does NOT touch**: Dynamic `project.json` widget generation (`scene_props_panel.rs`)
//!   or global fit adaptation (`display_fit_card.rs`).

use std::cell::Cell;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::{DaemonRequest, IpcClient, UiLocale};

use super::helpers::{format_scene_layer_badge, scene_preview_fallback_notice};
use super::scene_props_panel::{ScenePropsPanelCtx, build_scene_props_rebuilder};
use crate::domains::wallpapers::{
    WallpaperDomainShared, build_fit_slider_card, build_toggle_subcard, sync_audio_mute_visual,
};
use crate::domains::{
    DomainCoordinator, build_group_label, build_list, build_list_row, build_section_card,
    build_segmented, confirm_destructive, set_pointer,
};
use crate::i18n_helpers::localize_wallpaper_title;
use crate::runtime::{StudioInitialData, StudioRuntime};

pub(in crate::domains::wallpapers) fn build_scene_engine_card(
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
    scene_layer_badge.add_css_class("nd-badge");
    if init_layer_is_bottom && init_eng.mouse {
        scene_layer_badge.add_css_class("nd-badge-accent");
    }
    scene_actions.append(&scene_layer_badge);

    let reset_scene_props_btn =
        gtk4::Button::with_label(tr(loc, "重置场景属性", "Reset Scene Props"));
    reset_scene_props_btn.add_css_class("nd-action-danger");
    reset_scene_props_btn.set_visible(false);
    set_pointer(&reset_scene_props_btn);
    scene_actions.append(&reset_scene_props_btn);

    let preview_notice = gtk4::Label::new(Some(scene_preview_fallback_notice(loc)));
    preview_notice.add_css_class("nd-badge");
    preview_notice.set_halign(gtk4::Align::Start);
    preview_notice.set_wrap(true);
    preview_notice.set_xalign(0.0);
    scene_body.append(&preview_notice);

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
                    layer_badge.add_css_class("nd-badge-accent");
                } else {
                    layer_badge.remove_css_class("nd-badge-accent");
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
        (true, tr(loc, "底部交互层", "Bottom"), Some(tr(loc, "支持 X-Ray 鼠标交互", "Enables X-Ray pointer input"))),
        (false, tr(loc, "背景概览层", "Background"), Some(tr(loc, "在概览视图中常驻显示", "Visible during overview"))),
    ];
    let layer_seg = {
        let st_ref = Rc::clone(&shared.wp_state);
        let sync_fn = Rc::clone(&persist_scene_and_sync);
        build_segmented(&layer_opts, init_layer_is_bottom, move |is_bottom| {
            st_ref.borrow_mut().engine.layer = if is_bottom {
                "bottom".to_string()
            } else {
                "background".to_string()
            };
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
        let sync_fn = Rc::clone(&persist_scene_and_sync);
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
        reset_spd_btn.add_css_class("nd-pill-btn");
        set_pointer(&reset_spd_btn);
        let spd_s = speed_scale.clone();
        reset_spd_btn.connect_clicked(move |_| {
            spd_s.set_value(1.0);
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

    // Wire speed slider, audio controls, and interactive switches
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

    let rebuild_scene_props = build_scene_props_rebuilder(ScenePropsPanelCtx {
        runtime: runtime.clone(),
        coord: coord.clone(),
        wp_state: Rc::clone(&shared.wp_state),
        scene_props_box,
        scene_props_item_badge,
        reset_scene_props_btn: reset_scene_props_btn.clone(),
        persist_scene_and_sync: Rc::clone(&persist_scene_and_sync),
        loc,
    });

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
