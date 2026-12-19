//! Domain 3 Submodule — Hardware Backlight Luminance (`DDC/CI` / `sysfs`) & Kelvin Night Light
//! (`display-luminance` inside Sub-Tab 2 `"lighting"`).
//!
//! - **What this file owns**:
//!   1. Hardware screen brightness slider driven through `runtime.brightness`
//!      (`BrightnessController`: on-demand `ddcutil` CLI `VCP 0x10` or laptop `/sys/class/backlight`),
//!      with 150ms coalesced debouncing and clean unavailable degradation.
//!   2. Hardware gamma night-light filter toggle & `2500K..=6500K` slider with quick Kelvin
//!      presets (`3200K`, `4200K`, `5200K`, `6500K`) persisted atomically to
//!      `$XDG_STATE_HOME/selandia-niri/night-light.json`.
//! - **Explicitly does NOT touch**: Never writes Niri KDL files, never invokes `pkexec`, and
//!   never probes `/dev/i2c-*` or mutates brightness/JSON inside `read_only_mode` or unit tests.
//! - **Fault-isolation & safety boundaries**: Uses generation sequence counters for debounced
//!   brightness and night-light writes so rapid slider drags coalesce safely.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use gtk4::prelude::*;
use selandia_design::tr;
use selandia_ipc::UiLocale;
use selandia_sys::{BrightnessBackend, state_root_dir};

use crate::domains::{BadgeKind, build_section_card, make_pill_button, set_badge_state, set_pointer};
use crate::runtime::{StudioInitialData, StudioRuntime, write_json_atomic};

/// Format the localized backend status badge text for `BrightnessBackend`.
pub(super) fn format_brightness_backend_badge(
    backend: &BrightnessBackend,
    loc: UiLocale,
) -> (BadgeKind, String) {
    let available = !matches!(backend, BrightnessBackend::Unavailable);
    let text = match (backend, loc) {
        (BrightnessBackend::DdcCi { output_name, .. }, _) => format!("DDC/CI · {output_name}"),
        (BrightnessBackend::SysfsBacklight { device_name, .. }, UiLocale::ZhCn) => {
            format!("内置背光 · {device_name}")
        }
        (BrightnessBackend::SysfsBacklight { device_name, .. }, UiLocale::EnUs) => {
            format!("Backlight · {device_name}")
        }
        (BrightnessBackend::Unavailable, UiLocale::ZhCn) => "亮度控制不可用".into(),
        (BrightnessBackend::Unavailable, UiLocale::EnUs) => "Brightness Unavailable".into(),
    };
    (if available { BadgeKind::Ok } else { BadgeKind::Warn }, text)
}

/// Build Card `"display-luminance"` for Sub-Tab 2 (`"lighting"`, `亮度与护眼`).
pub(super) fn build_lighting_color_card(
    runtime: &StudioRuntime,
    initial: &StudioInitialData,
    loc: UiLocale,
) -> gtk4::Box {
    let (lum_card, lum_actions, lum_body) = build_section_card(
        tr(loc, "屏幕亮度与护眼夜灯", "Screen Brightness & Night Light"),
        Some(tr(
            loc,
            "控制显示器硬件背光亮度，并调节 2500K 至 6500K 暖色温夜间护眼滤镜。",
            "Adjust hardware display backlight luminance and configure 2500K-6500K warm night light.",
        )),
    );

    let brightness_available = !matches!(runtime.brightness.backend(), BrightnessBackend::Unavailable);
    let (badge_kind, backend_text) = format_brightness_backend_badge(runtime.brightness.backend(), loc);
    let backend_badge = gtk4::Label::new(None);
    set_badge_state(&backend_badge, badge_kind, &backend_text);
    // Tag dynamic hardware/output suffix (`output_name` / `device_name`) cleanly when present.
    if brightness_available {
        backend_badge.add_css_class("nyx-user-content");
    }
    lum_actions.append(&backend_badge);

    let bright_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
    let bright_lbl = gtk4::Label::new(Some(tr(loc, "屏幕亮度：", "Brightness:")));
    bright_lbl.set_width_chars(12);
    bright_lbl.set_xalign(0.0);

    let bright_adj = gtk4::Adjustment::new(
        f64::from(initial.brightness_percent),
        5.0,
        100.0,
        1.0,
        5.0,
        0.0,
    );
    let bright_scale = gtk4::Scale::new(gtk4::Orientation::Horizontal, Some(&bright_adj));
    bright_scale.add_css_class("nyx-tactile-slider");
    bright_scale.set_draw_value(false);
    bright_scale.set_hexpand(true);
    set_pointer(&bright_scale);
    bright_scale.update_property(&[gtk4::accessible::Property::Label(tr(
        loc,
        "屏幕亮度",
        "Screen Brightness",
    ))]);
    if !brightness_available {
        bright_scale.set_sensitive(false);
        bright_scale.set_tooltip_text(Some(tr(
            loc,
            "未检测到 DDC/CI 或内置背光设备（请检查显示器亮度接口与内核模块）",
            "No DDC/CI or sysfs backlight detected (check ddcutil and i2c-dev)",
        )));
    } else if runtime.read_only_mode {
        bright_scale.set_sensitive(false);
        bright_scale.set_tooltip_text(Some(tr(loc, "只读预览模式", "Read-only preview")));
    } else {
        bright_scale.set_tooltip_text(Some(tr(
            loc,
            "拖动调整显示器硬件背光亮度",
            "Adjust hardware display backlight brightness",
        )));
    }

    let bright_val_lbl = gtk4::Label::new(Some(&format!("{}%", initial.brightness_percent)));
    bright_val_lbl.add_css_class("nyx-metric-sm");
    bright_val_lbl.set_width_chars(5);
    bright_val_lbl.set_xalign(1.0);

    {
        let rt = runtime.clone();
        let val_lbl = bright_val_lbl.clone();
        let bright_seq = Rc::new(Cell::new(0_u64));
        bright_scale.connect_value_changed(move |sc| {
            let pct = sc.value().round().clamp(5.0, 100.0) as u8;
            val_lbl.set_text(&format!("{pct}%"));
            if rt.read_only_mode {
                return;
            }
            let seq = bright_seq.get().wrapping_add(1);
            bright_seq.set(seq);
            let seq_check = Rc::clone(&bright_seq);
            let rt_c = rt.clone();
            glib::timeout_add_local_once(Duration::from_millis(150), move || {
                if seq_check.get() == seq {
                    rt_c.brightness.set_percent(pct);
                    rt_c.send_daemon_ipc(selandia_ipc::DaemonRequest::BrightnessSet {
                        percent: pct,
                    });
                }
            });
        });
    }

    bright_row.append(&bright_lbl);
    bright_row.append(&bright_scale);
    bright_row.append(&bright_val_lbl);
    lum_body.append(&bright_row);

    let nl_state = Rc::new(RefCell::new(initial.user_state.night_light));
    let nl_top = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
    let nl_lbl = gtk4::Label::new(Some(tr(loc, "护眼夜灯：", "Night Light:")));
    nl_lbl.set_width_chars(12);
    nl_lbl.set_xalign(0.0);

    let nl_switch = gtk4::Switch::builder()
        .active(initial.user_state.night_light.enabled)
        .valign(gtk4::Align::Center)
        .build();
    nl_switch.update_relation(&[gtk4::accessible::Relation::LabelledBy(&[nl_lbl.upcast_ref()])]);
    nl_switch.set_tooltip_text(Some(tr(
        loc,
        "开启或关闭护眼色温滤镜",
        "Toggle Kelvin warm night light filter",
    )));
    set_pointer(&nl_switch);

    let kelvin_adj = gtk4::Adjustment::new(
        f64::from(initial.user_state.night_light.kelvin.clamp(2500, 6500)),
        2500.0,
        6500.0,
        100.0,
        500.0,
        0.0,
    );
    let kelvin_scale = gtk4::Scale::new(gtk4::Orientation::Horizontal, Some(&kelvin_adj));
    kelvin_scale.add_css_class("nyx-tactile-slider");
    kelvin_scale.set_draw_value(false);
    kelvin_scale.set_hexpand(true);
    set_pointer(&kelvin_scale);
    kelvin_scale.update_property(&[gtk4::accessible::Property::Label(tr(
        loc,
        "夜灯色温",
        "Night Light Kelvin",
    ))]);
    if runtime.read_only_mode {
        nl_switch.set_sensitive(false);
        kelvin_scale.set_sensitive(false);
        nl_switch.set_tooltip_text(Some(tr(loc, "只读预览模式", "Read-only preview")));
        kelvin_scale.set_tooltip_text(Some(tr(loc, "只读预览模式", "Read-only preview")));
    }

    let kelvin_val_lbl =
        gtk4::Label::new(Some(&format!("{}K", initial.user_state.night_light.kelvin)));
    kelvin_val_lbl.add_css_class("nyx-metric-sm");
    kelvin_val_lbl.set_width_chars(6);
    kelvin_val_lbl.set_xalign(1.0);

    let nl_pills = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    for preset_k in [3200_u16, 4200, 5200, 6500] {
        let kb = make_pill_button(&format!("{preset_k}K"), false);
        kb.add_css_class("nyx-tabular");
        let adj_c = kelvin_adj.clone();
        kb.connect_clicked(move |_| adj_c.set_value(f64::from(preset_k)));
        nl_pills.append(&kb);
    }

    nl_top.append(&nl_lbl);
    nl_top.append(&nl_switch);
    nl_top.append(&kelvin_scale);
    nl_top.append(&kelvin_val_lbl);
    nl_top.append(&nl_pills);
    lum_body.append(&nl_top);

    let nl_seq = Rc::new(Cell::new(0_u64));
    let persist_nl: Rc<dyn Fn(u64)> = {
        let rt = runtime.clone();
        let nl_ref = Rc::clone(&nl_state);
        let seq_ref = Rc::clone(&nl_seq);
        Rc::new(move |debounce_ms: u64| {
            if rt.read_only_mode {
                return;
            }
            let seq = seq_ref.get().wrapping_add(1);
            seq_ref.set(seq);
            let dispatch = {
                let rt_c = rt.clone();
                let nl_c = Rc::clone(&nl_ref);
                move || {
                    let snap = *nl_c.borrow();
                    let sock = rt_c.socket_path.clone();
                    rt_c.tokio_rt.spawn(async move {
                        if let Err(err) =
                            write_json_atomic(&state_root_dir().join("night-light.json"), &snap)
                        {
                            tracing::warn!(%err, "failed saving night-light.json");
                        }
                        if let Err(err) = tokio::time::timeout(
                            Duration::from_millis(500),
                            selandia_ipc::IpcClient::send_oneshot(
                                &sock,
                                selandia_ipc::DaemonRequest::SetNightLight {
                                    enabled: snap.enabled,
                                    kelvin: Some(u32::from(snap.kelvin)),
                                },
                            ),
                        )
                        .await
                        .map_err(|_| "timeout".to_string())
                        .and_then(|r| r.map_err(|e| e.to_string()))
                        {
                            tracing::debug!(%err, "SetNightLight IPC failed");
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
        let val_lbl = kelvin_val_lbl;
        let save = Rc::clone(&persist_nl);
        kelvin_scale.connect_value_changed(move |sc| {
            let clamped = ((sc.value() / 50.0).round() as u16 * 50).clamp(2500, 6500);
            val_lbl.set_text(&format!("{clamped}K"));
            nl_ref.borrow_mut().kelvin = clamped;
            save(150);
        });
    }

    lum_card
}

#[cfg(test)]
mod tests {
    use super::*;
    use selandia_design::validate_single_language_copy;

    #[test]
    fn brightness_unavailable_badge_passes_single_language_copy() {
        for loc in UiLocale::ALL {
            let (kind, txt) = format_brightness_backend_badge(&BrightnessBackend::Unavailable, loc);
            assert_eq!(kind, BadgeKind::Warn);
            assert_eq!(validate_single_language_copy(loc, &txt), Ok(()));
        }
    }
}
