//! Notification drawer header controls: unread counter, DND toggle, Mark Read,
//! two-step Clear confirmation with auto-disarm timer, timed DND snooze pills,
//! and quiet-hours schedule controls.
//!
//! Ownership & lifecycle:
//! - Owns creation and signal wiring for the top control rows inside
//!   [`NotificationDrawerSurface`](super::NotificationDrawerSurface).
//! - Returns `clear_armed` and `clear_arm_timer` to the surface so `Drop` and
//!   `animate_close` can cancel any pending 3-second disarm timeout cleanly.
//! - Does not manage card rendering, search filtering, or keyboard navigation.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use tokio::sync::mpsc::UnboundedSender;

use super::controls_and_keys::{refresh_snooze_button_classes, sync_quiet_buttons};
use super::dnd_schedule::{DndScheduleController, DndSnoozePreset, format_quiet_window};
use crate::state::UiEvent;

/// Auto-disarm delay for the two-step "Clear all notifications" confirmation button.
const CLEAR_CONFIRM_TIMEOUT: Duration = Duration::from_secs(3);

/// Widgets and timer state assembled for the drawer's header control rows.
pub(super) struct HeaderControls {
    pub(super) ctrl_row: gtk4::Box,
    pub(super) snooze_row: gtk4::Box,
    pub(super) quiet_row: gtk4::Box,
    pub(super) unread_label: gtk4::Label,
    pub(super) dnd_btn: gtk4::Button,
    pub(super) read_btn: gtk4::Button,
    pub(super) clear_btn: gtk4::Button,
    pub(super) clear_armed: Rc<Cell<bool>>,
    pub(super) clear_arm_timer: Rc<RefCell<Option<glib::SourceId>>>,
    pub(super) snooze_label: gtk4::Label,
    pub(super) snooze_buttons: Vec<(DndSnoozePreset, gtk4::Button)>,
    pub(super) quiet_label: gtk4::Label,
    pub(super) quiet_toggle_btn: gtk4::Button,
    pub(super) quiet_window_btn: gtk4::Button,
}

/// Returns `(label, tooltip/accessible_label)` for the Clear button in the given arm state.
fn clear_button_copy(loc: UiLocale, armed: bool) -> (&'static str, &'static str) {
    if armed {
        (
            tr(loc, "确认清空", "Confirm"),
            tr(
                loc,
                "再次点击确认清空全部通知",
                "Click again to confirm clearing all notifications",
            ),
        )
    } else {
        (
            tr(loc, "清空", "Clear"),
            tr(loc, "清空所有历史通知", "Clear all notification history"),
        )
    }
}

/// Applies the armed/disarmed visual class, label, tooltip, and a11y label to `btn`.
fn apply_clear_button_state(btn: &gtk4::Button, loc: UiLocale, armed: bool) {
    if armed {
        btn.add_css_class("destructive");
    } else {
        btn.remove_css_class("destructive");
    }
    let (label, tip) = clear_button_copy(loc, armed);
    btn.set_label(label);
    btn.set_tooltip_text(Some(tip));
    btn.update_property(&[gtk4::accessible::Property::Label(tip)]);
}

/// Builds the main controls bar, timed DND snooze pills, and quiet-hours row.
pub(super) fn build_header_controls(
    loc: UiLocale,
    locale: &Rc<Cell<UiLocale>>,
    last_dnd_enabled: &Rc<Cell<bool>>,
    dnd_schedule: &Rc<DndScheduleController>,
    ui_tx: &UnboundedSender<UiEvent>,
) -> HeaderControls {
    // 1. Notification controls bar (`勿扰模式`, `全部已读`, `清空`)
    let ctrl_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    let unread_label = gtk4::Label::new(None);
    unread_label.add_css_class("nd-overline");
    unread_label.set_hexpand(true);
    unread_label.set_halign(gtk4::Align::Start);

    let dnd_btn = gtk4::Button::with_label(tr(loc, "勿扰模式", "DND"));
    dnd_btn.add_css_class("nd-chip");
    dnd_btn.set_cursor_from_name(Some("pointer"));
    {
        let tx = ui_tx.clone();
        dnd_btn.connect_clicked(move |_| {
            let _ = tx.send(UiEvent::ToggleDnd);
        });
    }

    let read_btn = gtk4::Button::with_label(tr(loc, "全部已读", "Mark Read"));
    read_btn.add_css_class("nd-action-btn");
    read_btn.set_cursor_from_name(Some("pointer"));
    {
        let tx = ui_tx.clone();
        read_btn.connect_clicked(move |_| {
            let _ = tx.send(UiEvent::MarkAllNotificationsRead);
        });
    }

    let clear_armed = Rc::new(Cell::new(false));
    let clear_arm_timer: Rc<RefCell<Option<glib::SourceId>>> = Rc::new(RefCell::new(None));
    let clear_btn = gtk4::Button::with_label(tr(loc, "清空", "Clear"));
    clear_btn.add_css_class("nd-action-btn");
    clear_btn.set_cursor_from_name(Some("pointer"));
    {
        let timer_destroy = Rc::clone(&clear_arm_timer);
        clear_btn.connect_destroy(move |_| {
            let pending = timer_destroy.borrow_mut().take();
            if let Some(src) = pending {
                src.remove();
            }
        });
    }
    {
        let tx = ui_tx.clone();
        let armed = Rc::clone(&clear_armed);
        let timer_ref = Rc::clone(&clear_arm_timer);
        let loc_ref = Rc::clone(locale);
        clear_btn.connect_clicked(move |btn| {
            let prev = timer_ref.borrow_mut().take();
            if let Some(src) = prev {
                src.remove();
            }
            if armed.get() {
                armed.set(false);
                apply_clear_button_state(btn, loc_ref.get(), false);
                let _ = tx.send(UiEvent::ClearAllNotifications);
            } else {
                armed.set(true);
                apply_clear_button_state(btn, loc_ref.get(), true);
                let btn_weak = btn.downgrade();
                let armed_c = Rc::clone(&armed);
                let timer_weak = Rc::downgrade(&timer_ref);
                let loc_c = Rc::clone(&loc_ref);
                let src = glib::timeout_add_local_once(CLEAR_CONFIRM_TIMEOUT, move || {
                    if let Some(timer_c) = timer_weak.upgrade() {
                        timer_c.borrow_mut().take();
                    }
                    armed_c.set(false);
                    if let Some(btn_c) = btn_weak.upgrade() {
                        apply_clear_button_state(&btn_c, loc_c.get(), false);
                    }
                });
                *timer_ref.borrow_mut() = Some(src);
            }
        });
    }

    ctrl_row.append(&unread_label);
    ctrl_row.append(&dnd_btn);
    ctrl_row.append(&read_btn);
    ctrl_row.append(&clear_btn);

    // 2. Timed DND snooze pills (`30m` / `1h` / `2h` / `Off`)
    let snooze_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 4);
    let snooze_label = gtk4::Label::new(Some(tr(loc, "定时勿扰", "Snooze")));
    snooze_label.add_css_class("nd-overline");
    snooze_label.set_hexpand(true);
    snooze_label.set_halign(gtk4::Align::Start);
    snooze_row.append(&snooze_label);

    let mut snooze_buttons = Vec::with_capacity(DndSnoozePreset::ALL.len());
    let mut snooze_weak_group: Vec<(DndSnoozePreset, glib::WeakRef<gtk4::Button>)> =
        Vec::with_capacity(DndSnoozePreset::ALL.len());
    for preset in DndSnoozePreset::ALL {
        let b = gtk4::Button::with_label(preset.label(loc));
        b.add_css_class("nd-chip");
        b.set_cursor_from_name(Some("pointer"));
        snooze_row.append(&b);
        snooze_weak_group.push((preset, b.downgrade()));
        snooze_buttons.push((preset, b));
    }
    let snooze_btn_group = Rc::new(snooze_weak_group);
    for (preset, btn) in &snooze_buttons {
        let sched = Rc::clone(dnd_schedule);
        let dnd_flag = Rc::clone(last_dnd_enabled);
        let tx = ui_tx.clone();
        let grp = Rc::clone(&snooze_btn_group);
        let p = *preset;
        btn.connect_clicked(move |_| {
            sched.apply_snooze(p, &dnd_flag, &tx);
            let live: Vec<(DndSnoozePreset, gtk4::Button)> = grp
                .iter()
                .filter_map(|(pr, w)| w.upgrade().map(|b| (*pr, b)))
                .collect();
            refresh_snooze_button_classes(&live, sched.active_preset.get());
        });
    }

    // 3. Quiet-hours schedule row
    let quiet_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 4);
    let quiet_label = gtk4::Label::new(Some(tr(loc, "免打扰时段", "Quiet Hours")));
    quiet_label.add_css_class("nd-overline");
    quiet_label.set_hexpand(true);
    quiet_label.set_halign(gtk4::Align::Start);

    let quiet_toggle_btn = gtk4::Button::with_label(tr(loc, "未启用", "Off"));
    quiet_toggle_btn.add_css_class("nd-chip");
    quiet_toggle_btn.set_cursor_from_name(Some("pointer"));

    let quiet_window_btn =
        gtk4::Button::with_label(&format_quiet_window(&dnd_schedule.config.borrow()));
    quiet_window_btn.add_css_class("nd-chip");
    quiet_window_btn.add_css_class("nd-tabular");
    quiet_window_btn.set_cursor_from_name(Some("pointer"));

    {
        let sched = Rc::clone(dnd_schedule);
        let dnd_flag = Rc::clone(last_dnd_enabled);
        let tx = ui_tx.clone();
        let loc_r = Rc::clone(locale);
        let win_btn_weak = quiet_window_btn.downgrade();
        quiet_toggle_btn.connect_clicked(move |btn| {
            sched.toggle_quiet_hours(&dnd_flag, &tx);
            if let Some(win_btn) = win_btn_weak.upgrade() {
                sync_quiet_buttons(btn, &win_btn, &sched.config.borrow(), loc_r.get());
            }
        });
    }
    {
        let sched = Rc::clone(dnd_schedule);
        let dnd_flag = Rc::clone(last_dnd_enabled);
        let tx = ui_tx.clone();
        let loc_r = Rc::clone(locale);
        let tog_btn_weak = quiet_toggle_btn.downgrade();
        quiet_window_btn.connect_clicked(move |btn| {
            sched.cycle_quiet_window(&dnd_flag, &tx);
            if let Some(tog_btn) = tog_btn_weak.upgrade() {
                sync_quiet_buttons(&tog_btn, btn, &sched.config.borrow(), loc_r.get());
            }
        });
    }

    quiet_row.append(&quiet_label);
    quiet_row.append(&quiet_toggle_btn);
    quiet_row.append(&quiet_window_btn);

    // Arm the 60s quiet-hours ticker ONLY if the persisted schedule has it enabled.
    dnd_schedule.sync_quiet_timer(last_dnd_enabled, ui_tx);

    HeaderControls {
        ctrl_row,
        snooze_row,
        quiet_row,
        unread_label,
        dnd_btn,
        read_btn,
        clear_btn,
        clear_armed,
        clear_arm_timer,
        snooze_label,
        snooze_buttons,
        quiet_label,
        quiet_toggle_btn,
        quiet_window_btn,
    }
}

#[cfg(test)]
mod tests {
    use super::clear_button_copy;
    use niridesk_ipc::UiLocale;

    #[test]
    fn clear_button_copy_switches_cleanly_in_both_locales() {
        let (zh_idle, zh_idle_tip) = clear_button_copy(UiLocale::ZhCn, false);
        let (zh_armed, zh_armed_tip) = clear_button_copy(UiLocale::ZhCn, true);
        assert_eq!(zh_idle, "清空");
        assert_eq!(zh_armed, "确认清空");
        assert_ne!(zh_idle_tip, zh_armed_tip);

        let (en_idle, en_idle_tip) = clear_button_copy(UiLocale::EnUs, false);
        let (en_armed, en_armed_tip) = clear_button_copy(UiLocale::EnUs, true);
        assert_eq!(en_idle, "Clear");
        assert_eq!(en_armed, "Confirm");
        assert_ne!(en_idle_tip, en_armed_tip);
    }
}
