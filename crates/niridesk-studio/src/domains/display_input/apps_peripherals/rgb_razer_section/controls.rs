//! GTK4 control builders and reactive DPI/sleep bindings for the Razer mouse subsection.
//!
//! What this file owns:
//! - Building the sensor DPI row (preset pill buttons + exact `SpinButton`), USB polling rate
//!   segmented selector, wireless idle sleep slider/readout row, and action row (feedback label,
//!   Read Status button, Apply Mouse Settings button).
//! - Wiring DPI preset pills, DPI spin button, and idle sleep slider callbacks using
//!   `glib::WeakRef` so destroyed widgets are never retained and no strong cycles form.
//!
//! What this file does NOT own:
//! - Async read/apply hidraw operations (`actions.rs`).
//! - Pure clamping, stepping, writability checks, or copy formatting (`copy_and_math.rs`).

use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_rgb::{
    AccessStatus, PollingRate, RAZER_MAX_DPI, RAZER_MAX_IDLE_SECS, RAZER_MIN_DPI,
    RAZER_MIN_IDLE_SECS,
};

use crate::domains::display_input::apps_peripherals::rgb_helpers::{
    RAZER_DPI_PRESETS, format_idle_sleep_label,
};
use crate::domains::{
    SegmentedControl, build_list_row, build_segmented, make_pill_button, set_pill_active,
    set_pointer,
};
use crate::runtime::StudioRuntime;

use super::RazerSharedState;
use super::copy_and_math::{
    DEFAULT_RAZER_DPI, DEFAULT_RAZER_IDLE_SECS, DEFAULT_RAZER_POLLING, clamp_dpi_f64,
    is_razer_writable, razer_action_tooltips, snap_idle_sleep_f64,
};

/// Live widget and control handles produced by [`build_razer_controls`] for reactive and action wiring.
pub(super) struct RazerBuiltControls {
    pub(super) editor: gtk4::Box,
    pub(super) undo_btn: gtk4::Button,
    pub(super) dpi_preset_btns: Vec<(u16, gtk4::Button)>,
    pub(super) dpi_spin: gtk4::SpinButton,
    pub(super) poll_seg: SegmentedControl<PollingRate>,
    pub(super) sleep_adj: gtk4::Adjustment,
    pub(super) sleep_scale: gtk4::Scale,
    pub(super) sleep_ro: gtk4::Label,
    pub(super) feedback: gtk4::Label,
    pub(super) read_btn: gtk4::Button,
    pub(super) apply_btn: gtk4::Button,
}

/// Downgrade all DPI preset button handles so reactive and async closures stay cycle-free.
pub(super) fn downgrade_dpi_preset_btns(
    btns: &[(u16, gtk4::Button)],
) -> Rc<Vec<(u16, glib::WeakRef<gtk4::Button>)>> {
    Rc::new(btns.iter().map(|(dpi, b)| (*dpi, b.downgrade())).collect())
}

/// Highlight the preset pill matching `active_dpi` for all still-alive buttons.
pub(super) fn update_dpi_preset_pills_weak(
    weak_btns: &[(u16, glib::WeakRef<gtk4::Button>)],
    active_dpi: u16,
) {
    for (preset, weak_btn) in weak_btns {
        if let Some(btn) = weak_btn.upgrade() {
            set_pill_active(&btn, *preset == active_dpi);
        }
    }
}

/// Build all Razer mouse control rows and append them into `razer_list`.
pub(super) fn build_razer_controls(
    runtime: &StudioRuntime,
    razer_list: &gtk4::Box,
    state: &RazerSharedState,
    razer_access: Option<AccessStatus>,
    loc: UiLocale,
) -> RazerBuiltControls {
    let editor = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    editor.set_visible(false);
    razer_list.append(&editor);
    let (dpi_preset_btns, dpi_spin) = build_dpi_row(&editor, loc);
    let poll_seg = build_polling_row(&editor, state, loc);
    let (sleep_adj, sleep_scale, sleep_ro) = build_idle_sleep_row(&editor, loc);
    let (feedback, read_btn, apply_btn, undo_btn) =
        build_action_row(runtime, razer_list, razer_access, loc);

    RazerBuiltControls {
        editor,
        undo_btn,
        dpi_preset_btns,
        dpi_spin,
        poll_seg,
        sleep_adj,
        sleep_scale,
        sleep_ro,
        feedback,
        read_btn,
        apply_btn,
    }
}

fn build_dpi_row(
    razer_list: &gtk4::Box,
    loc: UiLocale,
) -> (Vec<(u16, gtk4::Button)>, gtk4::SpinButton) {
    let dpi_row = build_list_row(
        Some("input-mouse-symbolic"),
        tr(loc, "传感器 DPI", "Sensor DPI"),
        None,
        false,
    );

    let dpi_preset_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 4);
    let mut dpi_preset_btns: Vec<(u16, gtk4::Button)> = Vec::with_capacity(RAZER_DPI_PRESETS.len());
    for preset in RAZER_DPI_PRESETS {
        let btn = make_pill_button(&preset.to_string(), preset == DEFAULT_RAZER_DPI);
        btn.add_css_class("nd-tabular");
        dpi_preset_box.append(&btn);
        dpi_preset_btns.push((preset, btn));
    }

    let dpi_adj = gtk4::Adjustment::new(
        f64::from(DEFAULT_RAZER_DPI),
        f64::from(RAZER_MIN_DPI),
        f64::from(RAZER_MAX_DPI),
        50.0,
        200.0,
        0.0,
    );
    let dpi_spin = gtk4::SpinButton::builder()
        .adjustment(&dpi_adj)
        .climb_rate(50.0)
        .digits(0)
        .numeric(true)
        .width_chars(6)
        .build();
    dpi_spin.add_css_class("nd-tabular");
    dpi_spin.update_property(&[gtk4::accessible::Property::Label(tr(
        loc,
        "Razer 鼠标传感器 DPI",
        "Razer Mouse Sensor DPI",
    ))]);
    dpi_spin.set_tooltip_text(Some(tr(
        loc,
        "精确设置 Razer 鼠标传感器 DPI (100–26000)",
        "Set exact Razer mouse sensor DPI (100–26000)",
    )));

    dpi_row.trailing.append(&dpi_preset_box);
    dpi_row.trailing.append(&dpi_spin);
    razer_list.append(&dpi_row.root);

    (dpi_preset_btns, dpi_spin)
}

fn build_polling_row(
    razer_list: &gtk4::Box,
    state: &RazerSharedState,
    loc: UiLocale,
) -> SegmentedControl<PollingRate> {
    let poll_row = build_list_row(None, tr(loc, "USB 回报率", "USB Polling Rate"), None, false);
    let poll_opts: [(PollingRate, &str, Option<&str>); 3] = [
        (PollingRate::Hz125, "125 Hz", None),
        (PollingRate::Hz500, "500 Hz", None),
        (PollingRate::Hz1000, "1000 Hz", None),
    ];
    let p_state = Rc::clone(&state.polling);
    let poll_seg = build_segmented(&poll_opts, DEFAULT_RAZER_POLLING, move |target_rate| {
        p_state.set(target_rate);
    });
    poll_seg.container.add_css_class("nd-tabular");
    poll_row.trailing.append(&poll_seg.container);
    razer_list.append(&poll_row.root);
    poll_seg
}

fn build_idle_sleep_row(
    razer_list: &gtk4::Box,
    loc: UiLocale,
) -> (gtk4::Adjustment, gtk4::Scale, gtk4::Label) {
    let sleep_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
    sleep_row.add_css_class("nd-row");
    let sleep_lbl = gtk4::Label::new(Some(tr(loc, "无线休眠延时", "Idle Sleep")));
    sleep_lbl.add_css_class("nd-row-title");
    sleep_lbl.set_width_chars(11);
    sleep_lbl.set_xalign(0.0);

    let sleep_adj = gtk4::Adjustment::new(
        f64::from(DEFAULT_RAZER_IDLE_SECS),
        f64::from(RAZER_MIN_IDLE_SECS),
        f64::from(RAZER_MAX_IDLE_SECS),
        30.0,
        60.0,
        0.0,
    );
    let sleep_scale = gtk4::Scale::new(gtk4::Orientation::Horizontal, Some(&sleep_adj));
    sleep_scale.add_css_class("nd-tactile-slider");
    sleep_scale.set_draw_value(false);
    sleep_scale.set_hexpand(true);
    sleep_scale.update_property(&[gtk4::accessible::Property::Label(tr(
        loc,
        "Razer 无线鼠标休眠延时",
        "Razer Wireless Mouse Idle Sleep Timeout",
    ))]);
    sleep_scale.set_tooltip_text(Some(tr(
        loc,
        "设置鼠标无操作进入无线低功耗休眠的等待时间 (60s–900s)",
        "Set wireless idle sleep timeout before power saving (60s–900s)",
    )));
    set_pointer(&sleep_scale);

    let sleep_ro = gtk4::Label::new(Some(&format_idle_sleep_label(DEFAULT_RAZER_IDLE_SECS, loc)));
    sleep_ro.add_css_class("nd-metric-sm");
    sleep_ro.add_css_class("nd-tabular");
    sleep_ro.set_width_chars(12);
    sleep_ro.set_xalign(1.0);

    sleep_row.append(&sleep_lbl);
    sleep_row.append(&sleep_scale);
    sleep_row.append(&sleep_ro);
    razer_list.append(&sleep_row);

    (sleep_adj, sleep_scale, sleep_ro)
}

fn build_action_row(
    runtime: &StudioRuntime,
    razer_list: &gtk4::Box,
    razer_access: Option<AccessStatus>,
    loc: UiLocale,
) -> (gtk4::Label, gtk4::Button, gtk4::Button, gtk4::Button) {
    let razer_act_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    razer_act_row.add_css_class("nd-row");
    let razer_feedback = gtk4::Label::new(Some(tr(
        loc,
        "先读取电量和当前设置。读取可能短暂唤醒鼠标。",
        "Read battery and settings first. This may briefly wake the mouse.",
    )));
    razer_feedback.add_css_class("nd-caption");
    razer_feedback.set_halign(gtk4::Align::Start);
    razer_feedback.set_hexpand(true);
    razer_feedback.set_wrap(true);
    razer_feedback.set_xalign(0.0);

    let read_razer_btn = gtk4::Button::with_label(tr(loc, "读取状态", "Read Status"));
    read_razer_btn.add_css_class("nd-pill-btn");
    set_pointer(&read_razer_btn);

    let apply_razer_btn = gtk4::Button::with_label(tr(loc, "应用设置", "Apply settings"));
    apply_razer_btn.add_css_class("nd-action-primary");
    set_pointer(&apply_razer_btn);

    let razer_writable = is_razer_writable(runtime.read_only_mode, razer_access);
    read_razer_btn.set_sensitive(razer_writable);
    apply_razer_btn.set_visible(false);
    let undo_btn = make_pill_button(tr(loc, "撤销", "Undo"), false);
    undo_btn.set_visible(false);
    undo_btn.set_tooltip_text(Some(tr(loc, "恢复上次应用前的设置。切换设备或重新扫描会清除本次记录。",
        "Restore the settings before the last change. Changing devices or rescanning clears this record.")));
    if runtime.read_only_mode {
        razer_feedback.set_text(tr(
            loc,
            "只读模式下不会向鼠标发送命令。",
            "Read-only mode sends no mouse commands.",
        ));
    } else if !razer_writable {
        razer_feedback.set_text(tr(loc, "设备权限不足。", "Access is unavailable."));
    }
    let (read_tip, apply_tip) = razer_action_tooltips(runtime.read_only_mode, razer_access, loc);
    read_razer_btn.set_tooltip_text(Some(read_tip));
    apply_razer_btn.set_tooltip_text(Some(apply_tip));

    razer_act_row.append(&razer_feedback);
    razer_act_row.append(&read_razer_btn);
    razer_act_row.append(&undo_btn);
    razer_act_row.append(&apply_razer_btn);
    razer_list.append(&razer_act_row);

    (razer_feedback, read_razer_btn, apply_razer_btn, undo_btn)
}

/// Wire DPI preset pills, DPI spin button, and idle sleep slider with cycle-safe weak refs.
pub(super) fn wire_razer_reactive_bindings(
    state: &RazerSharedState,
    built: &RazerBuiltControls,
    loc: UiLocale,
) {
    let weak_btns = downgrade_dpi_preset_btns(&built.dpi_preset_btns);

    for (preset, btn) in &built.dpi_preset_btns {
        let target_dpi = *preset;
        let all_d = Rc::clone(&weak_btns);
        let d_state = Rc::clone(&state.dpi);
        let sup = Rc::clone(&state.suppress_ui);
        let spin_w = built.dpi_spin.downgrade();
        btn.connect_clicked(move |_| {
            d_state.set(target_dpi);
            update_dpi_preset_pills_weak(&all_d, target_dpi);
            if let Some(spin) = spin_w.upgrade() {
                // Save/restore suppression flag so programmatic updates never trigger spin feedback.
                let prev = sup.replace(true);
                spin.set_value(f64::from(target_dpi));
                sup.set(prev);
            }
        });
    }

    {
        let all_d = Rc::clone(&weak_btns);
        let d_state = Rc::clone(&state.dpi);
        let sup = Rc::clone(&state.suppress_ui);
        built.dpi_spin.connect_value_changed(move |sp| {
            if sup.get() {
                return;
            }
            let dpi_val = clamp_dpi_f64(sp.value(), d_state.get());
            d_state.set(dpi_val);
            update_dpi_preset_pills_weak(&all_d, dpi_val);
        });
    }

    {
        let s_state = Rc::clone(&state.sleep_secs);
        let ro_w = built.sleep_ro.downgrade();
        let sup = Rc::clone(&state.suppress_ui);
        built.sleep_scale.connect_value_changed(move |sc| {
            if sup.get() {
                return;
            }
            let secs = snap_idle_sleep_f64(sc.value(), s_state.get());
            s_state.set(secs);
            if let Some(ro) = ro_w.upgrade() {
                ro.set_text(&format_idle_sleep_label(secs, loc));
            }
        });
    }
}
