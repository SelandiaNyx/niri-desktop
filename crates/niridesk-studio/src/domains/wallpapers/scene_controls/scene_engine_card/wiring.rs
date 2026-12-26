//! Signal wiring, bidirectional audio sync, gallery selection handling, and destructive
//! reset confirmation for the `"wallpapers-scene"` card.
//!
//! - **What this file owns**: Connecting speed slider, interactive switches, audio volume/mute
//!   feedback loops, `scene_props_panel` rebuild triggers, and the "Reset Scene Props" dialog.
//! - **Safety & degradation boundaries**: Respects `shared.suppress_audio_feedback` to prevent
//!   re-entrant Sub-tab 2/3 feedback loops, clamps non-finite slider values through
//!   `persistence::{snap_playback_speed, clamp_audio_volume}`, and keeps widget references weak
//!   inside cross-subtab listeners.

use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::WallpaperItem;

use super::super::scene_props_panel::{ScenePropsPanelCtx, build_scene_props_rebuilder};
use super::controls::SceneEngineControls;
use super::persistence::{clamp_audio_volume, snap_playback_speed};
use crate::domains::wallpapers::{WallpaperDomainShared, sync_audio_mute_visual};
use crate::domains::{DomainCoordinator, confirm_destructive};
use crate::i18n_helpers::localize_wallpaper_title;
use crate::runtime::StudioRuntime;

fn find_selected_wallpaper<'a>(items: &'a [WallpaperItem], key: &str) -> Option<(usize, &'a WallpaperItem)> {
    items
        .iter()
        .enumerate()
        .find(|(_, it)| it.canonical_key == key || it.media_path.to_string_lossy() == key)
}

// Single internal call site (`scene_engine_card::mod`); wires 8 runtime/control/persistence handles directly.
#[allow(clippy::too_many_arguments)]
pub(super) fn wire_scene_engine_controls(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    shared: &WallpaperDomainShared,
    handles: SceneEngineControls,
    reset_scene_props_btn: gtk4::Button,
    persist_scene_and_sync: Rc<dyn Fn(u64)>,
    persist_audio_debounced: Rc<dyn Fn(u64)>,
    loc: UiLocale,
) {
    let SceneEngineControls {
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
    } = handles;

    // Wire speed slider and interactive switches
    {
        let st_ref = Rc::clone(&shared.wp_state);
        let lbl = speed_val_lbl.downgrade();
        let sync_fn = Rc::clone(&persist_scene_and_sync);
        speed_scale.connect_value_changed(move |sc| {
            let spd = snap_playback_speed(sc.value());
            if let Some(label) = lbl.upgrade() {
                label.set_text(&format!("{spd:.2}×"));
            }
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
    {
        let sh = shared.clone();
        let lbl = audio_vol_lbl.downgrade();
        let sync_audio = Rc::clone(&persist_audio_debounced);
        audio_scale.connect_value_changed(move |sc| {
            let vol = clamp_audio_volume(sc.value());
            if let Some(label) = lbl.upgrade() {
                label.set_text(&format!("{vol}%"));
            }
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
        let scale_c = audio_scale.downgrade();
        let lbl_c = audio_vol_lbl.downgrade();
        audio_mute_sw.connect_state_set(move |_, active| {
            if let (Some(scale), Some(label)) = (scale_c.upgrade(), lbl_c.upgrade()) {
                sync_audio_mute_visual(&scale, &label, active);
            }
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
        let scale_c = audio_scale.downgrade();
        let lbl_c = audio_vol_lbl.downgrade();
        let sw_c = audio_mute_sw.downgrade();
        shared.on_audio_changed(Rc::new(move |vol: u8, muted: bool| {
            let (Some(scale), Some(label), Some(sw)) =
                (scale_c.upgrade(), lbl_c.upgrade(), sw_c.upgrade())
            else {
                return;
            };
            scale.set_value(f64::from(vol.min(100)));
            label.set_text(&format!("{}%", vol.min(100)));
            sw.set_active(muted);
            sync_audio_mute_visual(&scale, &label, muted);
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
            let found = sel.as_deref().and_then(|k| find_selected_wallpaper(&items, k));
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
        let reb_weak = Rc::downgrade(&rebuild_scene_props);
        let sync_fn = Rc::clone(&persist_scene_and_sync);
        let coord_c = coord.clone();
        reset_scene_props_btn.connect_clicked(move |btn| {
            let Some(key) = sh.selected_key.borrow().clone() else {
                return;
            };
            let lib_c = Rc::clone(&sh.library_items);
            let st_c = Rc::clone(&sh.wp_state);
            let reb_w = reb_weak.clone();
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
                    if let Some((idx, it)) = find_selected_wallpaper(&items, &key)
                        && let Some(reb_c) = reb_w.upgrade()
                    {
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
}
