//! Zero-network local day/night polarity scheduler UI list for `theme_packs_schedule`.
//!
//! - **What this file owns**: Mode selector (`Off`/`Fixed`/`Solar`), fixed-clock spin controls,
//!   solar latitude control, live preview row, atomic schedule persistence, and `Apply Now`.
//! - **Lifecycle safety**: All widget captures inside `commit_schedule`, `mode_seg`, and
//!   `on_fixed_change` use `glib::WeakRef` to prevent GTK closure reference cycles.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::{
    ColorMode, DayNightSchedule, current_local_minute_and_doy, default_schedule_path,
    evaluate_schedule, load_day_night_schedule, save_day_night_schedule, tr,
};
use niridesk_ipc::UiLocale;

use super::super::AppearanceSyncHooks;
use super::helpers::{
    clamp_finite, compute_fixed_clock_minutes, format_schedule_preview, toast_msg,
};
use crate::domains::{
    DomainCoordinator, build_list, build_list_row, build_segmented, make_pill_button,
};
use crate::runtime::StudioRuntime;

#[derive(Clone, Copy, PartialEq, Eq)]
enum SchedMode {
    Off,
    Fixed,
    Solar,
}

pub(super) fn build_schedule_section(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    hooks: &AppearanceSyncHooks,
    loc: UiLocale,
) -> gtk4::Box {
    let ro = runtime.read_only_mode;
    let ro_tip = tr(loc, "只读预览模式", "Read-only preview");

    let sched_path = default_schedule_path();
    let initial_sched = sched_path
        .as_deref()
        .map(load_day_night_schedule)
        .unwrap_or(DayNightSchedule::Off);
    let init_mode = match initial_sched {
        DayNightSchedule::Off => SchedMode::Off,
        DayNightSchedule::FixedClock { .. } => SchedMode::Fixed,
        DayNightSchedule::SolarLatitude { .. } => SchedMode::Solar,
    };
    let current_sched: Rc<RefCell<DayNightSchedule>> = Rc::new(RefCell::new(initial_sched));
    let updating = Rc::new(Cell::new(false));

    // Fixed Clock controls row
    let (init_day_h, init_day_m, init_night_h, init_night_m) = match initial_sched {
        DayNightSchedule::FixedClock {
            day_start_min,
            night_start_min,
        } => (
            f64::from(day_start_min / 60),
            f64::from(day_start_min % 60),
            f64::from(night_start_min / 60),
            f64::from(night_start_min % 60),
        ),
        _ => (7.0, 0.0, 19.0, 0.0),
    };
    let fixed_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
    fixed_row.add_css_class("nd-row");
    let day_lbl = gtk4::Label::new(Some(tr(loc, "浅色开始", "Day Start")));
    day_lbl.add_css_class("nd-caption");
    let day_h_spin = gtk4::SpinButton::with_range(0.0, 23.0, 1.0);
    day_h_spin.set_value(init_day_h);
    let day_sep = gtk4::Label::new(Some(":"));
    let day_m_spin = gtk4::SpinButton::with_range(0.0, 59.0, 5.0);
    day_m_spin.set_value(init_day_m);

    let night_lbl = gtk4::Label::new(Some(tr(loc, "深色开始", "Night Start")));
    night_lbl.add_css_class("nd-caption");
    night_lbl.set_margin_start(12);
    let night_h_spin = gtk4::SpinButton::with_range(0.0, 23.0, 1.0);
    night_h_spin.set_value(init_night_h);
    let night_sep = gtk4::Label::new(Some(":"));
    let night_m_spin = gtk4::SpinButton::with_range(0.0, 59.0, 5.0);
    night_m_spin.set_value(init_night_m);

    fixed_row.append(&day_lbl);
    fixed_row.append(&day_h_spin);
    fixed_row.append(&day_sep);
    fixed_row.append(&day_m_spin);
    fixed_row.append(&night_lbl);
    fixed_row.append(&night_h_spin);
    fixed_row.append(&night_sep);
    fixed_row.append(&night_m_spin);
    fixed_row.set_visible(matches!(initial_sched, DayNightSchedule::FixedClock { .. }));

    // Solar Latitude controls row
    let init_lat = match initial_sched {
        DayNightSchedule::SolarLatitude { latitude_deg } => {
            clamp_finite(latitude_deg, -89.0, 89.0, 35.0)
        }
        _ => 35.0,
    };
    let solar_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
    solar_row.add_css_class("nd-row");
    let lat_lbl = gtk4::Label::new(Some(tr(loc, "本地纬度（度）", "Latitude (deg)")));
    lat_lbl.add_css_class("nd-caption");
    let lat_spin = gtk4::SpinButton::with_range(-89.0, 89.0, 0.5);
    lat_spin.set_digits(1);
    lat_spin.set_value(init_lat);
    let solar_note = gtk4::Label::new(Some(tr(
        loc,
        "纯本地天文公式估算日出日落，无网络请求。",
        "Pure local sunrise/sunset math with zero network or GPS calls.",
    )));
    solar_note.add_css_class("nd-caption");
    solar_note.set_hexpand(true);
    solar_note.set_halign(gtk4::Align::Start);
    solar_row.append(&lat_lbl);
    solar_row.append(&lat_spin);
    solar_row.append(&solar_note);
    solar_row.set_visible(matches!(
        initial_sched,
        DayNightSchedule::SolarLatitude { .. }
    ));

    // Live transition preview row (always last visible row in `.nd-list` so hairlines stay clean)
    let preview_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    preview_row.add_css_class("nd-row");
    preview_row.add_css_class("compact");
    let preview_lbl = gtk4::Label::new(Some(&format_schedule_preview(&initial_sched, loc)));
    preview_lbl.add_css_class("nd-caption");
    preview_lbl.add_css_class("nd-tabular");
    preview_lbl.set_halign(gtk4::Align::Start);
    preview_lbl.set_hexpand(true);
    preview_row.append(&preview_lbl);

    // Helper closure to commit schedule changes & persist atomically using weak widget handles.
    let commit_schedule = {
        let sched_ref = Rc::clone(&current_sched);
        let preview_w = preview_lbl.downgrade();
        let fixed_w = fixed_row.downgrade();
        let solar_w = solar_row.downgrade();
        let path_c = sched_path;
        let rt_c = runtime.clone();
        let coord_c = coord.clone();
        Rc::new(move |next: DayNightSchedule| {
            if rt_c.read_only_mode {
                return;
            }
            *sched_ref.borrow_mut() = next;
            if let Some(f) = fixed_w.upgrade() {
                f.set_visible(matches!(next, DayNightSchedule::FixedClock { .. }));
            }
            if let Some(s) = solar_w.upgrade() {
                s.set_visible(matches!(next, DayNightSchedule::SolarLatitude { .. }));
            }
            if let Some(p) = preview_w.upgrade() {
                p.set_text(&format_schedule_preview(&next, loc));
            }
            if let Some(p) = path_c.clone() {
                let coord_err = coord_c.clone();
                coord_c.spawn_scoped(
                    &rt_c,
                    async move {
                        tokio::task::spawn_blocking(move || save_day_night_schedule(&p, &next))
                            .await
                            .map_err(|e| e.to_string())?
                            .map_err(|e| e.to_string())
                    },
                    move |res| {
                        if let Err(err) = res {
                            toast_msg(
                                &coord_err,
                                format!(
                                    "{}: {err}",
                                    tr(loc, "保存昼夜计划失败", "Failed to save schedule")
                                ),
                                4,
                            );
                        }
                    },
                );
            }
        })
    };

    // Unified hairline-grouped scheduler list (no nested `.nd-subcard`)
    let sched_list = build_list();

    let mode_lr = build_list_row(
        None,
        tr(loc, "本地昼夜自动极性计划", "Local Day/Night Polarity Schedule"),
        None,
        false,
    );
    let mode_opts = [
        (
            SchedMode::Off,
            tr(loc, "关闭", "Off"),
            Some(tr(
                loc,
                "关闭自动极性切换",
                "Disable automatic polarity switching",
            )),
        ),
        (
            SchedMode::Fixed,
            tr(loc, "定时切换", "Fixed Clock"),
            Some(tr(
                loc,
                "按固定时间切换深浅模式",
                "Switch dark/light polarity at fixed hours",
            )),
        ),
        (
            SchedMode::Solar,
            tr(loc, "太阳高度角", "Solar"),
            Some(tr(
                loc,
                "按本地纬度与天文太阳高度角估算日出日落",
                "Estimate local sunrise and sunset from latitude (NOAA)",
            )),
        ),
    ];
    let mode_seg = {
        let c = Rc::clone(&commit_schedule);
        let dh = day_h_spin.downgrade();
        let dm = day_m_spin.downgrade();
        let nh = night_h_spin.downgrade();
        let nm = night_m_spin.downgrade();
        let ls = lat_spin.downgrade();
        build_segmented(&mode_opts, init_mode, move |mode| match mode {
            SchedMode::Off => c(DayNightSchedule::Off),
            SchedMode::Fixed => {
                let (Some(dh), Some(dm), Some(nh), Some(nm)) =
                    (dh.upgrade(), dm.upgrade(), nh.upgrade(), nm.upgrade())
                else {
                    return;
                };
                let (ds, ns) =
                    compute_fixed_clock_minutes(dh.value(), dm.value(), nh.value(), nm.value());
                let safe_ns = if ds == ns { (ns + 720) % 1440 } else { ns };
                c(DayNightSchedule::FixedClock {
                    day_start_min: ds,
                    night_start_min: safe_ns,
                });
            }
            SchedMode::Solar => {
                let Some(ls) = ls.upgrade() else {
                    return;
                };
                c(DayNightSchedule::SolarLatitude {
                    latitude_deg: clamp_finite(ls.value(), -89.0, 89.0, 35.0),
                });
            }
        })
    };
    let apply_now_btn = make_pill_button(tr(loc, "立即按计划应用", "Apply Now"), false);
    if ro {
        apply_now_btn.set_sensitive(false);
        apply_now_btn.set_tooltip_text(Some(ro_tip));
        mode_seg.container.set_sensitive(false);
        day_h_spin.set_sensitive(false);
        day_m_spin.set_sensitive(false);
        night_h_spin.set_sensitive(false);
        night_m_spin.set_sensitive(false);
        lat_spin.set_sensitive(false);
    }
    mode_lr.trailing.append(&mode_seg.container);
    mode_lr.trailing.append(&apply_now_btn);

    sched_list.append(&mode_lr.root);
    sched_list.append(&fixed_row);
    sched_list.append(&solar_row);
    sched_list.append(&preview_row);

    // Wire fixed clock spin buttons
    let on_fixed_change = {
        let c = Rc::clone(&commit_schedule);
        let guard = Rc::clone(&updating);
        let dh = day_h_spin.downgrade();
        let dm = day_m_spin.downgrade();
        let nh = night_h_spin.downgrade();
        let nm = night_m_spin.downgrade();
        let sched_ref = Rc::clone(&current_sched);
        Rc::new(move || {
            if guard.get() || !matches!(*sched_ref.borrow(), DayNightSchedule::FixedClock { .. }) {
                return;
            }
            let (Some(dh), Some(dm), Some(nh), Some(nm)) =
                (dh.upgrade(), dm.upgrade(), nh.upgrade(), nm.upgrade())
            else {
                return;
            };
            let (ds, ns) =
                compute_fixed_clock_minutes(dh.value(), dm.value(), nh.value(), nm.value());
            if ds != ns {
                c(DayNightSchedule::FixedClock {
                    day_start_min: ds,
                    night_start_min: ns,
                });
            }
        })
    };
    for spin in [&day_h_spin, &day_m_spin, &night_h_spin, &night_m_spin] {
        let cb = Rc::clone(&on_fixed_change);
        spin.connect_value_changed(move |_| cb());
    }
    {
        let c = Rc::clone(&commit_schedule);
        let guard = Rc::clone(&updating);
        let sched_ref = Rc::clone(&current_sched);
        lat_spin.connect_value_changed(move |s| {
            if !guard.get() && matches!(*sched_ref.borrow(), DayNightSchedule::SolarLatitude { .. })
            {
                c(DayNightSchedule::SolarLatitude {
                    latitude_deg: clamp_finite(s.value(), -89.0, 89.0, 35.0),
                });
            }
        });
    }

    // Wire Apply Polarity Now
    {
        let rt = runtime.clone();
        let coord_c = coord.clone();
        let hooks_c = hooks.clone();
        let sched_ref = Rc::clone(&current_sched);
        apply_now_btn.connect_clicked(move |_| {
            if rt.read_only_mode {
                return;
            }
            let sched = *sched_ref.borrow();
            let (now_min, doy) = current_local_minute_and_doy();
            let ev = evaluate_schedule(&sched, now_min, doy);
            if let Some(target_mode) = ev.target_mode {
                let changed = {
                    let mut st = rt.theme_state.borrow_mut();
                    let diff = st.mode != target_mode;
                    st.mode = target_mode;
                    diff
                };
                if changed {
                    hooks_c.sync_theme_change(&rt, &coord_c, false);
                }
                let m_txt = match target_mode {
                    ColorMode::Light => tr(loc, "浅色", "Light"),
                    ColorMode::Dark => tr(loc, "深色", "Dark"),
                };
                toast_msg(
                    &coord_c,
                    match loc {
                        UiLocale::ZhCn => format!("已按本地计划应用{m_txt}模式"),
                        UiLocale::EnUs => format!("Applied {m_txt} polarity from local schedule"),
                    },
                    3,
                );
            } else {
                toast_msg(
                    &coord_c,
                    tr(
                        loc,
                        "请先选择定时或太阳高度角模式",
                        "Select Fixed Clock or Solar mode first",
                    )
                    .to_string(),
                    3,
                );
            }
        });
    }

    sched_list
}
