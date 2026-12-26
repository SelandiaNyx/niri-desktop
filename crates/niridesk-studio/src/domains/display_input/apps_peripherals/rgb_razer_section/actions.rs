//! Async read/apply handlers and live status projection for the Razer wireless mouse subsection.
//!
//! What this file owns:
//! - Building the `apply_mouse_status_to_ui` projection closure (battery badge, DPI spin/presets,
//!   polling rate segmented control, idle sleep slider/readout).
//! - Building `trigger_razer_read` and wiring both `Read Status` and `Apply Mouse Settings`
//!   buttons to blocking `niridesk-rgb` workers via `spawn_scoped`.
//!
//! What this file does NOT own:
//! - Widget layout or DPI/sleep reactive bindings (`controls.rs`).
//! - Pure clamping, writability checks, or copy formatting (`copy_and_math.rs`).
//! - Blocking hidraw I/O implementation (`rgb_helpers.rs`).
//!
//! Lifecycle safety:
//! - Every closure (including `trigger_razer_read` returned to `rgb_card/mod.rs` and async
//!   `spawn_scoped` completions) holds only `glib::WeakRef` / `WeakSegmentedControl` widget
//!   handles so destroyed GTK widgets are never retained and no reference cycles can form.

use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_rgb::{AccessStatus, MouseStatus, PollingRate, RgbError};

use crate::domains::display_input::apps_peripherals::rgb_helpers::{
    apply_razer_settings_blocking, format_idle_sleep_label, format_razer_battery_badge,
    format_rgb_error_copy, read_razer_status_blocking,
};
use crate::domains::{DomainCoordinator, set_badge_state};
use crate::runtime::StudioRuntime;

use super::RazerSharedState;
use super::controls::{
    RazerBuiltControls, downgrade_dpi_preset_btns, update_dpi_preset_pills_weak,
};
use super::copy_and_math::{
    clamp_dpi_i32, clamp_dpi_u16, clamp_idle_sleep_u16, format_razer_apply_success_copy,
    format_razer_read_success_copy, is_razer_writable,
};

/// Shared hidraw path and access status handles owned by `rgb_card/mod.rs`.
pub(super) struct RazerDeviceRefs<'a> {
    pub(super) dev_path: &'a Rc<RefCell<Option<PathBuf>>>,
    pub(super) access: &'a Rc<Cell<Option<AccessStatus>>>,
}

/// Wire Razer status projection, read trigger, and both action buttons using weak widget refs.
pub(super) fn wire_razer_actions(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    state: &RazerSharedState,
    built: &RazerBuiltControls,
    batt_badge: &gtk4::Label,
    device_refs: RazerDeviceRefs<'_>,
    loc: UiLocale,
) -> Rc<dyn Fn(bool)> {
    let apply_ui = build_apply_status_to_ui(state, built, batt_badge, loc);
    let trigger_read = build_razer_read_trigger(
        runtime,
        coord,
        built,
        device_refs.dev_path,
        device_refs.access,
        apply_ui,
        loc,
    );

    {
        let read_fn = Rc::clone(&trigger_read);
        built.read_btn.connect_clicked(move |_| {
            read_fn(true);
        });
    }

    wire_apply_razer_button(runtime, coord, state, built, batt_badge, device_refs, loc);
    trigger_read
}

fn build_apply_status_to_ui(
    state: &RazerSharedState,
    built: &RazerBuiltControls,
    batt_badge: &gtk4::Label,
    loc: UiLocale,
) -> Rc<dyn Fn(&MouseStatus)> {
    let batt_w = batt_badge.downgrade();
    let dpi_s = Rc::clone(&state.dpi);
    let poll_s = Rc::clone(&state.polling);
    let sleep_s = Rc::clone(&state.sleep_secs);
    let sup = Rc::clone(&state.suppress_ui);
    let spin_w = built.dpi_spin.downgrade();
    let dpi_btns_w = downgrade_dpi_preset_btns(&built.dpi_preset_btns);
    let poll_seg_w = built.poll_seg.downgrade();
    let sl_adj_w = built.sleep_adj.downgrade();
    let sl_ro_w = built.sleep_ro.downgrade();

    Rc::new(move |status: &MouseStatus| {
        if let Some(batt_b) = batt_w.upgrade() {
            let (bk, bt) =
                format_razer_battery_badge(Some(status.battery), Some(AccessStatus::ReadWrite), loc);
            set_badge_state(&batt_b, bk, &bt);
            batt_b.set_visible(true);
        }

        let dpi_val = clamp_dpi_u16(status.dpi.x);
        dpi_s.set(dpi_val);
        // Save/restore suppression flag so programmatic widget updates never bounce back into state.
        let prev = sup.replace(true);
        if let Some(spin) = spin_w.upgrade() {
            spin.set_value(f64::from(dpi_val));
        }
        update_dpi_preset_pills_weak(&dpi_btns_w, dpi_val);
        if let Ok(rate) = PollingRate::from_hz(status.polling_rate_hz) {
            poll_s.set(rate);
            poll_seg_w.set_active(rate);
        }
        let sleep_val = clamp_idle_sleep_u16(status.idle_sleep_seconds);
        sleep_s.set(sleep_val);
        if let Some(adj) = sl_adj_w.upgrade() {
            adj.set_value(f64::from(sleep_val));
        }
        if let Some(ro) = sl_ro_w.upgrade() {
            ro.set_text(&format_idle_sleep_label(sleep_val, loc));
        }
        sup.set(prev);
    })
}

/// Format the read-success toast/feedback copy using the same clamped DPI projected to the UI.
pub(super) fn format_razer_read_status_feedback(status: &MouseStatus, loc: UiLocale) -> String {
    format_razer_read_success_copy(
        clamp_dpi_u16(status.dpi.x),
        status.polling_rate_hz,
        status.battery.percent,
        loc,
    )
}

fn build_razer_read_trigger(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    built: &RazerBuiltControls,
    razer_dev_path: &Rc<RefCell<Option<PathBuf>>>,
    razer_access: &Rc<Cell<Option<AccessStatus>>>,
    apply_ui: Rc<dyn Fn(&MouseStatus)>,
    loc: UiLocale,
) -> Rc<dyn Fn(bool)> {
    let rt = runtime.clone();
    let coord_c = coord.clone();
    let path_ref = Rc::clone(razer_dev_path);
    let read_w = built.read_btn.downgrade();
    let apply_w = built.apply_btn.downgrade();
    let fb_w = built.feedback.downgrade();
    let rz_acc_t = Rc::clone(razer_access);

    Rc::new(move |show_toast: bool| {
        if rt.read_only_mode {
            return;
        }
        let cached_path = path_ref.borrow().clone();
        if let Some(rb) = read_w.upgrade() {
            rb.set_sensitive(false);
        }
        if let Some(ab) = apply_w.upgrade() {
            ab.set_sensitive(false);
        }

        let read_done_w = read_w.clone();
        let apply_done_w = apply_w.clone();
        let fb_done_w = fb_w.clone();
        let coord_done = coord_c.clone();
        let apply_ui_done = Rc::clone(&apply_ui);
        let rz_acc_done = Rc::clone(&rz_acc_t);
        let ro_done = rt.read_only_mode;

        coord_c.spawn_scoped(
            &rt,
            async move {
                tokio::task::spawn_blocking(move || read_razer_status_blocking(cached_path))
                    .await
                    .unwrap_or_else(|e| Err(RgbError::Cli(e.to_string())))
            },
            move |res| {
                let writable = is_razer_writable(ro_done, rz_acc_done.get());
                if let Some(rb) = read_done_w.upgrade() {
                    rb.set_sensitive(writable);
                }
                if let Some(ab) = apply_done_w.upgrade() {
                    ab.set_sensitive(writable);
                }
                match res {
                    Ok(status) => {
                        apply_ui_done(&status);
                        let msg = format_razer_read_status_feedback(&status, loc);
                        if let Some(fb) = fb_done_w.upgrade() {
                            fb.set_text(&msg);
                        }
                        if show_toast {
                            coord_done.toast(&msg);
                        }
                    }
                    Err(err) => {
                        let msg = format_rgb_error_copy(&err, loc);
                        if let Some(fb) = fb_done_w.upgrade() {
                            fb.set_text(&msg);
                        }
                        if show_toast {
                            coord_done.toast(&msg);
                        }
                    }
                }
            },
        );
    })
}

fn wire_apply_razer_button(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    state: &RazerSharedState,
    built: &RazerBuiltControls,
    batt_badge: &gtk4::Label,
    device_refs: RazerDeviceRefs<'_>,
    loc: UiLocale,
) {
    let rt = runtime.clone();
    let coord_c = coord.clone();
    let path_ref = Rc::clone(device_refs.dev_path);
    let d_state = Rc::clone(&state.dpi);
    let p_state = Rc::clone(&state.polling);
    let s_state = Rc::clone(&state.sleep_secs);
    let batt_w = batt_badge.downgrade();
    let read_w = built.read_btn.downgrade();
    let fb_w = built.feedback.downgrade();
    let spin_w = built.dpi_spin.downgrade();
    let rz_acc_c = Rc::clone(device_refs.access);

    built.apply_btn.connect_clicked(move |btn| {
        if !is_razer_writable(rt.read_only_mode, rz_acc_c.get()) {
            return;
        }
        let dpi_val = if let Some(spin) = spin_w.upgrade() {
            spin.update();
            clamp_dpi_i32(spin.value_as_int())
        } else {
            clamp_dpi_u16(d_state.get())
        };
        d_state.set(dpi_val);
        let poll_val = p_state.get();
        let sleep_val = clamp_idle_sleep_u16(s_state.get());
        let cached_path = path_ref.borrow().clone();

        btn.set_sensitive(false);
        if let Some(rb) = read_w.upgrade() {
            rb.set_sensitive(false);
        }
        if let Some(fb) = fb_w.upgrade() {
            fb.set_text(tr(
                loc,
                "正在写入 Razer 鼠标板载参数…",
                "Applying Razer mouse onboard settings…",
            ));
        }

        let btn_done_w = btn.downgrade();
        let read_done_w = read_w.clone();
        let batt_done_w = batt_w.clone();
        let fb_done_w = fb_w.clone();
        let coord_done = coord_c.clone();
        let rz_acc_done = Rc::clone(&rz_acc_c);
        let ro_done = rt.read_only_mode;

        coord_c.spawn_scoped(
            &rt,
            async move {
                tokio::task::spawn_blocking(move || {
                    apply_razer_settings_blocking(cached_path, dpi_val, poll_val, sleep_val)
                })
                .await
                .unwrap_or_else(|e| Err(RgbError::Cli(e.to_string())))
            },
            move |res| {
                let writable = is_razer_writable(ro_done, rz_acc_done.get());
                if let Some(ab) = btn_done_w.upgrade() {
                    ab.set_sensitive(writable);
                }
                if let Some(rb) = read_done_w.upgrade() {
                    rb.set_sensitive(writable);
                }
                match res {
                    Ok(summary) => {
                        if let Some(batt) = summary.battery
                            && let Some(batt_b) = batt_done_w.upgrade()
                        {
                            let (bk, bt) = format_razer_battery_badge(
                                Some(batt),
                                Some(AccessStatus::ReadWrite),
                                loc,
                            );
                            set_badge_state(&batt_b, bk, &bt);
                            batt_b.set_visible(true);
                        }
                        let msg = format_razer_apply_success_copy(
                            summary.dpi.x,
                            summary.polling_rate.as_hz(),
                            summary.idle_sleep_seconds,
                            loc,
                        );
                        if let Some(fb) = fb_done_w.upgrade() {
                            fb.set_text(&msg);
                        }
                        coord_done.toast(&msg);
                    }
                    Err(err) => {
                        let msg = format_rgb_error_copy(&err, loc);
                        if let Some(fb) = fb_done_w.upgrade() {
                            fb.set_text(&msg);
                        }
                        coord_done.toast(&msg);
                    }
                }
            },
        );
    });
}
