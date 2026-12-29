//! Display brightness and warm color temperature on "display-luminance".
//! Keep the hardware controls independent of the night light preference.
//! No device discovery in read-only previews, no GTK-thread file or bus I/O.

mod brightness;
mod helpers;
#[cfg(test)]
mod tests;

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::{DaemonRequest, IpcClient, UiLocale};
use niridesk_sys::apps_and_store::MigratedNightLightState;
use niridesk_sys::state_root_dir;

use self::helpers::{
    KELVIN_MAX, KELVIN_MIN,
    is_kelvin_preset, kelvin_presets, nearest_kelvin_preset, snap_kelvin_k,
};
use crate::domains::{
    DomainCoordinator, build_list, build_list_row, build_section_card, build_segmented,
    set_pointer,
};
use crate::runtime::{StudioInitialData, StudioRuntime, write_json_atomic};

const DEBOUNCE_MS: u64 = 150;
const NIGHT_LIGHT_IPC_TIMEOUT_MS: u64 = 500;

/// Cancel a pending GLib timer, dropping `RefMut` before calling `SourceId::remove()`.
fn cancel_timer_slot(slot: &Rc<RefCell<Option<glib::SourceId>>>) {
    let sid = slot.borrow_mut().take();
    if let Some(sid) = sid {
        sid.remove();
    }
}

/// Persist `night-light.json` in `spawn_blocking` and notify the shell daemon with a timeout.
fn dispatch_night_light_async(rt_c: &StudioRuntime, snap: MigratedNightLightState) {
    let sock = rt_c.socket_path.clone();
    rt_c.tokio_rt.spawn(async move {
        let path = state_root_dir().join("night-light.json");
        let saved = tokio::task::spawn_blocking(move || write_json_atomic(&path, &snap))
            .await
            .map_err(|e| e.to_string())
            .and_then(|r| r.map_err(|e| e.to_string()));
        if let Err(err) = saved {
            tracing::warn!(%err, "failed saving night-light.json");
        }
        let ipc_res = tokio::time::timeout(
            Duration::from_millis(NIGHT_LIGHT_IPC_TIMEOUT_MS),
            IpcClient::send_oneshot(
                &sock,
                DaemonRequest::SetNightLight {
                    enabled: snap.enabled,
                    kelvin: Some(u32::from(snap.kelvin)),
                },
            ),
        )
        .await
        .map_err(|_| "timeout".to_string())
        .and_then(|r| r.map_err(|e| e.to_string()));
        if let Err(err) = ipc_res {
            tracing::debug!(%err, "SetNightLight IPC failed");
        }
    });
}

/// Build Card `"display-luminance"` for Sub-Tab 2 (`"lighting"`, `亮度与护眼`).
pub(super) fn build_lighting_color_card(
    runtime: &StudioRuntime,
    initial: &StudioInitialData,
    coord: &DomainCoordinator,
    loc: UiLocale,
) -> gtk4::Box {
    let (lum_card, lum_actions, lum_body) = build_section_card(
        tr(loc, "屏幕亮度与护眼夜灯", "Screen Brightness & Night Light"),
        Some(tr(
            loc,
            "逐屏调节亮度。外接屏幕需要先读取，快捷键选择仅在本次桌面会话有效。",
            "Read external displays before adjusting. The shortcut target lasts for this desktop session.",
        )),
    );

    brightness::attach(runtime, coord, loc, &lum_actions, &lum_body);
    let lum_list = build_list();
    let nl_timer: Rc<RefCell<Option<glib::SourceId>>> = Rc::new(RefCell::new(None));
    let nl_state = Rc::new(RefCell::new(initial.user_state.night_light));
    let nl_toggle_row = build_list_row(
        Some("weather-clear-night-symbolic"),
        tr(loc, "护眼夜灯滤镜", "Night Light Filter"),
        Some(tr(loc, "开启暖色温硬件伽马过滤，降低夜间蓝光刺激", "Apply warm hardware gamma tint to reduce evening blue light")),
        false,
    );
    let nl_switch = gtk4::Switch::builder()
        .active(initial.user_state.night_light.enabled)
        .valign(gtk4::Align::Center)
        .build();
    nl_switch.update_relation(&[gtk4::accessible::Relation::LabelledBy(&[nl_toggle_row.title.upcast_ref()])]);
    nl_switch.set_tooltip_text(Some(tr(loc, "开启或关闭护眼色温滤镜", "Toggle Kelvin warm night light filter")));
    set_pointer(&nl_switch);
    nl_toggle_row.trailing.append(&nl_switch);
    lum_list.append(&nl_toggle_row.root);

    let kelvin_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
    kelvin_row.add_css_class("nd-row");
    let kelvin_lbl = gtk4::Label::new(Some(tr(loc, "色温档位", "Color Temp")));
    kelvin_lbl.add_css_class("nd-row-title");
    kelvin_lbl.set_width_chars(10);
    kelvin_lbl.set_xalign(0.0);

    let init_kelvin = initial.user_state.night_light.kelvin.clamp(KELVIN_MIN, KELVIN_MAX);
    let kelvin_adj = gtk4::Adjustment::new(f64::from(init_kelvin), f64::from(KELVIN_MIN), f64::from(KELVIN_MAX), 100.0, 500.0, 0.0);
    let kelvin_scale = gtk4::Scale::new(gtk4::Orientation::Horizontal, Some(&kelvin_adj));
    kelvin_scale.add_css_class("nd-tactile-slider");
    kelvin_scale.set_draw_value(false);
    kelvin_scale.set_hexpand(true);
    set_pointer(&kelvin_scale);
    kelvin_scale.update_property(&[gtk4::accessible::Property::Label(tr(loc, "夜灯色温", "Night Light Kelvin"))]);
    if runtime.read_only_mode {
        nl_switch.set_sensitive(false);
        kelvin_scale.set_sensitive(false);
        nl_switch.set_tooltip_text(Some(tr(loc, "只读预览模式", "Read-only preview")));
        kelvin_scale.set_tooltip_text(Some(tr(loc, "只读预览模式", "Read-only preview")));
    }

    let kelvin_val_lbl = gtk4::Label::new(Some(&format!("{init_kelvin}K")));
    kelvin_val_lbl.add_css_class("nd-metric-sm");
    kelvin_val_lbl.add_css_class("nd-tabular");
    kelvin_val_lbl.set_width_chars(6);
    kelvin_val_lbl.set_xalign(1.0);

    let presets = kelvin_presets(loc);
    let kelvin_opts: Vec<(u16, &str, Option<&str>)> = presets.iter().map(|&(k, lbl, tip)| (k, lbl, Some(tip))).collect();
    let kelvin_seg = {
        let adj_weak = kelvin_adj.downgrade();
        build_segmented(&kelvin_opts, nearest_kelvin_preset(init_kelvin), move |preset_k| {
            if let Some(adj) = adj_weak.upgrade() {
                adj.set_value(f64::from(preset_k));
            }
        })
    };
    kelvin_seg.container.add_css_class("nd-tabular");
    if runtime.read_only_mode {
        kelvin_seg.set_sensitive(false);
    }

    kelvin_row.append(&kelvin_lbl);
    kelvin_row.append(&kelvin_scale);
    kelvin_row.append(&kelvin_val_lbl);
    kelvin_row.append(&kelvin_seg.container);
    lum_list.append(&kelvin_row);
    lum_body.append(&lum_list);

    let nl_seq = Rc::new(Cell::new(0_u64));
    let persist_nl: Rc<dyn Fn(u64)> = {
        let rt = runtime.clone();
        let nl_ref = Rc::clone(&nl_state);
        let seq_ref = Rc::clone(&nl_seq);
        let timer_ref = Rc::clone(&nl_timer);
        Rc::new(move |debounce_ms: u64| {
            if rt.read_only_mode {
                return;
            }
            cancel_timer_slot(&timer_ref);
            let seq = seq_ref.get().wrapping_add(1);
            seq_ref.set(seq);
            let rt_c = rt.clone();
            let nl_c = Rc::clone(&nl_ref);
            if debounce_ms == 0 {
                dispatch_night_light_async(&rt_c, *nl_c.borrow());
            } else {
                let seq_check = Rc::clone(&seq_ref);
                let timer_fire = Rc::clone(&timer_ref);
                let sid = glib::timeout_add_local_once(Duration::from_millis(debounce_ms), move || {
                    // Clear slot BEFORE running body to prevent GLib-CRITICAL on teardown.
                    let _ = timer_fire.borrow_mut().take();
                    if seq_check.get() == seq {
                        dispatch_night_light_async(&rt_c, *nl_c.borrow());
                    }
                });
                *timer_ref.borrow_mut() = Some(sid);
            }
        })
    };
    {
        let nl_ref = Rc::clone(&nl_state);
        let save = Rc::clone(&persist_nl);
        nl_switch.connect_state_set(move |_, active| {
            nl_ref.borrow_mut().enabled = active;
            save(0);
            glib::Propagation::Proceed
        });
    }
    {
        let nl_ref = Rc::clone(&nl_state);
        let val_lbl_weak = kelvin_val_lbl.downgrade();
        let save = Rc::clone(&persist_nl);
        let seg_weak = kelvin_seg.downgrade();
        kelvin_scale.connect_value_changed(move |sc| {
            let clamped = snap_kelvin_k(sc.value());
            if let Some(lbl) = val_lbl_weak.upgrade() {
                lbl.set_text(&format!("{clamped}K"));
            }
            nl_ref.borrow_mut().kelvin = clamped;
            if is_kelvin_preset(clamped) {
                seg_weak.set_active(clamped);
            }
            save(DEBOUNCE_MS);
        });
    }
    {
        let nl_timer_c = Rc::clone(&nl_timer);
        lum_card.connect_destroy(move |_| {
            cancel_timer_slot(&nl_timer_c);
        });
    }
    lum_card
}
