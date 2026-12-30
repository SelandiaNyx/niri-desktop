//! Local-only selectors for the single shared wall clock. Even an unavailable
//! installer permits an exact calendar preview. No free-form timer text,
//! implicit choice on an invalid selection, disk access or service calls.

use super::{Problem, Schedule, UiLocale, Weekday, caption, text, tr};
use crate::domains::{make_pill_button, set_pointer};
use gtk4::glib::WeakRef;
use libadwaita::prelude::*;
use std::rc::Rc;

pub(super) struct Form {
    pub widget: gtk4::Box,
    pub fields: Rc<Fields>,
    pub save: gtk4::Button,
    pub undo: gtk4::Button,
}

pub(super) struct Fields {
    loc: UiLocale,
    pub mode: gtk4::DropDown,
    pub weekday: gtk4::DropDown,
    pub hour: gtk4::DropDown,
    pub minute: gtk4::DropDown,
    pub preview: gtk4::Label,
    pub expression: gtk4::Label,
    day_row: gtk4::Box,
    hour_label: gtk4::Label,
    clock: gtk4::Box,
    // The button retains the editor via its clicked handler. Never keep
    // that button alive through the editor itself.
    save: WeakRef<gtk4::Button>,
    editable: Option<Schedule>,
}

fn choice(name: &str, items: &[&str], index: u32) -> gtk4::DropDown {
    let input = gtk4::DropDown::from_strings(items);
    input.set_selected(index);
    input.update_property(&[gtk4::accessible::Property::Label(name)]);
    set_pointer(&input);
    input
}

fn digits(name: &str, count: u8, selected: u8) -> gtk4::DropDown {
    let values = (0..count).map(|v| format!("{v:02}")).collect::<Vec<_>>();
    let labels = values.iter().map(String::as_str).collect::<Vec<_>>();
    let input = choice(name, &labels, u32::from(selected));
    input.add_css_class("nd-tabular");
    input
}

fn row(body: &gtk4::Box, name: &str, input: &gtk4::DropDown) -> gtk4::Box {
    let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    row.set_css_classes(&["nd-row", "compact"]);
    let title = caption(name);
    title.set_hexpand(true);
    row.append(&title);
    row.append(input);
    body.append(&row);
    row
}

impl Fields {
    pub fn value(&self) -> Result<Schedule, Problem> {
        let number =
            |which: &gtk4::DropDown| u8::try_from(which.selected()).map_err(|_| Problem::Invalid);
        let schedule = match self.mode.selected() {
            0 => Schedule::Default,
            1 => Schedule::Hourly {
                minute: number(&self.minute)?,
            },
            2 => Schedule::Daily {
                hour: number(&self.hour)?,
                minute: number(&self.minute)?,
            },
            3 => Schedule::Weekly {
                weekday: *Weekday::ALL
                    .get(self.weekday.selected() as usize)
                    .ok_or(Problem::Invalid)?,
                hour: number(&self.hour)?,
                minute: number(&self.minute)?,
            },
            _ => return Err(Problem::Invalid),
        };
        schedule.render().ok_or(Problem::Invalid)?;
        Ok(schedule)
    }

    fn refresh(&self) {
        let mode = self.mode.selected();
        self.day_row.set_visible(mode == 3);
        self.clock.set_visible(matches!(mode, 1..=3));
        self.hour_label.set_visible(matches!(mode, 2 | 3));
        self.hour.set_visible(matches!(mode, 2 | 3));
        let draft = self.value().ok();
        if let Some(save) = self.save.upgrade() {
            save.set_sensitive(self.editable.zip(draft).is_some_and(|(a, b)| a != b));
        }
        let Some(value) = draft else {
            self.preview
                .set_text(tr(self.loc, "请选择完整时间。", "Choose a complete time."));
            self.expression.set_text("");
            return;
        };
        self.preview.set_text(&format!(
            "{} · {}",
            tr(self.loc, "本机时间预览", "Local time preview"),
            text::clock(self.loc, value)
        ));
        self.expression.set_text(&expression(value));
    }
}

// The default is inherited, so the raw display is the recognized packaged
// trigger. The saved fragment contains no timer directives in this case.
pub(super) fn expression(value: Schedule) -> String {
    format!(
        "OnCalendar={}",
        value.calendar().unwrap_or_else(|| "hourly".into())
    )
}

pub(super) fn build(
    loc: UiLocale,
    saved: Option<Schedule>,
    writable: bool,
    reversible: bool,
) -> Form {
    let widget = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    let (mode, day, hour, minute) = match saved.unwrap_or(Schedule::Default) {
        Schedule::Default => (0, 0, 0, 0),
        Schedule::Hourly { minute } => (1, 0, 0, minute),
        Schedule::Daily { hour, minute } => (2, 0, hour, minute),
        Schedule::Weekly {
            weekday,
            hour,
            minute,
        } => (3, weekday as u32, hour, minute),
    };
    let label = tr(loc, "创建频率", "Frequency");
    let mode = choice(
        label,
        &[
            tr(loc, "系统默认", "System default"),
            tr(loc, "每小时", "Hourly"),
            tr(loc, "每天", "Daily"),
            tr(loc, "每周", "Weekly"),
        ],
        mode,
    );
    row(&widget, label, &mode);
    let label = tr(loc, "星期", "Day of week");
    let weekday = choice(label, &text::weekdays(loc), day);
    let day_row = row(&widget, label, &weekday);
    let clock = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    clock.set_css_classes(&["nd-row", "compact"]);
    let h = tr(loc, "时", "Hour");
    let m = tr(loc, "分", "Minute");
    let hour_label = caption(h);
    let hour = digits(h, 24, hour);
    let minute = digits(m, 60, minute);
    clock.append(&hour_label);
    clock.append(&hour);
    clock.append(&caption(m));
    clock.append(&minute);
    widget.append(&clock);
    let preview = caption("");
    let expression = caption("");
    expression.add_css_class("nd-user-content");
    expression.set_selectable(true);
    widget.append(&preview);
    widget.append(&expression);
    let actions = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let save = make_pill_button(tr(loc, "检查更改", "Review change"), true);
    let undo = make_pill_button(tr(loc, "撤销上次更改", "Undo last change"), false);
    undo.set_sensitive(writable && saved.is_some() && reversible);
    actions.append(&save);
    actions.append(&undo);
    widget.append(&actions);
    let fields = Rc::new(Fields {
        loc,
        mode,
        weekday,
        hour,
        minute,
        preview,
        expression,
        day_row,
        hour_label,
        clock,
        save: save.downgrade(),
        editable: saved.filter(|_| writable),
    });
    fields.refresh();
    for selector in [&fields.mode, &fields.weekday, &fields.hour, &fields.minute] {
        let weak = Rc::downgrade(&fields);
        selector.connect_selected_notify(move |_| {
            if let Some(fields) = weak.upgrade() {
                fields.refresh();
            }
        });
    }
    Form {
        widget,
        fields,
        save,
        undo,
    }
}
