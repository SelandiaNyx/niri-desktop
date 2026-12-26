//! Domain 3 Submodule — Hardware Backlight Luminance (`DDC/CI` / `sysfs`) & Kelvin Night Light
//! (`display-luminance` inside Sub-Tab 2 `"lighting"`).
//!
//! - **What this file owns**:
//!   1. Hardware screen brightness slider routed via shell daemon IPC when online, or
//!      `runtime.brightness` (`BrightnessController`) when offline, with 150ms debouncing executed
//!      off the GTK main thread.
//!   2. Night-light gamma toggle & `2500K..=6500K` slider with quick presets persisted atomically
//!      to `$XDG_STATE_HOME/niridesk/night-light.json`.
//! - **Explicitly does NOT touch**: Never writes Niri KDL files, never invokes `pkexec`, never
//!   probes `/dev/i2c-*` or mutates state in `read_only_mode`/tests, and never performs blocking
//!   socket/filesystem I/O on the GTK main thread.
//! - **Fault-isolation & safety boundaries**: Debounce `glib::SourceId` handles are tracked in
//!   `Rc<RefCell<Option<glib::SourceId>>>`, cancelled on reschedule and `card.connect_destroy`,
//!   and cleared *before* running the timer body (zero `GLib-CRITICAL`); signal closures capture
//!   `glib::WeakRef` / `WeakSegmentedControl` handles only.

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
use niridesk_sys::{BrightnessBackend, state_root_dir};

use self::helpers::{
    KELVIN_MAX, KELVIN_MIN, clamp_brightness_pct, format_brightness_backend_badge,
    is_kelvin_preset, kelvin_presets, nearest_kelvin_preset, snap_kelvin_k,
};
use crate::domains::{
    build_list, build_list_row, build_section_card, build_segmented, safe_icon, set_badge_state,
    set_pointer,
};
use crate::runtime::{StudioInitialData, StudioRuntime, write_json_atomic};

const DEBOUNCE_MS: u64 = 150;
const BRIGHTNESS_IPC_TIMEOUT_MS: u64 = 800;
const NIGHT_LIGHT_IPC_TIMEOUT_MS: u64 = 500;
const MAX_BACKEND_LABEL_CHARS: usize = 96;

/// Canonical 17-char set of Unicode Bidi overrides/isolates/marks, zero-width format chars,
/// Word Joiner, and BOM that bypass `char::is_control()`.
const fn is_bidi_or_format_char(c: char) -> bool {
    matches!(
        c,
        '\u{061C}'
            | '\u{200B}'..='\u{200F}'
            | '\u{202A}'..='\u{202E}'
            | '\u{2060}'
            | '\u{2066}'..='\u{2069}'
            | '\u{FEFF}'
    )
}

/// Sanitize hardware backend labels (`output_name` / `device_name`) before rendering in GTK:
/// collapse whitespace *before* `char::is_control()`, strip the canonical 17-char Bidi/BOM/ZWSP
/// set, and bound total Unicode scalar count with `'…'` when truncated.
fn sanitize_backend_label(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len().min(MAX_BACKEND_LABEL_CHARS.saturating_mul(4)));
    let mut out_len = 0_usize;
    let mut pending_space = false;
    let mut truncated = false;

    for ch in raw.chars() {
        // Collapse CR/LF/TAB and Unicode whitespace BEFORE checking `is_control()`.
        if ch.is_whitespace() {
            pending_space = !out.is_empty();
            continue;
        }
        if is_bidi_or_format_char(ch) || ch.is_control() {
            continue;
        }
        let need = usize::from(pending_space) + 1;
        if out_len.saturating_add(need) > MAX_BACKEND_LABEL_CHARS {
            truncated = true;
            break;
        }
        if pending_space {
            out.push(' ');
            out_len += 1;
            pending_space = false;
        }
        out.push(ch);
        out_len += 1;
    }

    if truncated {
        while out_len >= MAX_BACKEND_LABEL_CHARS && out.pop().is_some() {
            out_len -= 1;
        }
        while out.ends_with(' ') {
            out.pop();
        }
        out.push('…');
    }

    out
}

/// Cancel a pending GLib timer, dropping `RefMut` before calling `SourceId::remove()`.
fn cancel_timer_slot(slot: &Rc<RefCell<Option<glib::SourceId>>>) {
    let sid = slot.borrow_mut().take();
    if let Some(sid) = sid {
        sid.remove();
    }
}

/// Dispatch a debounced brightness write entirely off the GTK main thread.
/// Probes socket existence in `spawn_blocking`; routes via IPC when online (single authoritative
/// DDC/CI writer) or falls back to `brightness.set_percent` inside `spawn_blocking` when offline.
fn dispatch_brightness_async(rt_c: &StudioRuntime, pct: u8) {
    let sock = rt_c.socket_path.clone();
    let brightness = rt_c.brightness.clone();
    rt_c.tokio_rt.spawn(async move {
        let sock_check = sock.clone();
        let ipc_ok = tokio::task::spawn_blocking(move || sock_check.exists())
            .await
            .unwrap_or(false);
        if ipc_ok {
            let res = tokio::time::timeout(
                Duration::from_millis(BRIGHTNESS_IPC_TIMEOUT_MS),
                IpcClient::send_oneshot(&sock, DaemonRequest::BrightnessSet { percent: pct }),
            )
            .await
            .map_err(|_| "timeout".to_string())
            .and_then(|r| r.map_err(|e| e.to_string()));
            if let Err(err) = res {
                tracing::debug!(%err, percent = pct, "BrightnessSet IPC failed");
            }
        } else if let Err(err) =
            tokio::task::spawn_blocking(move || brightness.set_percent(pct)).await
        {
            tracing::debug!(%err, percent = pct, "offline brightness write task failed");
        }
    });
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
    let (badge_kind, raw_backend_text) =
        format_brightness_backend_badge(runtime.brightness.backend(), loc);
    let backend_text = sanitize_backend_label(&raw_backend_text);
    let backend_badge = gtk4::Label::new(None);
    set_badge_state(&backend_badge, badge_kind, &backend_text);
    // Tag dynamic hardware/output suffix (`output_name` / `device_name`) cleanly when present.
    if brightness_available {
        backend_badge.add_css_class("nd-user-content");
    }
    lum_actions.append(&backend_badge);

    let lum_list = build_list();
    let bright_timer: Rc<RefCell<Option<glib::SourceId>>> = Rc::new(RefCell::new(None));
    let nl_timer: Rc<RefCell<Option<glib::SourceId>>> = Rc::new(RefCell::new(None));

    let bright_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
    bright_row.add_css_class("nd-row");
    let bright_icon = safe_icon(Some("display-brightness-symbolic"), "weather-clear-symbolic");
    bright_icon.set_pixel_size(16);
    bright_icon.add_css_class("nd-nav-icon");
    let bright_lbl = gtk4::Label::new(Some(tr(loc, "屏幕亮度", "Brightness")));
    bright_lbl.add_css_class("nd-row-title");
    bright_lbl.set_width_chars(10);
    bright_lbl.set_xalign(0.0);

    let bright_adj = gtk4::Adjustment::new(f64::from(initial.brightness_percent), 5.0, 100.0, 1.0, 5.0, 0.0);
    let bright_scale = gtk4::Scale::new(gtk4::Orientation::Horizontal, Some(&bright_adj));
    bright_scale.add_css_class("nd-tactile-slider");
    bright_scale.set_draw_value(false);
    bright_scale.set_hexpand(true);
    set_pointer(&bright_scale);
    bright_scale.update_property(&[gtk4::accessible::Property::Label(tr(loc, "屏幕亮度", "Screen Brightness"))]);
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
        bright_scale.set_tooltip_text(Some(tr(loc, "拖动调整显示器硬件背光亮度", "Adjust hardware display backlight brightness")));
    }

    let bright_val_lbl = gtk4::Label::new(Some(&format!("{}%", initial.brightness_percent)));
    bright_val_lbl.add_css_class("nd-metric-sm");
    bright_val_lbl.add_css_class("nd-tabular");
    bright_val_lbl.set_width_chars(5);
    bright_val_lbl.set_xalign(1.0);
    {
        let rt = runtime.clone();
        let val_lbl_weak = bright_val_lbl.downgrade();
        let bright_seq = Rc::new(Cell::new(0_u64));
        let timer_ref = Rc::clone(&bright_timer);
        bright_scale.connect_value_changed(move |sc| {
            let pct = clamp_brightness_pct(sc.value());
            if let Some(lbl) = val_lbl_weak.upgrade() {
                lbl.set_text(&format!("{pct}%"));
            }
            if rt.read_only_mode {
                return;
            }
            cancel_timer_slot(&timer_ref);
            let seq = bright_seq.get().wrapping_add(1);
            bright_seq.set(seq);
            let seq_check = Rc::clone(&bright_seq);
            let timer_fire = Rc::clone(&timer_ref);
            let rt_c = rt.clone();
            let sid = glib::timeout_add_local_once(Duration::from_millis(DEBOUNCE_MS), move || {
                // Clear slot BEFORE running body so teardown cannot double-remove a dispatched ID.
                let _ = timer_fire.borrow_mut().take();
                if seq_check.get() == seq {
                    dispatch_brightness_async(&rt_c, pct);
                }
            });
            *timer_ref.borrow_mut() = Some(sid);
        });
    }

    bright_row.append(&bright_icon);
    bright_row.append(&bright_lbl);
    bright_row.append(&bright_scale);
    bright_row.append(&bright_val_lbl);
    lum_list.append(&bright_row);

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
        let bright_timer_c = Rc::clone(&bright_timer);
        let nl_timer_c = Rc::clone(&nl_timer);
        lum_card.connect_destroy(move |_| {
            cancel_timer_slot(&bright_timer_c);
            cancel_timer_slot(&nl_timer_c);
        });
    }
    lum_card
}
