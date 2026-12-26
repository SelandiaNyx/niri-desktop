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

/// Maximum normalized diagnostic error characters displayed in schedule save toasts.
const MAX_ERROR_TOAST_CHARS: usize = 240;

/// Returns `true` for the canonical 17 Unicode Bidi, invisible format, ZWSP, and BOM chars.
const fn is_bidi_or_invisible_format(ch: char) -> bool {
    matches!(
        ch,
        '\u{061C}'
            | '\u{200B}'..='\u{200F}'
            | '\u{202A}'..='\u{202E}'
            | '\u{2060}'
            | '\u{2066}'..='\u{2069}'
            | '\u{FEFF}'
    )
}

/// Whitespace-first Bidi/control sanitization for diagnostic error text passed to `toast_msg`.
fn sanitize_error_text(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len().min(MAX_ERROR_TOAST_CHARS.saturating_mul(4)));
    let mut out_len = 0_usize;
    let mut pending_space = false;
    let mut truncated = false;
    for ch in raw.chars() {
        if ch.is_whitespace() {
            pending_space = !out.is_empty();
            continue;
        }
        if ch.is_control() || is_bidi_or_invisible_format(ch) {
            continue;
        }
        let need = usize::from(pending_space && ch != '…') + 1;
        if out_len.saturating_add(need) > MAX_ERROR_TOAST_CHARS {
            truncated = true;
            break;
        }
        if pending_space && ch != '…' {
            out.push(' ');
            out_len += 1;
        }
        pending_space = false;
        out.push(ch);
        out_len += 1;
    }
    if truncated {
        while out_len >= MAX_ERROR_TOAST_CHARS && out.pop().is_some() {
            out_len -= 1;
        }
        while out.ends_with(' ') {
            out.pop();
        }
        out.push('…');
    }
    out
}

pub(super) fn build_schedule_section(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    hooks: &AppearanceSyncHooks,
    loc: UiLocale,
) -> gtk4::Box {
    let ro = runtime.read_only_mode;
    let ro_tip = tr(loc, "只读预览模式", "Read-only preview");

    // Initialize immediately with Off to keep GTK main thread free of synchronous file I/O;
    // the persisted schedule is hydrated asynchronously via `spawn_scoped` below.
    let sched_path = default_schedule_path();
    let initial_sched = DayNightSchedule::Off;
    let init_mode = SchedMode::Off;
    let current_sched: Rc<RefCell<DayNightSchedule>> = Rc::new(RefCell::new(initial_sched));
    let updating = Rc::new(Cell::new(false));
    let user_modified = Rc::new(Cell::new(false));

    // Fixed Clock controls row (defaults to 07:00 / 19:00 until async hydration completes)
    let fixed_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
    fixed_row.add_css_class("nd-row");
    let day_lbl = gtk4::Label::new(Some(tr(loc, "浅色开始", "Day Start")));
    day_lbl.add_css_class("nd-caption");
    let day_h_spin = gtk4::SpinButton::with_range(0.0, 23.0, 1.0);
    day_h_spin.set_value(7.0);
    let day_sep = gtk4::Label::new(Some(":"));
    let day_m_spin = gtk4::SpinButton::with_range(0.0, 59.0, 5.0);
    day_m_spin.set_value(0.0);

    let night_lbl = gtk4::Label::new(Some(tr(loc, "深色开始", "Night Start")));
    night_lbl.add_css_class("nd-caption");
    night_lbl.set_margin_start(12);
    let night_h_spin = gtk4::SpinButton::with_range(0.0, 23.0, 1.0);
    night_h_spin.set_value(19.0);
    let night_sep = gtk4::Label::new(Some(":"));
    let night_m_spin = gtk4::SpinButton::with_range(0.0, 59.0, 5.0);
    night_m_spin.set_value(0.0);

    fixed_row.append(&day_lbl);
    fixed_row.append(&day_h_spin);
    fixed_row.append(&day_sep);
    fixed_row.append(&day_m_spin);
    fixed_row.append(&night_lbl);
    fixed_row.append(&night_h_spin);
    fixed_row.append(&night_sep);
    fixed_row.append(&night_m_spin);
    fixed_row.set_visible(false);

    // Solar Latitude controls row (defaults to 35.0° until async hydration completes)
    let solar_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
    solar_row.add_css_class("nd-row");
    let lat_lbl = gtk4::Label::new(Some(tr(loc, "本地纬度（度）", "Latitude (deg)")));
    lat_lbl.add_css_class("nd-caption");
    let lat_spin = gtk4::SpinButton::with_range(-89.0, 89.0, 0.5);
    lat_spin.set_digits(1);
    lat_spin.set_value(35.0);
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
    solar_row.set_visible(false);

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
        let path_c = sched_path.clone();
        let rt_c = runtime.clone();
        let coord_c = coord.clone();
        let user_mod_c = Rc::clone(&user_modified);
        Rc::new(move |next: DayNightSchedule| {
            if rt_c.read_only_mode {
                return;
            }
            user_mod_c.set(true);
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
                            let clean_err = sanitize_error_text(&err);
                            toast_msg(
                                &coord_err,
                                format!(
                                    "{}: {clean_err}",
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

    // Hydrate persisted schedule off the GTK main thread using only weak widget handles.
    if let Some(load_path) = sched_path {
        let sched_ref = Rc::clone(&current_sched);
        let guard = Rc::clone(&updating);
        let user_mod = Rc::clone(&user_modified);
        let mode_seg_w = mode_seg.downgrade();
        let fixed_w = fixed_row.downgrade();
        let solar_w = solar_row.downgrade();
        let preview_w = preview_lbl.downgrade();
        let dh_w = day_h_spin.downgrade();
        let dm_w = day_m_spin.downgrade();
        let nh_w = night_h_spin.downgrade();
        let nm_w = night_m_spin.downgrade();
        let ls_w = lat_spin.downgrade();
        coord.spawn_scoped(
            runtime,
            async move {
                tokio::task::spawn_blocking(move || load_day_night_schedule(&load_path))
                    .await
                    .ok()
            },
            move |loaded_opt| {
                if user_mod.get() {
                    return;
                }
                let Some(loaded) = loaded_opt else {
                    return;
                };
                *sched_ref.borrow_mut() = loaded;
                guard.set(true);
                let mode = match loaded {
                    DayNightSchedule::Off => SchedMode::Off,
                    DayNightSchedule::FixedClock { .. } => SchedMode::Fixed,
                    DayNightSchedule::SolarLatitude { .. } => SchedMode::Solar,
                };
                mode_seg_w.set_active(mode);
                match loaded {
                    DayNightSchedule::FixedClock {
                        day_start_min,
                        night_start_min,
                    } => {
                        if let Some(dh) = dh_w.upgrade() {
                            dh.set_value(f64::from((day_start_min / 60).min(23)));
                        }
                        if let Some(dm) = dm_w.upgrade() {
                            dm.set_value(f64::from((day_start_min % 60).min(59)));
                        }
                        if let Some(nh) = nh_w.upgrade() {
                            nh.set_value(f64::from((night_start_min / 60).min(23)));
                        }
                        if let Some(nm) = nm_w.upgrade() {
                            nm.set_value(f64::from((night_start_min % 60).min(59)));
                        }
                    }
                    DayNightSchedule::SolarLatitude { latitude_deg } => {
                        if let Some(ls) = ls_w.upgrade() {
                            ls.set_value(clamp_finite(latitude_deg, -89.0, 89.0, 35.0));
                        }
                    }
                    DayNightSchedule::Off => {}
                }
                if let Some(f) = fixed_w.upgrade() {
                    f.set_visible(matches!(loaded, DayNightSchedule::FixedClock { .. }));
                }
                if let Some(s) = solar_w.upgrade() {
                    s.set_visible(matches!(loaded, DayNightSchedule::SolarLatitude { .. }));
                }
                if let Some(p) = preview_w.upgrade() {
                    p.set_text(&format_schedule_preview(&loaded, loc));
                }
                guard.set(false);
            },
        );
    }

    sched_list
}
