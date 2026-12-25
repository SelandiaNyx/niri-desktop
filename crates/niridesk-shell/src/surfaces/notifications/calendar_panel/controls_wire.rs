//! Navigation signal wiring, date stepping, and localized chrome sync for [`CalendarPanel`].
//!
//! ## What This Module Owns
//! - Wires month/today/view-mode button clicks using [`super::WeakCalendarPanel`] to prevent
//!   widget -> closure -> panel reference cycles.
//! - Implements `set_reduced_motion`, `toggle_week_mode`, `step_day`, `step_month`, `jump_today`,
//!   `select_date`, and O(1) deduplicated `sync_chrome_labels`.
//!
//! ## What This Module Does NOT Own
//! - Widget creation (`panel_shell`).
//! - Quick-add reminder form state or SQLite queries (`reminder_form`).
//! - Grid or reminder row rendering (`grid_render`, `reminders_render`).
//!
//! ## Isolation & Degradation Boundary
//! - Date mutations dispatch `UiEvent::RefreshCalendarReminders` asynchronously instead of
//!   touching SQLite directly on click handlers; day numbers are clamped via `days_in_month`.

use gtk4::prelude::*;
use niridesk_design::tr;

use crate::state::{UiEvent, days_in_month, local_clock_parts, step_calendar_day, step_year_month};

use super::CalendarPanel;

impl CalendarPanel {
    /// Connect month navigation, jump-today, and week/month mode buttons with weak handles.
    pub(in crate::surfaces::notifications) fn wire_nav_signals(&self) {
        let i = &self.inner;
        {
            let weak = self.downgrade();
            i.prev_m_btn.connect_clicked(move |_| {
                if let Some(p) = weak.upgrade() {
                    p.step_month(-1);
                }
            });
        }
        {
            let weak = self.downgrade();
            i.next_m_btn.connect_clicked(move |_| {
                if let Some(p) = weak.upgrade() {
                    p.step_month(1);
                }
            });
        }
        {
            let weak = self.downgrade();
            i.today_btn.connect_clicked(move |_| {
                if let Some(p) = weak.upgrade() {
                    p.jump_today();
                }
            });
        }
        {
            let weak = self.downgrade();
            i.view_mode_btn.connect_clicked(move |_| {
                if let Some(p) = weak.upgrade() {
                    p.toggle_week_mode();
                }
            });
        }
    }

    /// Update transition duration when `reduced_motion` changes.
    pub(in crate::surfaces::notifications) fn set_reduced_motion(&self, reduced_motion: bool) {
        self.inner
            .add_revealer
            .set_transition_duration(if reduced_motion { 0 } else { 150 });
    }

    pub(in crate::surfaces::notifications) fn toggle_week_mode(&self) {
        self.inner.week_mode.set(!self.inner.week_mode.get());
        self.sync_chrome_labels();
        self.render_grid();
    }

    pub(in crate::surfaces::notifications) fn step_day(&self, delta: i32) {
        let i = &self.inner;
        let (ny, nm, nd) = step_calendar_day(
            i.view_year.get(),
            i.view_month.get(),
            i.selected_day.get(),
            delta,
        );
        self.select_date(ny, nm, nd);
    }

    pub(in crate::surfaces::notifications) fn step_month(&self, delta: i32) {
        let i = &self.inner;
        let (ny, nm) = step_year_month(i.view_year.get(), i.view_month.get(), delta);
        let nd = i.selected_day.get().min(days_in_month(ny, nm)).max(1);
        self.select_date(ny, nm, nd);
    }

    pub(in crate::surfaces::notifications) fn jump_today(&self) {
        let (ty, tm, td, _, _, _) = local_clock_parts();
        self.select_date(ty, tm, td as u8);
    }

    pub(in crate::surfaces::notifications) fn select_date(&self, year: i32, month: i32, day: u8) {
        let i = &self.inner;
        i.view_year.set(year);
        i.view_month.set(month);
        i.selected_day.set(day.clamp(1, days_in_month(year, month)));
        i.show_all_reminders.set(false);
        i.reminders_dirty.set(true);
        self.render_grid();
        // Ask coordinator to re-query SQLite reminders for the newly selected date/month cleanly.
        let _ = i.ui_tx.send(UiEvent::RefreshCalendarReminders);
    }

    /// Synchronize localized chrome labels/tooltips (strictly deduplicated O(1) on unchanged locale/mode).
    pub(in crate::surfaces::notifications) fn sync_chrome_labels(&self) {
        let i = &self.inner;
        let loc = i.locale.get();
        let key = (loc, i.week_mode.get());
        if i.chrome_sig.replace(Some(key)) == Some(key) {
            return;
        }
        let prev_tip = tr(loc, "上个月 ([ / PgUp)", "Previous Month ([ / PgUp)");
        i.prev_m_btn.set_tooltip_text(Some(prev_tip));
        i.prev_m_btn
            .update_property(&[gtk4::accessible::Property::Label(prev_tip)]);

        let next_tip = tr(loc, "下个月 (] / PgDn)", "Next Month (] / PgDn)");
        i.next_m_btn.set_tooltip_text(Some(next_tip));
        i.next_m_btn
            .update_property(&[gtk4::accessible::Property::Label(next_tip)]);

        let today_lbl = tr(loc, "今天", "Today");
        i.today_btn.set_label(today_lbl);
        let today_tip = tr(loc, "回到今天日期", "Jump to today (T)");
        i.today_btn.set_tooltip_text(Some(today_tip));
        i.today_btn
            .update_property(&[gtk4::accessible::Property::Label(today_tip)]);

        let mode_lbl = if i.week_mode.get() {
            tr(loc, "月历", "Month")
        } else {
            tr(loc, "周条", "Week")
        };
        i.view_mode_btn.set_label(mode_lbl);
        let mode_tip = tr(loc, "切换周条与月历视图", "Toggle week / month view (V)");
        i.view_mode_btn.set_tooltip_text(Some(mode_tip));
        i.view_mode_btn
            .update_property(&[gtk4::accessible::Property::Label(mode_tip)]);

        let add_tip = tr(
            loc,
            "为当前选中日期添加提醒",
            "Add reminder for selected day (A)",
        );
        i.add_toggle_btn.set_tooltip_text(Some(add_tip));
        i.add_toggle_btn
            .update_property(&[gtk4::accessible::Property::Label(add_tip)]);

        let entry_ph = tr(
            loc,
            "如 14:30 开会（不写时间为全天）",
            "e.g. 14:30 Meeting (time optional)",
        );
        i.add_entry.set_placeholder_text(Some(entry_ph));
        i.add_submit_btn.set_label(tr(loc, "添加", "Add"));
    }
}
