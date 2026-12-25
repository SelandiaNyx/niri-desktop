//! Modular Chinese Lunar Calendar (农历/节气/节日) & SQLite Scheduled Reminders Card for
//! `NotificationDrawerSurface` (`AGENTS.md` Rule 3.1).
//!
//! ## What This Module Owns
//! - [`CalendarPanel`] / [`WeakCalendarPanel`]: Self-contained `.nd-bento-card` backed by `Rc<CalendarPanelInner>`
//!   with ALL GTK widget and outer `EventControllerKey` callbacks capturing weak handles only
//!   (zero strong widget -> closure -> panel reference cycles).
//! - Split submodules:
//!   - [`parsing`]: `format_ymd`, `parse_reminder_input`, and Bidi/control-char sanitization.
//!   - [`panel_shell`]: `.nd-bento-card` widget hierarchy builder and `CalendarPanel::new`.
//!   - [`controls_wire`]: nav/mode weak callbacks, date stepping, and localized chrome sync.
//!   - [`reminder_form`]: quick-add form weak callbacks, Bidi-sanitized submit, and SQLite sync.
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

mod controls_wire;
mod grid_render;
mod panel_shell;
mod parsing;
mod reminder_form;
mod reminders_render;

#[cfg(test)]
mod tests;

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::{Rc, Weak};
use std::time::Instant;

use niridesk_ipc::UiLocale;
use niridesk_sys::CalendarReminderRow;
use tokio::sync::mpsc::UnboundedSender;

use crate::state::UiEvent;

pub(crate) use self::parsing::{format_ymd, parse_reminder_input};

/// Last SQLite reminder query stamp preventing redundant DB hits during rapid drawer open bursts.
#[derive(Clone, Copy)]
pub(super) struct CalendarStoreSyncStamp {
    pub(super) year: i32,
    pub(super) month: i32,
    pub(super) day: u8,
    pub(super) at: Instant,
}

/// Shared widget and state backing [`CalendarPanel`] (always referenced weakly from GTK callbacks).
pub(super) struct CalendarPanelInner {
    pub(super) card: gtk4::Box,
    pub(super) cal_grid: gtk4::Grid,
    pub(super) title_label: gtk4::Label,
    pub(super) selected_date_label: gtk4::Label,
    pub(super) selected_lunar_label: gtk4::Label,
    pub(super) selected_chip_box: gtk4::Box,
    pub(super) prev_m_btn: gtk4::Button,
    pub(super) today_btn: gtk4::Button,
    pub(super) next_m_btn: gtk4::Button,
    pub(super) view_mode_btn: gtk4::Button,
    pub(super) reminders_hdr_label: gtk4::Label,
    pub(super) add_toggle_btn: gtk4::Button,
    pub(super) add_revealer: gtk4::Revealer,
    pub(super) add_entry: gtk4::Entry,
    pub(super) add_submit_btn: gtk4::Button,
    pub(super) reminders_list: gtk4::Box,
    pub(super) view_year: Cell<i32>,
    pub(super) view_month: Cell<i32>,
    pub(super) selected_day: Cell<u8>,
    pub(super) week_mode: Cell<bool>,
    pub(super) show_all_reminders: Cell<bool>,
    pub(super) locale: Rc<Cell<UiLocale>>,
    pub(super) chrome_sig: Cell<Option<(UiLocale, bool)>>,
    pub(super) cal_sig: Cell<u64>,
    pub(super) rem_sig: Cell<u64>,
    pub(super) reminders_dirty: Cell<bool>,
    pub(super) last_store_sync: Cell<Option<CalendarStoreSyncStamp>>,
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
}
