//! Compact, accessible local-time and retention fields. Hidden weekday/hour
//! values survive mode changes. No strong signal cycle or timer on the page.

use super::{copy, label};
use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{SnapshotFrequency, SnapshotSchedule};

pub(super) struct Fields {
    pub frequency: gtk4::DropDown,
    pub weekday: gtk4::DropDown,
    pub hour: gtk4::SpinButton,
    pub minute: gtk4::SpinButton,
    pub keep: gtk4::SpinButton,
    pub days: gtk4::SpinButton,
    pub changed: gtk4::CheckButton,
}

pub(super) const MODES: [SnapshotFrequency; 4] = [
    SnapshotFrequency::Disabled,
    SnapshotFrequency::Hourly,
    SnapshotFrequency::Daily,
    SnapshotFrequency::Weekly,
];

impl Fields {
    pub fn values(&self) -> Option<SnapshotSchedule> {
        for field in [&self.hour, &self.minute, &self.keep, &self.days] {
            field.update();
        }
        let result = SnapshotSchedule {
            frequency: *MODES.get(self.frequency.selected() as usize)?,
            weekday: u8::try_from(self.weekday.selected().checked_add(1)?).ok()?,
            hour: self.hour.value_as_int().try_into().ok()?,
            minute: self.minute.value_as_int().try_into().ok()?,
            keep: self.keep.value_as_int().try_into().ok()?,
            max_days: self.days.value_as_int().try_into().ok()?,
            changes_only: self.changed.is_active(),
        };
        result.valid().then_some(result)
    }
}

fn number(min: u16, max: u16, initial: impl Into<u16>) -> gtk4::SpinButton {
    let input = gtk4::SpinButton::with_range(f64::from(min), f64::from(max), 1.0);
    input.set_value(f64::from(initial.into()));
    input.set_numeric(true);
    input.set_update_policy(gtk4::SpinButtonUpdatePolicy::IfValid);
    input.set_width_chars(4);
    input
}

fn row(parent: &gtk4::Box, name: &str, widget: &impl IsA<gtk4::Widget>) -> gtk4::Box {
    let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let text = label(name);
    text.set_hexpand(true);
    row.append(&text);
    widget
        .as_ref()
        .update_property(&[gtk4::accessible::Property::Label(name)]);
    row.append(widget);
    parent.append(&row);
    row
}

pub(super) fn build(l: UiLocale, v: SnapshotSchedule) -> (gtk4::Box, Fields) {
    let body = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    let names = MODES.map(|mode| copy::frequency(l, mode));
    let frequency = gtk4::DropDown::from_strings(&names);
    frequency.set_selected(
        MODES
            .iter()
            .position(|mode| *mode == v.frequency)
            .unwrap_or(0) as u32,
    );
    row(&body, tr(l, "备份频率", "Frequency"), &frequency);
    let options = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    let weekday = gtk4::DropDown::from_strings(&copy::weekdays(l));
    weekday.set_selected(u32::from(v.weekday) - 1);
    let dow = row(&options, tr(l, "星期", "Day of week"), &weekday);
    let hour = number(0, 23, v.hour);
    let hour_row = row(
        &options,
        tr(
            l,
            "小时（本地时间，24 小时制）",
            "Hour (local time, 24-hour clock)",
        ),
        &hour,
    );
    let minute = number(0, 59, v.minute);
    row(&options, tr(l, "分钟", "Minute"), &minute);
    let keep = number(1, SnapshotSchedule::MAX_COUNT, v.keep);
    row(
        &options,
        tr(l, "最多保留（份）", "Snapshots to keep"),
        &keep,
    );
    let days = number(0, SnapshotSchedule::MAX_DAYS, v.max_days);
    row(
        &options,
        tr(
            l,
            "保留天数（0 为不限）",
            "Days to keep (0 for no age limit)",
        ),
        &days,
    );
    let changed = gtk4::CheckButton::with_label(tr(
        l,
        "仅在配置有变化时创建",
        "Back up only when settings change",
    ));
    changed.set_active(v.changes_only);
    options.append(&changed);
    options.append(&label(copy::retention(l)));
    body.append(&options);
    body.append(&label(tr(l,
        "桌面运行时自动检查，无需打开控制中心。休眠或退出后，只补最近一次。",
        "Checks run while the desktop is active, even with Studio closed. On resume or sign-in only the latest missed check runs.")));
    let visible = options.downgrade();
    let weekly = dow.downgrade();
    let daily = hour_row.downgrade();
    let sync = move |choice: &gtk4::DropDown| {
        let mode = MODES
            .get(choice.selected() as usize)
            .copied()
            .unwrap_or_default();
        if let Some(box_) = visible.upgrade() {
            box_.set_visible(mode != SnapshotFrequency::Disabled);
        }
        if let Some(box_) = weekly.upgrade() {
            box_.set_visible(mode == SnapshotFrequency::Weekly);
        }
        if let Some(box_) = daily.upgrade() {
            box_.set_visible(matches!(
                mode,
                SnapshotFrequency::Daily | SnapshotFrequency::Weekly
            ));
        }
    };
    sync(&frequency);
    frequency.connect_selected_notify(sync);
    (
        body,
        Fields {
            frequency,
            weekday,
            hour,
            minute,
            keep,
            days,
            changed,
        },
    )
}
