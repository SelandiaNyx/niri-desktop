//! Inline quick-add reminder form callbacks and SQLite reminder store sync for [`CalendarPanel`].
//!
//! ## What This Module Owns
//! - Wires add-toggle, entry-activate, and submit button signals with [`super::WeakCalendarPanel`].
//! - Manages quick-add revealer lifecycle (`is_add_entry_open`, `open_add_entry`, `close_add_entry`)
//!   and validated/Bidi-sanitized submission via [`super::parse_reminder_input`].
//! - Throttles SQLite reads via `reminders_dirty` and [`super::CalendarStoreSyncStamp`] (10s TTL).
//!
//! ## What This Module Does NOT Own
//! - Text parsing / Bidi stripping rules (`parsing`).
//! - Reminder row widget construction (`reminders_render`).
//! - Direct SQLite writes (all writes dispatch via `UiEvent::AddCalendarReminder`).
//!
//! ## Isolation & Degradation Boundary
//! - Empty or control/Bidi-only inputs are silently rejected without clearing unrelated state;
//!   SQLite read failures degrade to empty collections via `unwrap_or_default()`.

use std::time::{Duration, Instant};

use gtk4::prelude::*;
use crate::state::storage::ShellStore;

use crate::state::{UiEvent, days_in_month};

use super::{CalendarPanel, CalendarStoreSyncStamp, format_ymd, parse_reminder_input};

impl CalendarPanel {
    /// Connect quick-add toggle, entry activation, and submit signals with weak handles.
    pub(in crate::surfaces::notifications) fn wire_reminder_form_signals(&self) {
        let i = &self.inner;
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

    /// Return `true` if the inline add-reminder input is currently revealed.
    pub(in crate::surfaces::notifications) fn is_add_entry_open(&self) -> bool {
        self.inner.add_revealer.reveals_child()
    }

    /// Open and focus the inline reminder quick-add entry (`a` shortcut).
    pub(in crate::surfaces::notifications) fn open_add_entry(&self) {
        self.inner.add_revealer.set_reveal_child(true);
        let _ = self.inner.add_entry.grab_focus();
    }

    /// Collapse and clear the inline reminder quick-add entry (`Esc` while editing).
    pub(in crate::surfaces::notifications) fn close_add_entry(&self) {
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
        if !i.add_submit_btn.is_sensitive() {
            return;
        }
        if i.ui_tx.send(UiEvent::AddCalendarReminder { date_ymd, time_hhmm, title }).is_ok() {
            // Keep the draft intact until SQLite acknowledges the write.
            i.add_submit_btn.set_sensitive(false);
            i.add_entry.set_editable(false);
        }
    }

    pub(in crate::surfaces::notifications) fn finish_add(&self, saved: bool) {
        self.inner.add_submit_btn.set_sensitive(true);
        self.inner.add_entry.set_editable(true);
        if saved {
            self.close_add_entry();
        }
    }

    /// Force the next `sync_from_store` call to re-read SQLite reminders immediately.
    pub(in crate::surfaces::notifications) fn mark_reminders_dirty(&self) {
        self.inner.reminders_dirty.set(true);
    }

    /// Refresh month reminder dot counts + selected-day reminders from SQLite and redraw only if changed.
    pub(in crate::surfaces::notifications) fn sync_from_store(&self, store: &ShellStore) {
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
            let ymd = format_ymd(y, m, d);
            let revision = store.calendar_revision.advance();
            let previous = i.last_store_sync.get();
            if previous.is_none_or(|s| (s.year, s.month) != (y, m)) {
                i.month_counts.borrow_mut().clear();
            }
            if previous.is_none_or(|s| (s.year, s.month, s.day) != (y, m, d)) {
                i.selected_reminders.borrow_mut().clear();
            }
            i.last_store_sync.set(Some(CalendarStoreSyncStamp { year: y, month: m, day: d, at: now }));
            if !store.port.submit(256 * 1024, move |worker| {
                let counts = worker.db.list_calendar_reminder_counts_for_month(y, m)?;
                let rows = worker.db.list_calendar_reminders_for_date(&ymd)?;
                Ok::<_, niridesk_sys::db::StoreError>((counts, rows))
            }, move |coord, result| {
                let guard = coord.borrow();
                let panel = &guard.notif_drawer.calendar;
                let inner = &panel.inner;
                if !guard.model.store.calendar_revision.current(revision)
                    || (inner.view_year.get(), inner.view_month.get(), inner.selected_day.get()) != (y, m, d)
                {
                    return;
                }
                let Ok((counts, rows)) = result else {
                    inner.reminders_dirty.set(true);
                    guard.storage_warning("无法读取日程提醒。", "Could not load reminders.");
                    return;
                };
                *inner.month_counts.borrow_mut() = counts;
                *inner.selected_reminders.borrow_mut() = rows;
                panel.render_grid();
                panel.render_reminders();
            }) {
                i.reminders_dirty.set(true);
            }
        }
        self.sync_chrome_labels();
        self.render_grid();
        self.render_reminders();
    }
}
