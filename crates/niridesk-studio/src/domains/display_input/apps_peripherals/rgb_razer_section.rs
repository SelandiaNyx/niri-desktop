//! Subsection B of `"hardware-rgb-peripherals"`: Razer DeathAdder V3 HyperSpeed
//! (`1532:00c5`) DPI, polling rate, idle sleep, battery badge, and read/apply handlers.

use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_rgb::{
    AccessStatus, HidrawDeviceInfo, MouseStatus, PollingRate, RAZER_MAX_DPI, RAZER_MAX_IDLE_SECS,
    RAZER_MIN_DPI, RAZER_MIN_IDLE_SECS, RgbError,
};

use super::rgb_helpers::{
    RAZER_DPI_PRESETS, apply_razer_settings_blocking, format_idle_sleep_label,
    format_razer_battery_badge, format_razer_status_badge, format_rgb_error_copy,
    razer_udev_permission_hint, read_razer_status_blocking,
};
use crate::domains::{
    DomainCoordinator, build_group_label, build_list, build_list_row, build_segmented,
    make_pill_button, set_badge_state, set_pill_active, set_pointer,
};
use crate::runtime::StudioRuntime;

pub(super) struct RazerSectionHandles {
    pub(super) razer_box: gtk4::Box,
    pub(super) razer_batt_badge: gtk4::Label,
    pub(super) razer_status_badge: gtk4::Label,
    pub(super) razer_udev_hint: gtk4::Label,
    pub(super) read_razer_btn: gtk4::Button,
    pub(super) apply_razer_btn: gtk4::Button,
    pub(super) trigger_razer_read: Rc<dyn Fn(bool)>,
}

#[allow(clippy::too_many_arguments)]
pub(super) fn build_razer_subsection(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    rgb_body: &gtk4::Box,
    init_razer: Option<&HidrawDeviceInfo>,
    razer_dev_path: &Rc<RefCell<Option<PathBuf>>>,
    razer_access: &Rc<Cell<Option<AccessStatus>>>,
    loc: UiLocale,
) -> RazerSectionHandles {
    // ========================================================================
    // Subsection B: Razer DeathAdder V3 HyperSpeed (`1532:00c5`)
    // ========================================================================
    let razer_box = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    razer_box.set_visible(init_razer.is_some());

    let razer_hdr = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let razer_title = build_group_label(tr(
        loc,
        "Razer 炼狱蝰蛇 V3 极速版",
        "Razer DeathAdder V3 HyperSpeed (1532:00c5)",
    ));
    razer_title.set_hexpand(true);

    let (batt_kind, batt_txt) = format_razer_battery_badge(None, razer_access.get(), loc);
    let razer_batt_badge = gtk4::Label::new(None);
    set_badge_state(&razer_batt_badge, batt_kind, &batt_txt);
    razer_batt_badge.add_css_class("nd-tabular");
    razer_batt_badge.set_visible(init_razer.is_some());

    let (rz_kind, rz_txt, rz_tip) = format_razer_status_badge(init_razer, loc);
    let razer_status_badge = gtk4::Label::new(None);
    set_badge_state(&razer_status_badge, rz_kind, &rz_txt);
    razer_status_badge.set_tooltip_text(Some(&rz_tip));

    razer_hdr.append(&razer_title);
    razer_hdr.append(&razer_batt_badge);
    razer_hdr.append(&razer_status_badge);
    razer_box.append(&razer_hdr);

    let razer_udev_hint = gtk4::Label::new(Some(razer_udev_permission_hint(loc)));
    razer_udev_hint.add_css_class("nd-badge");
    razer_udev_hint.add_css_class("nd-badge-warn");
    razer_udev_hint.set_halign(gtk4::Align::Start);
    razer_udev_hint.set_wrap(true);
    razer_udev_hint.set_xalign(0.0);
    razer_udev_hint.set_visible(matches!(
        razer_access.get(),
        Some(AccessStatus::RootOnlyNeedsUdev | AccessStatus::ReadOnly)
    ));
    razer_box.append(&razer_udev_hint);

    let razer_list = build_list();

    let razer_dpi: Rc<Cell<u16>> = Rc::new(Cell::new(1600));
    let razer_polling: Rc<Cell<PollingRate>> = Rc::new(Cell::new(PollingRate::Hz1000));
    let razer_sleep: Rc<Cell<u16>> = Rc::new(Cell::new(300));
    let suppress_razer_ui: Rc<Cell<bool>> = Rc::new(Cell::new(false));

    let dpi_row = build_list_row(
        Some("input-mouse-symbolic"),
        tr(loc, "传感器 DPI", "Sensor DPI"),
        None,
        false,
    );

    let dpi_preset_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 4);
    let dpi_preset_btns: Rc<RefCell<Vec<(u16, gtk4::Button)>>> = Rc::new(RefCell::new(Vec::new()));
    for preset in RAZER_DPI_PRESETS {
        let btn = make_pill_button(&preset.to_string(), preset == 1600);
        btn.add_css_class("nd-tabular");
        dpi_preset_box.append(&btn);
        dpi_preset_btns.borrow_mut().push((preset, btn));
    }

    let dpi_adj = gtk4::Adjustment::new(
        1600.0,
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

    let poll_row = build_list_row(None, tr(loc, "USB 回报率", "USB Polling Rate"), None, false);
    let poll_opts: [(PollingRate, &str, Option<&str>); 3] = [
        (PollingRate::Hz125, "125 Hz", None),
        (PollingRate::Hz500, "500 Hz", None),
        (PollingRate::Hz1000, "1000 Hz", None),
    ];
    let poll_seg = {
        let p_state = Rc::clone(&razer_polling);
        build_segmented(&poll_opts, PollingRate::Hz1000, move |target_rate| {
            p_state.set(target_rate);
        })
    };
    poll_seg.container.add_css_class("nd-tabular");
    poll_row.trailing.append(&poll_seg.container);
    razer_list.append(&poll_row.root);

    let sleep_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
    sleep_row.add_css_class("nd-row");
    let sleep_lbl = gtk4::Label::new(Some(tr(loc, "无线休眠延时", "Idle Sleep")));
    sleep_lbl.add_css_class("nd-row-title");
    sleep_lbl.set_width_chars(11);
    sleep_lbl.set_xalign(0.0);

    let sleep_adj = gtk4::Adjustment::new(
        300.0,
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

    let sleep_ro = gtk4::Label::new(Some(&format_idle_sleep_label(300, loc)));
    sleep_ro.add_css_class("nd-metric-sm");
    sleep_ro.add_css_class("nd-tabular");
    sleep_ro.set_width_chars(12);
    sleep_ro.set_xalign(1.0);

    sleep_row.append(&sleep_lbl);
    sleep_row.append(&sleep_scale);
    sleep_row.append(&sleep_ro);
    razer_list.append(&sleep_row);

    let razer_act_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    razer_act_row.add_css_class("nd-row");
    let razer_feedback = gtk4::Label::new(Some(tr(
        loc,
        "支持板载 DPI、USB 回报率与无线休眠写入；电量在设备可读时自动刷新。",
        "Configures onboard DPI, polling rate, and idle sleep; battery updates live when readable.",
    )));
    razer_feedback.add_css_class("nd-caption");
    razer_feedback.set_halign(gtk4::Align::Start);
    razer_feedback.set_hexpand(true);
    razer_feedback.set_wrap(true);
    razer_feedback.set_xalign(0.0);

    let read_razer_btn = gtk4::Button::with_label(tr(loc, "读取状态", "Read Status"));
    read_razer_btn.add_css_class("nd-pill-btn");
    set_pointer(&read_razer_btn);

    let apply_razer_btn = gtk4::Button::with_label(tr(loc, "应用鼠标设置", "Apply Mouse Settings"));
    apply_razer_btn.add_css_class("nd-action-primary");
    set_pointer(&apply_razer_btn);

    let razer_writable = !runtime.read_only_mode && razer_access.get() == Some(AccessStatus::ReadWrite);
    read_razer_btn.set_sensitive(razer_writable);
    apply_razer_btn.set_sensitive(razer_writable);
    if runtime.read_only_mode {
        read_razer_btn.set_tooltip_text(Some(tr(loc, "只读预览模式", "Read-only preview")));
        apply_razer_btn.set_tooltip_text(Some(tr(loc, "只读预览模式", "Read-only preview")));
    } else if razer_access.get() != Some(AccessStatus::ReadWrite) {
        let udev_tip = razer_udev_permission_hint(loc);
        read_razer_btn.set_tooltip_text(Some(udev_tip));
        apply_razer_btn.set_tooltip_text(Some(udev_tip));
    } else {
        read_razer_btn.set_tooltip_text(Some(tr(
            loc,
            "从 Razer 鼠标读取实时电量、充电状态与当前板载参数",
            "Read live battery, charging state, and current onboard settings from Razer mouse",
        )));
        apply_razer_btn.set_tooltip_text(Some(tr(
            loc,
            "将 DPI、USB 回报率与无线休眠延时写入 Razer 鼠标板载存储",
            "Write DPI, polling rate, and idle sleep timeout to Razer mouse onboard memory",
        )));
    }

    razer_act_row.append(&razer_feedback);
    razer_act_row.append(&read_razer_btn);
    razer_act_row.append(&apply_razer_btn);
    razer_list.append(&razer_act_row);
    razer_box.append(&razer_list);
    rgb_body.append(&razer_box);

    for (preset, btn) in dpi_preset_btns.borrow().iter() {
        let target_dpi = *preset;
        let all_d = Rc::clone(&dpi_preset_btns);
        let d_state = Rc::clone(&razer_dpi);
        let sup = Rc::clone(&suppress_razer_ui);
        let spin_c = dpi_spin.clone();
        btn.connect_clicked(move |_| {
            d_state.set(target_dpi);
            for (p, b) in all_d.borrow().iter() {
                set_pill_active(b, *p == target_dpi);
            }
            sup.set(true);
            spin_c.set_value(f64::from(target_dpi));
            sup.set(false);
        });
    }
    {
        let all_d = Rc::clone(&dpi_preset_btns);
        let d_state = Rc::clone(&razer_dpi);
        let sup = Rc::clone(&suppress_razer_ui);
        dpi_spin.connect_value_changed(move |sp| {
            if sup.get() {
                return;
            }
            let v = (sp.value().round() as u16).clamp(RAZER_MIN_DPI, RAZER_MAX_DPI);
            d_state.set(v);
            for (p, b) in all_d.borrow().iter() {
                set_pill_active(b, *p == v);
            }
        });
    }
    {
        let s_state = Rc::clone(&razer_sleep);
        let ro = sleep_ro.clone();
        let sup = Rc::clone(&suppress_razer_ui);
        sleep_scale.connect_value_changed(move |sc| {
            if sup.get() {
                return;
            }
            let secs = ((sc.value() / 10.0).round() as u16 * 10)
                .clamp(RAZER_MIN_IDLE_SECS, RAZER_MAX_IDLE_SECS);
            s_state.set(secs);
            ro.set_text(&format_idle_sleep_label(secs, loc));
        });
    }

    let apply_mouse_status_to_ui: Rc<dyn Fn(&MouseStatus)> = {
        let batt_b = razer_batt_badge.clone();
        let dpi_s = Rc::clone(&razer_dpi);
        let poll_s = Rc::clone(&razer_polling);
        let sleep_s = Rc::clone(&razer_sleep);
        let sup = Rc::clone(&suppress_razer_ui);
        let spin_w = dpi_spin.clone();
        let dpi_btns = Rc::clone(&dpi_preset_btns);
        let poll_seg_w = poll_seg;
        let sl_adj = sleep_adj.clone();
        let sl_ro = sleep_ro.clone();
        Rc::new(move |status: &MouseStatus| {
            let (bk, bt) =
                format_razer_battery_badge(Some(status.battery), Some(AccessStatus::ReadWrite), loc);
            set_badge_state(&batt_b, bk, &bt);
            batt_b.set_visible(true);

            let dpi_val = status.dpi.x.clamp(RAZER_MIN_DPI, RAZER_MAX_DPI);
            dpi_s.set(dpi_val);
            sup.set(true);
            spin_w.set_value(f64::from(dpi_val));
            for (p, b) in dpi_btns.borrow().iter() {
                set_pill_active(b, *p == dpi_val);
            }
            if let Ok(rate) = PollingRate::from_hz(status.polling_rate_hz) {
                poll_s.set(rate);
                poll_seg_w.set_active(rate);
            }
            let sleep_val = status
                .idle_sleep_seconds
                .clamp(RAZER_MIN_IDLE_SECS, RAZER_MAX_IDLE_SECS);
            sleep_s.set(sleep_val);
            sl_adj.set_value(f64::from(sleep_val));
            sl_ro.set_text(&format_idle_sleep_label(sleep_val, loc));
            sup.set(false);
        })
    };

    let trigger_razer_read: Rc<dyn Fn(bool)> = {
        let rt = runtime.clone();
        let coord_c = coord.clone();
        let path_ref = Rc::clone(razer_dev_path);
        let apply_ui = Rc::clone(&apply_mouse_status_to_ui);
        let read_b = read_razer_btn.clone();
        let apply_b = apply_razer_btn.clone();
        let fb_lbl = razer_feedback.clone();
        let rz_acc_t = Rc::clone(razer_access);
        Rc::new(move |show_toast: bool| {
            if rt.read_only_mode {
                return;
            }
            let cached_path = path_ref.borrow().clone();
            read_b.set_sensitive(false);
            apply_b.set_sensitive(false);

            let read_done = read_b.clone();
            let apply_done = apply_b.clone();
            let fb_done = fb_lbl.clone();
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
                    let writable = !ro_done && rz_acc_done.get() == Some(AccessStatus::ReadWrite);
                    read_done.set_sensitive(writable);
                    apply_done.set_sensitive(writable);
                    match res {
                        Ok(status) => {
                            apply_ui_done(&status);
                            let msg = match loc {
                                UiLocale::ZhCn => format!(
                                    "已读取 Razer 鼠标状态：{} DPI · {} Hz · 电量 {}%。",
                                    status.dpi.x, status.polling_rate_hz, status.battery.percent
                                ),
                                UiLocale::EnUs => format!(
                                    "Loaded Razer mouse status: {} DPI · {} Hz · {}% battery.",
                                    status.dpi.x, status.polling_rate_hz, status.battery.percent
                                ),
                            };
                            fb_done.set_text(&msg);
                            if show_toast {
                                coord_done.toast(&msg);
                            }
                        }
                        Err(err) => {
                            let msg = format_rgb_error_copy(&err, loc);
                            fb_done.set_text(&msg);
                            if show_toast {
                                coord_done.toast(&msg);
                            }
                        }
                    }
                },
            );
        })
    };

    {
        let read_fn = Rc::clone(&trigger_razer_read);
        read_razer_btn.connect_clicked(move |_| {
            read_fn(true);
        });
    }

    {
        let rt = runtime.clone();
        let coord_c = coord.clone();
        let path_ref = Rc::clone(razer_dev_path);
        let d_state = Rc::clone(&razer_dpi);
        let p_state = Rc::clone(&razer_polling);
        let s_state = Rc::clone(&razer_sleep);
        let batt_b = razer_batt_badge.clone();
        let read_b = read_razer_btn.clone();
        let fb_lbl = razer_feedback;
        let spin_apply = dpi_spin;
        let rz_acc_c = Rc::clone(razer_access);

        apply_razer_btn.connect_clicked(move |btn| {
            if rt.read_only_mode || rz_acc_c.get() != Some(AccessStatus::ReadWrite) {
                return;
            }
            spin_apply.update();
            let dpi_val = (spin_apply.value_as_int().clamp(i32::from(RAZER_MIN_DPI), i32::from(RAZER_MAX_DPI)) as u16)
                .clamp(RAZER_MIN_DPI, RAZER_MAX_DPI);
            d_state.set(dpi_val);
            let poll_val = p_state.get();
            let sleep_val = s_state.get().clamp(RAZER_MIN_IDLE_SECS, RAZER_MAX_IDLE_SECS);
            let cached_path = path_ref.borrow().clone();

            btn.set_sensitive(false);
            read_b.set_sensitive(false);
            fb_lbl.set_text(tr(
                loc,
                "正在写入 Razer 鼠标板载参数…",
                "Applying Razer mouse onboard settings…",
            ));

            let btn_done = btn.clone();
            let read_done = read_b.clone();
            let batt_done = batt_b.clone();
            let fb_done = fb_lbl.clone();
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
                    let writable = !ro_done && rz_acc_done.get() == Some(AccessStatus::ReadWrite);
                    btn_done.set_sensitive(writable);
                    read_done.set_sensitive(writable);
                    match res {
                        Ok(summary) => {
                            if let Some(batt) = summary.battery {
                                let (bk, bt) = format_razer_battery_badge(
                                    Some(batt),
                                    Some(AccessStatus::ReadWrite),
                                    loc,
                                );
                                set_badge_state(&batt_done, bk, &bt);
                                batt_done.set_visible(true);
                            }
                            let msg = match loc {
                                UiLocale::ZhCn => format!(
                                    "已应用 Razer 鼠标设置：{} DPI · {} Hz · 休眠 {}s。",
                                    summary.dpi.x,
                                    summary.polling_rate.as_hz(),
                                    summary.idle_sleep_seconds
                                ),
                                UiLocale::EnUs => format!(
                                    "Applied Razer mouse settings: {} DPI · {} Hz · {}s idle sleep.",
                                    summary.dpi.x,
                                    summary.polling_rate.as_hz(),
                                    summary.idle_sleep_seconds
                                ),
                            };
                            fb_done.set_text(&msg);
                            coord_done.toast(&msg);
                        }
                        Err(err) => {
                            let msg = format_rgb_error_copy(&err, loc);
                            fb_done.set_text(&msg);
                            coord_done.toast(&msg);
                        }
                    }
                },
            );
        });
    }

    RazerSectionHandles {
        razer_box,
        razer_batt_badge,
        razer_status_badge,
        razer_udev_hint,
        read_razer_btn,
        apply_razer_btn,
        trigger_razer_read,
    }
}
