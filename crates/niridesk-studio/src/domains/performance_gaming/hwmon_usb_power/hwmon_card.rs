//! Card `"perf-hwmon-matrix"` (`"sensors"` sub-tab) — full-system `hwmon` thermal & fan matrix.
//!
//! - **What this file owns**: [`build_hwmon_matrix_card`] with category filter pills, live
//!   temperature/RPM level bars and restricted Studio refresh. Storage
//!   opens the existing drive health card. Unknown chips stay on demand.
//! - **Does NOT own**: USB/battery/logind controls (`usb_power_card.rs`).
//! - **Safety boundaries**: Strictly read-only async probing; dynamic sensor/chip names carry
//!   `.nd-user-content`.

mod deferred;

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::{StudioTab, UiLocale};
use niridesk_sys::{HwmonSensorReading, hardware_control::probe_studio_sensors};

use crate::domains::{
    BadgeKind, DomainCoordinator, build_list, build_section_card, clear_box_children,
    configure_ellipsize, make_pill_button, set_badge_state, set_pill_active,
};
use crate::runtime::StudioRuntime;

use super::helpers::{HwmonFilter, classify_temp_severity};

/// Build Card `"perf-hwmon-matrix"` for Sub-Tab 2 (`"sensors"`).
pub fn build_hwmon_matrix_card(runtime: &StudioRuntime, coord: &DomainCoordinator) -> gtk4::Box {
    let loc = runtime.theme_state.borrow().locale;
    let (card, actions, body) = build_section_card(
        tr(
            loc,
            "全系统 hwmon 温度与风扇矩阵",
            "Full-System hwmon Thermal & Fan Matrix",
        ),
        Some(tr(
            loc,
            "刷新只读取可识别的处理器、显卡和主板传感器。选择存储可逐盘检查，其他传感器可单独读取。",
            "Refresh checks recognized CPU, GPU and board sensors. Choose Storage to check a drive or review other sensors individually.",
        )),
    );

    let count_badge = gtk4::Label::new(Some(tr(loc, "探测中…", "Probing...")));
    count_badge.add_css_class("nd-badge");
    count_badge.add_css_class("nd-tabular");
    let refresh_btn = make_pill_button(tr(loc, "刷新传感器", "Refresh"), false);
    actions.append(&count_badge);
    actions.append(&refresh_btn);

    // Filter pills row
    let active_filter = Rc::new(Cell::new(HwmonFilter::All));
    let filter_bar = gtk4::FlowBox::builder()
        .selection_mode(gtk4::SelectionMode::None)
        .row_spacing(6)
        .column_spacing(6)
        .max_children_per_line(6)
        .hexpand(true)
        .build();
    // Store weak button refs so filter clicks never form N-way strong GTK button cycles.
    let mut raw_filter_btns: Vec<(HwmonFilter, gtk4::Button)> = Vec::new();
    let mut weak_filter_btns: Vec<(HwmonFilter, glib::WeakRef<gtk4::Button>)> = Vec::new();
    for f in HwmonFilter::ALL {
        let btn = make_pill_button(f.label(loc), f == HwmonFilter::All);
        filter_bar.insert(&btn, -1);
        if let Some(child) = filter_bar.last_child() {
            child.set_focusable(false);
        }
        weak_filter_btns.push((f, btn.downgrade()));
        raw_filter_btns.push((f, btn));
    }
    let filter_btns: Rc<Vec<(HwmonFilter, glib::WeakRef<gtk4::Button>)>> =
        Rc::new(weak_filter_btns);
    body.append(&filter_bar);

    let list_box = build_list();
    let init_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    init_row.add_css_class("nd-row");
    let init_lbl = gtk4::Label::new(Some(tr(
        loc,
        "正在读取可识别的传感器…",
        "Reading recognized sensors…",
    )));
    init_lbl.add_css_class("nd-caption");
    init_lbl.set_halign(gtk4::Align::Start);
    init_row.append(&init_lbl);
    list_box.append(&init_row);

    let list_scroller = gtk4::ScrolledWindow::builder()
        .hscrollbar_policy(gtk4::PolicyType::Never)
        .vscrollbar_policy(gtk4::PolicyType::Automatic)
        .min_content_height(180)
        .max_content_height(380)
        .propagate_natural_height(true)
        .hexpand(true)
        .child(&list_box)
        .build();
    body.append(&list_scroller);
    let custom = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    body.append(&custom);

    let cached_sensors: Rc<RefCell<Vec<HwmonSensorReading>>> = Rc::new(RefCell::new(Vec::new()));
    let probed_once = Rc::new(Cell::new(false));

    let render_sensors: Rc<dyn Fn()> = {
        let data_r = Rc::clone(&cached_sensors);
        let probed_r = Rc::clone(&probed_once);
        let filt_r = Rc::clone(&active_filter);
        let lb_w = list_box.downgrade();
        let cb_w = count_badge.downgrade();

        Rc::new(move || {
            let (Some(lb), Some(cb)) = (lb_w.upgrade(), cb_w.upgrade()) else {
                return;
            };
            clear_box_children(&lb);
            if !probed_r.get() {
                cb.set_text(tr(loc, "探测中…", "Probing..."));
                let lbl = gtk4::Label::new(Some(tr(
                    loc,
                    "正在读取可识别的传感器…",
                    "Reading recognized sensors…",
                )));
                lbl.add_css_class("nd-caption");
                lbl.set_halign(gtk4::Align::Start);
                lb.append(&lbl);
                return;
            }

            let all = data_r.borrow();
            let filt = filt_r.get();
            let visible: Vec<&HwmonSensorReading> =
                all.iter().filter(|s| filt.matches(s)).collect();

            cb.set_text(&match loc {
                UiLocale::ZhCn => format!("{} / {} 项传感器", visible.len(), all.len()),
                UiLocale::EnUs => format!("{} / {} Sensors", visible.len(), all.len()),
            });

            if all.is_empty() {
                let empty = gtk4::Label::new(Some(tr(
                    loc,
                    "暂无可自动读取的温度或风扇数据。",
                    "No automatic temperature or fan readings available.",
                )));
                empty.add_css_class("nd-caption");
                empty.set_halign(gtk4::Align::Start);
                empty.set_xalign(0.0);
                empty.set_wrap(true);
                lb.append(&empty);
                return;
            }

            if visible.is_empty() {
                let empty = gtk4::Label::new(Some(tr(
                    loc,
                    "当前筛选分类下暂无传感器读数，可切换至「全部」查看。",
                    "Select All to view readings in other categories.",
                )));
                empty.add_css_class("nd-caption");
                empty.set_halign(gtk4::Align::Start);
                empty.set_xalign(0.0);
                empty.set_wrap(true);
                lb.append(&empty);
                return;
            }

            for sensor in visible {
                let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
                row.add_css_class("nd-row");
                row.add_css_class("compact");

                let cat_badge = gtk4::Label::new(Some(sensor.category.label(loc.is_zh())));
                cat_badge.add_css_class("nd-badge");
                cat_badge.set_valign(gtk4::Align::Center);
                row.append(&cat_badge);

                let info_col = gtk4::Box::new(gtk4::Orientation::Vertical, 1);
                info_col.set_hexpand(true);
                let lbl = gtk4::Label::new(Some(&sensor.label));
                lbl.add_css_class("nd-row-title");
                lbl.add_css_class("nd-user-content");
                lbl.set_halign(gtk4::Align::Start);
                configure_ellipsize(&lbl, 34);

                let chip = gtk4::Label::new(Some(&sensor.chip_name));
                chip.add_css_class("nd-caption");
                chip.add_css_class("nd-user-content");
                chip.set_halign(gtk4::Align::Start);
                configure_ellipsize(&chip, 30);

                info_col.append(&lbl);
                info_col.append(&chip);
                row.append(&info_col);

                if let Some(temp_c) = sensor.temp_c {
                    let (kind, sev_txt, frac) =
                        classify_temp_severity(temp_c, sensor.category, loc);

                    let bar = gtk4::ProgressBar::new();
                    bar.add_css_class("nd-meter");
                    match kind {
                        BadgeKind::Warn => bar.add_css_class("warn"),
                        BadgeKind::Err => bar.add_css_class("err"),
                        _ => {}
                    }
                    bar.set_fraction(frac);
                    bar.set_size_request(96, -1);
                    bar.set_valign(gtk4::Align::Center);
                    bar.update_property(&[gtk4::accessible::Property::Label(&sensor.label)]);

                    let val_badge = gtk4::Label::new(None);
                    let temp_txt = if temp_c.is_finite() {
                        format!("{temp_c:.1}°C")
                    } else {
                        "—".to_string()
                    };
                    set_badge_state(&val_badge, kind, &temp_txt);
                    val_badge.add_css_class("nd-tabular");

                    let sev_badge = gtk4::Label::new(None);
                    set_badge_state(&sev_badge, kind, sev_txt);

                    row.append(&bar);
                    row.append(&val_badge);
                    row.append(&sev_badge);
                } else if let Some(rpm) = sensor.fan_rpm {
                    let bar = gtk4::ProgressBar::new();
                    bar.add_css_class("nd-meter");
                    bar.add_css_class("secondary");
                    bar.set_fraction((f64::from(rpm) / 3500.0).clamp(0.0, 1.0));
                    bar.set_size_request(96, -1);
                    bar.set_valign(gtk4::Align::Center);
                    bar.update_property(&[gtk4::accessible::Property::Label(&sensor.label)]);

                    let rpm_badge = gtk4::Label::new(None);
                    let rpm_txt = match loc {
                        UiLocale::ZhCn => format!("{rpm} 转/分"),
                        UiLocale::EnUs => format!("{rpm} RPM"),
                    };
                    set_badge_state(&rpm_badge, BadgeKind::Accent, &rpm_txt);
                    rpm_badge.add_css_class("nd-tabular");

                    row.append(&bar);
                    row.append(&rpm_badge);
                }

                lb.append(&row);
            }
        })
    };

    for (filt, btn) in raw_filter_btns {
        if filt == HwmonFilter::Storage {
            let jump = coord.clone();
            btn.set_tooltip_text(Some(tr(
                loc,
                "选择磁盘并检查健康状态",
                "Choose a drive for a health check",
            )));
            btn.connect_clicked(move |_| {
                jump.navigate_to(StudioTab::StorageServices, "storage-smart-fstab")
            });
            continue;
        }
        let target = filt;
        let filt_r = Rc::clone(&active_filter);
        let all_b = Rc::clone(&filter_btns);
        let render_fn = Rc::clone(&render_sensors);
        btn.connect_clicked(move |_| {
            filt_r.set(target);
            for (f, b_weak) in all_b.iter() {
                if let Some(b) = b_weak.upgrade() {
                    set_pill_active(&b, *f == target);
                }
            }
            render_fn();
        });
    }

    let run_probe: Rc<dyn Fn()> = {
        let deferred = deferred::Panel {
            rt: runtime.clone(),
            coord: coord.clone(),
            loc,
            generation: Rc::new(Cell::new(0)),
        };
        let custom = custom.downgrade();
        let rt_p = runtime.clone();
        let coord_p = coord.clone();
        let cache_r = Rc::clone(&cached_sensors);
        let probed_r = Rc::clone(&probed_once);
        let render_fn = Rc::clone(&render_sensors);
        let btn_w = refresh_btn.downgrade();
        let cb_w = count_badge.downgrade();
        let lb_w = list_box.downgrade();
        Rc::new(move || {
            let Some(btn) = btn_w.upgrade() else {
                return;
            };
            if !btn.is_sensitive() {
                return;
            }
            btn.set_sensitive(false);
            let ticket = deferred.generation.get().saturating_add(1);
            deferred.generation.set(ticket);
            let deferred = deferred.clone();
            let custom = custom.clone();
            if let Some(area) = custom.upgrade() {
                clear_box_children(&area);
            }
            let cache_done = Rc::clone(&cache_r);
            let probed_done = Rc::clone(&probed_r);
            let render_done = Rc::clone(&render_fn);
            let btn_fin = btn_w.clone();
            let cb_fin = cb_w.clone();
            let lb_fin = lb_w.clone();
            let coord_fin = coord_p.clone();
            coord_p.spawn_scoped(
                &rt_p,
                async move {
                    tokio::task::spawn_blocking(probe_studio_sensors)
                        .await
                        .map_err(|e| e.to_string())
                },
                move |res| {
                    if deferred.generation.get() != ticket {
                        return;
                    }
                    if let Some(btn) = btn_fin.upgrade() {
                        btn.set_sensitive(true);
                    }
                    match res {
                        Ok(sensors) => {
                            if let Some(area) = custom.upgrade() {
                                deferred.populate(&area, sensors.deferred);
                            }
                            *cache_done.borrow_mut() = sensors.readings;
                            probed_done.set(true);
                            render_done();
                        }
                        Err(err) => {
                            if let Some(cb) = cb_fin.upgrade() {
                                set_badge_state(
                                    &cb,
                                    BadgeKind::Err,
                                    tr(loc, "探测失败", "Probe Failed"),
                                );
                            }
                            let msg = match loc {
                                UiLocale::ZhCn => format!("采集 hwmon 传感器失败：{err}"),
                                UiLocale::EnUs => format!("Failed probing hwmon sensors: {err}"),
                            };
                            if !probed_done.get()
                                && let Some(lb) = lb_fin.upgrade()
                            {
                                clear_box_children(&lb);
                                let err_lbl = gtk4::Label::new(Some(&msg));
                                err_lbl.add_css_class("nd-caption");
                                err_lbl.add_css_class("nd-user-content");
                                err_lbl.set_halign(gtk4::Align::Start);
                                err_lbl.set_xalign(0.0);
                                err_lbl.set_wrap(true);
                                lb.append(&err_lbl);
                            }
                            coord_fin.toast(&msg);
                        }
                    }
                },
            );
        })
    };

    {
        let rp = Rc::clone(&run_probe);
        refresh_btn.connect_clicked(move |_| rp());
    }

    run_probe();
    card
}
