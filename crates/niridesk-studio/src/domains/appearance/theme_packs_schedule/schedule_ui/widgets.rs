//! Existing Studio list and pill controls for a local draft. The editor
//! owns child controls only. Its parent list holds the controller lease.
//! Each spin control has an explicit label for assistive technology.

use super::super::helpers::{format_schedule_preview_at, resolve_fixed_clock_update};
use super::{Mode, Settings};
use crate::domains::{
    SegmentedControl, build_list, build_list_row, build_segmented, make_pill_button,
};
use gtk4::prelude::*;
use niridesk_design::{DayNightSchedule, tr};
use niridesk_ipc::UiLocale;

pub(super) struct Widgets {
    pub modes: SegmentedControl<Mode>,
    pub clock: [gtk4::SpinButton; 4],
    pub latitude: gtk4::SpinButton,
    pub status: gtk4::Label,
    pub undo_hint: gtk4::Label,
    pub save: gtk4::Button,
    pub undo: gtk4::Button,
    pub refresh: gtk4::Button,
    pub apply: gtk4::Button,
    day: gtk4::Widget,
    night: gtk4::Widget,
    solar: gtk4::Widget,
    preview: gtk4::Label,
}

fn caption() -> gtk4::Label {
    gtk4::Label::builder()
        .wrap(true)
        .xalign(0.0)
        .hexpand(true)
        .css_classes(["nd-caption"])
        .build()
}

fn spin(min: f64, max: f64, step: f64, name: &str) -> gtk4::SpinButton {
    let spin = gtk4::SpinButton::with_range(min, max, step);
    spin.set_numeric(true);
    spin.update_property(&[gtk4::accessible::Property::Label(name)]);
    spin
}

impl Widgets {
    pub(super) fn build(loc: UiLocale, on_mode: impl Fn(Mode) + 'static) -> (gtk4::Box, Self) {
        let list = build_list();
        let modes = build_segmented(
            &[
                (Mode::Off, tr(loc, "关闭", "Off"), None),
                (
                    Mode::FixedClock,
                    tr(loc, "定时", "Clock"),
                    Some(tr(loc, "按本地时间切换深浅色", "Switch by local time")),
                ),
                (
                    Mode::SolarLatitude,
                    tr(loc, "日出日落", "Solar"),
                    Some(tr(
                        loc,
                        "按本地纬度估算日出日落",
                        "Estimate sunrise and sunset from latitude",
                    )),
                ),
            ],
            Mode::Off,
            on_mode,
        );
        let row = build_list_row(None, tr(loc, "昼夜配色", "Day and night"), None, false);
        row.trailing.append(&modes.container);
        list.append(&row.root);

        let clock = [
            spin(0., 23., 1., tr(loc, "浅色开始小时", "Light start hour")),
            spin(0., 59., 1., tr(loc, "浅色开始分钟", "Light start minute")),
            spin(0., 23., 1., tr(loc, "深色开始小时", "Dark start hour")),
            spin(0., 59., 1., tr(loc, "深色开始分钟", "Dark start minute")),
        ];
        let time_row = |title: &str, offset: usize| {
            let row = build_list_row(None, title, None, false);
            row.trailing.append(&clock[offset]);
            row.trailing.append(&gtk4::Label::new(Some(":")));
            row.trailing.append(&clock[offset + 1]);
            list.append(&row.root);
            row.root
        };
        let day = time_row(tr(loc, "浅色开始", "Light starts"), 0);
        let night = time_row(tr(loc, "深色开始", "Dark starts"), 2);
        let latitude = spin(-90., 90., 0.5, tr(loc, "本地纬度", "Local latitude"));
        latitude.set_digits(4);
        let solar = build_list_row(
            None,
            tr(loc, "本地纬度（度）", "Latitude in degrees"),
            Some(tr(
                loc,
                "仅在本机估算，不使用网络或定位。",
                "Calculated locally without network or location access.",
            )),
            false,
        );
        solar.trailing.append(&latitude);
        list.append(&solar.root);

        let details = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
        details.add_css_class("nd-row");
        let preview = caption();
        preview.add_css_class("nd-tabular");
        let status = caption();
        let undo_hint = caption();
        for label in [&preview, &status, &undo_hint] {
            details.append(label);
        }
        list.append(&details);

        let controls = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
        controls.add_css_class("nd-row");
        let save = make_pill_button(tr(loc, "保存计划", "Save"), true);
        let undo = make_pill_button(tr(loc, "撤销计划", "Undo"), false);
        let refresh = make_pill_button(tr(loc, "刷新", "Refresh"), false);
        let apply = make_pill_button(tr(loc, "立即应用", "Apply Now"), false);
        for button in [&save, &undo, &refresh, &apply] {
            controls.append(button);
        }
        list.append(&controls);
        (
            list,
            Self {
                modes,
                clock,
                latitude,
                status,
                undo_hint,
                save,
                undo,
                refresh,
                apply,
                day,
                night,
                solar: solar.root,
                preview,
            },
        )
    }

    pub(super) fn load(&self, source: Settings) {
        self.modes.set_active(source.mode);
        let day = source.day_start_min;
        let night = source.night_start_min;
        for (spin, value) in self
            .clock
            .iter()
            .zip([day / 60, day % 60, night / 60, night % 60])
        {
            spin.set_value(f64::from(value));
        }
        self.latitude.set_value(source.latitude_deg);
    }

    pub(super) fn draft(
        &self,
        mode: Mode,
        stored: Settings,
        latitude_changed: bool,
    ) -> Option<Settings> {
        let mut next = Settings { mode, ..stored };
        match mode {
            Mode::FixedClock => {
                let [dh, dm, nh, nm] = &self.clock;
                (next.day_start_min, next.night_start_min) = resolve_fixed_clock_update(
                    stored.day_start_min,
                    stored.night_start_min,
                    dh.value(),
                    dm.value(),
                    nh.value(),
                    nm.value(),
                )
                .ok()?;
            }
            Mode::SolarLatitude if latitude_changed => next.latitude_deg = self.latitude.value(),
            _ => (),
        }
        next.is_valid().then_some(next)
    }

    pub(super) fn display(&self, mode: Mode, editable: bool) {
        self.day.set_visible(mode == Mode::FixedClock);
        self.night.set_visible(mode == Mode::FixedClock);
        self.solar.set_visible(mode == Mode::SolarLatitude);
        self.modes.set_sensitive(editable);
        for widget in [&self.day, &self.night, &self.solar] {
            widget.set_sensitive(editable);
        }
    }

    pub(super) fn preview(
        &self,
        draft: Option<Settings>,
        zone: Option<&glib::TimeZone>,
        loc: UiLocale,
    ) {
        let now = zone.and_then(|zone| glib::DateTime::now(zone).ok());
        let (Some(draft), Some(now)) = (draft, now) else {
            self.preview.set_visible(false);
            return;
        };
        let schedule = match draft.mode {
            Mode::Off => DayNightSchedule::Off,
            Mode::FixedClock => DayNightSchedule::FixedClock {
                day_start_min: draft.day_start_min,
                night_start_min: draft.night_start_min,
            },
            Mode::SolarLatitude => DayNightSchedule::SolarLatitude {
                latitude_deg: draft.latitude_deg,
            },
        };
        let minute = (now.hour() * 60 + now.minute()) as u16;
        let day = now.day_of_year() as u16;
        self.preview
            .set_text(&format_schedule_preview_at(&schedule, loc, minute, day));
        self.preview.set_visible(true);
    }
}
