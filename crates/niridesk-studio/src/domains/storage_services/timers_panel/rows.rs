//! Read-only schedule details under a shared service row. The target reported
//! in a schedule is for display and search only. Run now resolves and confirms
//! the current activation service independently.

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::SystemdTimerInfo;

use super::formatters::{
    MAX_TIMER_ERROR_CHARS, MAX_TIMER_UNIT_CHARS, format_timer_schedule_lines, sanitize_timer_text,
};
use crate::domains::configure_ellipsize;
use crate::domains::sanitize::is_bidi_or_invisible_format;

pub(super) fn has_target_unit(activates: &str) -> bool {
    !activates.trim().is_empty()
        && activates
            .chars()
            .any(|c| !c.is_whitespace() && !c.is_control() && !is_bidi_or_invisible_format(c))
}

pub(in crate::domains::storage_services) fn append_schedule(
    row: &gtk4::Box,
    timer: &SystemdTimerInfo,
    locale: UiLocale,
) {
    if has_target_unit(&timer.activates) {
        let target = sanitize_timer_text(&timer.activates, MAX_TIMER_UNIT_CHARS);
        let text = format!("{} {target}", tr(locale, "触发目标", "Activation target"));
        let label = gtk4::Label::new(Some(&text));
        label.add_css_class("nd-caption");
        label.add_css_class("nd-user-content");
        label.set_xalign(0.0);
        label.set_tooltip_text(Some(&text));
        configure_ellipsize(&label, 54);
        row.append(&label);
    } else {
        let label = gtk4::Label::new(Some(tr(
            locale,
            "未报告唯一触发目标。",
            "No unique activation target was reported.",
        )));
        label.add_css_class("nd-caption");
        label.set_xalign(0.0);
        label.set_wrap(true);
        row.append(&label);
    }
    let (next, last) = format_timer_schedule_lines(timer, locale);
    let text = format!("{next} · {last}");
    let schedule = gtk4::Label::new(Some(&text));
    schedule.add_css_class("nd-caption");
    schedule.add_css_class("nd-user-content");
    schedule.set_xalign(0.0);
    schedule.set_wrap(true);
    schedule.set_wrap_mode(gtk4::pango::WrapMode::WordChar);
    schedule.set_tooltip_text(Some(&sanitize_timer_text(&text, MAX_TIMER_ERROR_CHARS)));
    row.append(&schedule);
}
