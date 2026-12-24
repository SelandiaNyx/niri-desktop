//! Modular Chinese Lunar Calendar (农历/节气/节日) & SQLite Scheduled Reminders Card for
//! `NotificationDrawerSurface` (`AGENTS.md` Rule 3.1).
//!
//! ## What This Module Owns
//! - [`CalendarPanel`] / [`WeakCalendarPanel`]: Self-contained `.nd-bento-card` backed by `Rc<CalendarPanelInner>`
//!   with ALL GTK widget and outer `EventControllerKey` callbacks capturing weak handles only
//!   (zero strong widget -> closure -> panel reference cycles).
//! - Split submodules:
//!   - [`parsing`]: `format_ymd`, `parse_reminder_input`, and Bidi/control-char sanitization.
//!   - [`grid_render`]: 7-column Month / Week Strip calendar grid and 2-line Lunar header.
//!   - [`reminders_render`]: inline SQLite reminders list with accessible action labels.
//!
//! ## What This Module Does NOT Own
//! - SQLite connection internals (`niridesk-sys/src/db.rs`) or 15s due-reminder notification firing
//!   (`daemon/mod.rs`).
//! - Notification card list / app stack grouping (`notifications/mod.rs`, `grouping.rs`).
//!
//! ## Isolation & Degradation Boundary
//! - Dates outside `1900..=2100` gracefully omit lunar sub-labels without panicking.
//! - Read/write mutations dispatch strictly via `UiEvent::{Add,Toggle,Delete}CalendarReminder` so
//!   `ShellModel::store` remains the single source of truth on the GTK4 main loop.

mod grid_render;
mod parsing;
mod reminders_render;

#[cfg(test)]
mod tests;

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::{Rc, Weak};
use std::time::{Duration, Instant};

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{CalendarReminderRow, StateStore};
use tokio::sync::mpsc::UnboundedSender;

use crate::state::{UiEvent, days_in_month, local_clock_parts, step_calendar_day, step_year_month};

pub(crate) use self::parsing::{format_ymd, parse_reminder_input};

/// Last SQLite reminder query stamp preventing redundant DB hits during rapid drawer open bursts.
#[derive(Clone, Copy)]
pub(super) struct CalendarStoreSyncStamp {
    year: i32,
    month: i32,
    day: u8,
    at: Instant,
}

/// Shared widget and state backing [`CalendarPanel`] (always referenced weakly from GTK callbacks).
pub(super) struct CalendarPanelInner {
    pub(super) card: gtk4::Box,
    pub(super) cal_grid: gtk4::Grid,
    pub(super) title_label: gtk4::Label,
    pub(super) selected_date_label: gtk4::Label,
    pub(super) selected_lunar_label: gtk4::Label,
    pub(super) selected_chip_box: gtk4::Box,
    prev_m_btn: gtk4::Button,
    today_btn: gtk4::Button,
    next_m_btn: gtk4::Button,
    view_mode_btn: gtk4::Button,
    pub(super) reminders_hdr_label: gtk4::Label,
    add_toggle_btn: gtk4::Button,
    add_revealer: gtk4::Revealer,
    add_entry: gtk4::Entry,
    add_submit_btn: gtk4::Button,
    pub(super) reminders_list: gtk4::Box,
    pub(super) view_year: Cell<i32>,
    pub(super) view_month: Cell<i32>,
    pub(super) selected_day: Cell<u8>,
    pub(super) week_mode: Cell<bool>,
    pub(super) show_all_reminders: Cell<bool>,
    pub(super) locale: Rc<Cell<UiLocale>>,
    chrome_sig: Cell<Option<(UiLocale, bool)>>,
    pub(super) cal_sig: Cell<u64>,
    pub(super) rem_sig: Cell<u64>,
    reminders_dirty: Cell<bool>,
    last_store_sync: Cell<Option<CalendarStoreSyncStamp>>,
    pub(super) month_counts: RefCell<HashMap<u8, (usize, usize)>>,
    pub(super) selected_reminders: RefCell<Vec<CalendarReminderRow>>,
    pub(super) ui_tx: UnboundedSender<UiEvent>,
}

/// Interactive Chinese Lunar Calendar + inline Scheduled Reminders panel embedded in the drawer.
#[derive(Clone)]
pub(super) struct CalendarPanel {
    pub(super) inner: Rc<CalendarPanelInner>,
}

/// Non-owning handle stored inside GTK signal and key-controller closures to break reference cycles.
#[derive(Clone)]
pub(super) struct WeakCalendarPanel {
    inner: Weak<CalendarPanelInner>,
}

impl WeakCalendarPanel {
    pub(super) fn upgrade(&self) -> Option<CalendarPanel> {
        self.inner.upgrade().map(|inner| CalendarPanel { inner })
    }
}

impl CalendarPanel {
    pub(super) fn downgrade(&self) -> WeakCalendarPanel {
        WeakCalendarPanel {
            inner: Rc::downgrade(&self.inner),
        }
    }

    pub(super) fn card(&self) -> &gtk4::Box {
        &self.inner.card
    }

    #[cfg(test)]
    pub(super) fn cal_grid(&self) -> &gtk4::Grid {
        &self.inner.cal_grid
    }

    pub(super) fn new(
        loc: UiLocale,
        reduced_motion: bool,
        locale: Rc<Cell<UiLocale>>,
        ui_tx: UnboundedSender<UiEvent>,
    ) -> Self {
        let (init_y, init_m, init_d, _, _, _) = local_clock_parts();

        let card = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
        card.add_css_class("nd-bento-card");

        // 1. Month navigation bar
        let cal_nav = gtk4::Box::new(gtk4::Orientation::Horizontal, 4);
        let title_label = gtk4::Label::new(None);
        title_label.add_css_class("nd-section-title");
        title_label.add_css_class("nd-tabular");
        title_label.set_hexpand(true);
        title_label.set_halign(gtk4::Align::Start);

        let view_mode_btn = gtk4::Button::with_label(tr(loc, "周条", "Week"));
        view_mode_btn.add_css_class("nd-chip");
        view_mode_btn.set_cursor_from_name(Some("pointer"));

        let prev_m_btn = gtk4::Button::from_icon_name("go-previous-symbolic");
        prev_m_btn.add_css_class("nd-icon-btn");
        prev_m_btn.set_cursor_from_name(Some("pointer"));
        let today_btn = gtk4::Button::with_label(tr(loc, "今天", "Today"));
        today_btn.add_css_class("nd-chip");
        today_btn.set_cursor_from_name(Some("pointer"));
        let next_m_btn = gtk4::Button::from_icon_name("go-next-symbolic");
        next_m_btn.add_css_class("nd-icon-btn");
        next_m_btn.set_cursor_from_name(Some("pointer"));

        cal_nav.append(&title_label);
        cal_nav.append(&view_mode_btn);
        cal_nav.append(&prev_m_btn);
        cal_nav.append(&today_btn);
        cal_nav.append(&next_m_btn);
        card.append(&cal_nav);

        // 2. 2-Line Selected-Day Header (Gregorian + festival/today chips + full Lunar line)
        let sel_box = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
        sel_box.add_css_class("nd-cal-selected-hdr");

        let sel_row1 = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        let selected_date_label = gtk4::Label::new(None);
        selected_date_label.add_css_class("nd-cal-selected-date");
        selected_date_label.add_css_class("nd-tabular");
        selected_date_label.set_hexpand(true);
        selected_date_label.set_halign(gtk4::Align::Start);

        let selected_chip_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 4);
        selected_chip_box.set_valign(gtk4::Align::Center);
        sel_row1.append(&selected_date_label);
        sel_row1.append(&selected_chip_box);

        let selected_lunar_label = gtk4::Label::new(None);
        selected_lunar_label.add_css_class("nd-caption");
        selected_lunar_label.set_halign(gtk4::Align::Start);
        selected_lunar_label.set_ellipsize(pango::EllipsizeMode::End);
        selected_lunar_label.set_single_line_mode(true);

        sel_box.append(&sel_row1);
        sel_box.append(&selected_lunar_label);
        card.append(&sel_box);

        // 3. 7-Column Calendar Grid (Month / Week)
        let cal_grid = gtk4::Grid::new();
        cal_grid.set_column_homogeneous(true);
        cal_grid.set_column_spacing(2);
        cal_grid.set_row_spacing(2);
        card.append(&cal_grid);

        // 4. Inline Selected-Day Scheduled Reminders Drawer
        let sep = gtk4::Separator::new(gtk4::Orientation::Horizontal);
        sep.set_margin_top(2);
        card.append(&sep);

        let rem_hdr = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        let reminders_hdr_label = gtk4::Label::new(Some(tr(loc, "当日提醒", "Reminders")));
        reminders_hdr_label.add_css_class("nd-overline");
        reminders_hdr_label.set_hexpand(true);
        reminders_hdr_label.set_halign(gtk4::Align::Start);

        let add_toggle_btn = gtk4::Button::from_icon_name("list-add-symbolic");
        add_toggle_btn.add_css_class("nd-icon-btn");
        add_toggle_btn.set_cursor_from_name(Some("pointer"));
        rem_hdr.append(&reminders_hdr_label);
        rem_hdr.append(&add_toggle_btn);
        card.append(&rem_hdr);

        let add_revealer = gtk4::Revealer::new();
        add_revealer.set_transition_type(gtk4::RevealerTransitionType::SlideDown);
        add_revealer.set_transition_duration(if reduced_motion { 0 } else { 150 });
        add_revealer.set_reveal_child(false);

        let add_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        let add_entry = gtk4::Entry::new();
        add_entry.add_css_class("nd-cal-reminder-entry");
        add_entry.set_hexpand(true);
        let entry_ph = tr(
            loc,
            "如 14:30 开会（不写时间为全天）",
            "e.g. 14:30 Meeting (time optional)",
        );
        add_entry.set_placeholder_text(Some(entry_ph));

        let add_submit_btn = gtk4::Button::with_label(tr(loc, "添加", "Add"));
        add_submit_btn.add_css_class("nd-chip");
        add_submit_btn.add_css_class("active");
        add_submit_btn.set_cursor_from_name(Some("pointer"));

        add_row.append(&add_entry);
        add_row.append(&add_submit_btn);
        add_revealer.set_child(Some(&add_row));
        card.append(&add_revealer);

        let reminders_list = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
        card.append(&reminders_list);

        let panel = Self {
            inner: Rc::new(CalendarPanelInner {
                card,
                cal_grid,
                title_label,
                selected_date_label,
                selected_lunar_label,
                selected_chip_box,
                prev_m_btn,
                today_btn,
                next_m_btn,
                view_mode_btn,
                reminders_hdr_label,
                add_toggle_btn,
                add_revealer,
                add_entry,
                add_submit_btn,
                reminders_list,
                view_year: Cell::new(init_y),
                view_month: Cell::new(init_m),
                selected_day: Cell::new(init_d as u8),
                week_mode: Cell::new(false),
                show_all_reminders: Cell::new(false),
                locale,
                chrome_sig: Cell::new(None),
                cal_sig: Cell::new(0),
                rem_sig: Cell::new(0),
                reminders_dirty: Cell::new(true),
                last_store_sync: Cell::new(None),
                month_counts: RefCell::new(HashMap::new()),
                selected_reminders: RefCell::new(Vec::new()),
                ui_tx,
            }),
        };

        panel.wire_signals();
        panel
    }

    fn wire_signals(&self) {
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
        {
            let weak = self.downgrade();
            i.add_toggle_btn.connect_clicked(move |_| {
                let Some(p) = weak.upgrade() else {
                    return;
                };
                let next = !p.inner.add_revealer.reveals_child();
                p.inner.add_revealer.set_reveal_child(next);
                if next {
                    let _ = p.inner.add_entry.grab_focus();
                } else {
                    p.inner.add_entry.set_text("");
                }
            });
        }
        {
            let weak = self.downgrade();
            i.add_entry.connect_activate(move |_| {
                if let Some(p) = weak.upgrade() {
                    p.submit_add_entry();
                }
            });
        }
        {
            let weak = self.downgrade();
            i.add_submit_btn.connect_clicked(move |_| {
                if let Some(p) = weak.upgrade() {
                    p.submit_add_entry();
                }
            });
        }
    }

    /// Update transition duration when `reduced_motion` changes.
    pub(super) fn set_reduced_motion(&self, reduced_motion: bool) {
        self.inner
            .add_revealer
            .set_transition_duration(if reduced_motion { 0 } else { 150 });
    }

    /// Return `true` if the inline add-reminder input is currently revealed.
    pub(super) fn is_add_entry_open(&self) -> bool {
        self.inner.add_revealer.reveals_child()
    }

    /// Open and focus the inline reminder quick-add entry (`a` shortcut).
    pub(super) fn open_add_entry(&self) {
        self.inner.add_revealer.set_reveal_child(true);
        let _ = self.inner.add_entry.grab_focus();
    }

    /// Collapse and clear the inline reminder quick-add entry (`Esc` while editing).
    pub(super) fn close_add_entry(&self) {
        self.inner.add_entry.set_text("");
        self.inner.add_revealer.set_reveal_child(false);
    }

    fn submit_add_entry(&self) {
        let i = &self.inner;
        let raw = i.add_entry.text().to_string();
        let Some((time_hhmm, title)) = parse_reminder_input(&raw) else {
            return;
        };
        let date_ymd = format_ymd(i.view_year.get(), i.view_month.get(), i.selected_day.get());
        i.add_entry.set_text("");
        i.add_revealer.set_reveal_child(false);
        let _ = i.ui_tx.send(UiEvent::AddCalendarReminder {
            date_ymd,
            time_hhmm,
            title,
        });
    }

    pub(super) fn toggle_week_mode(&self) {
        self.inner.week_mode.set(!self.inner.week_mode.get());
        self.sync_chrome_labels();
        self.render_grid();
    }

    pub(super) fn step_day(&self, delta: i32) {
        let i = &self.inner;
        let (ny, nm, nd) = step_calendar_day(
            i.view_year.get(),
            i.view_month.get(),
            i.selected_day.get(),
            delta,
        );
        self.select_date(ny, nm, nd);
    }

    pub(super) fn step_month(&self, delta: i32) {
        let i = &self.inner;
        let (ny, nm) = step_year_month(i.view_year.get(), i.view_month.get(), delta);
        let nd = i.selected_day.get().min(days_in_month(ny, nm)).max(1);
        self.select_date(ny, nm, nd);
    }

    pub(super) fn jump_today(&self) {
        let (ty, tm, td, _, _, _) = local_clock_parts();
        self.select_date(ty, tm, td as u8);
    }

    pub(super) fn select_date(&self, year: i32, month: i32, day: u8) {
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

    /// Force the next `sync_from_store` call to re-read SQLite reminders immediately.
    pub(super) fn mark_reminders_dirty(&self) {
        self.inner.reminders_dirty.set(true);
    }

    /// Synchronize localized chrome labels/tooltips (strictly deduplicated O(1) on unchanged locale/mode).
    pub(super) fn sync_chrome_labels(&self) {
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

    /// Refresh month reminder dot counts + selected-day reminders from SQLite and redraw only if changed.
    pub(super) fn sync_from_store(&self, store: &StateStore) {
        let i = &self.inner;
        let y = i.view_year.get();
        let m = i.view_month.get();
        let d = i.selected_day.get().clamp(1, days_in_month(y, m));
        i.selected_day.set(d);

        let now = Instant::now();
        let needs_db_read = i.reminders_dirty.replace(false)
            || match i.last_store_sync.get() {
                Some(stamp) => {
                    (stamp.year, stamp.month, stamp.day) != (y, m, d)
                        || now.duration_since(stamp.at) >= Duration::from_secs(10)
                }
                None => true,
            };
        if needs_db_read {
            let counts = store
                .list_calendar_reminder_counts_for_month(y, m)
                .unwrap_or_default();
            let ymd = format_ymd(y, m, d);
            let rows = store
                .list_calendar_reminders_for_date(&ymd)
                .unwrap_or_default();

            *i.month_counts.borrow_mut() = counts;
            *i.selected_reminders.borrow_mut() = rows;
            i.last_store_sync.set(Some(CalendarStoreSyncStamp {
                year: y,
                month: m,
                day: d,
                at: now,
            }));
        }
        self.sync_chrome_labels();
        self.render_grid();
        self.render_reminders();
    }
}
