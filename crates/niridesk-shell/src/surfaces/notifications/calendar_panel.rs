//! Modular Chinese Lunar Calendar (农历/节气/节日) & SQLite Scheduled Reminders Card for
//! `NotificationDrawerSurface` (`AGENTS.md` Rule 3.1).
//!
//! ## What This Module Owns
//! - [`CalendarPanel`]: Self-contained `.nd-bento-card` containing:
//!   1. Month navigation bar (`<`, `Today`, `>`, plus `Week / Month` dual-mode toggle `v`).
//!   2. 2-line selected-day header showing Gregorian date + weekday + festival/solar-term chips
//!      and full Chinese Lunar / GanZhi / Zodiac info (pure English Lunar label in `EnUs` so
//!      single-language copy audits stay 100% pure).
//!   3. 7-column calendar grid (full month OR compact 1-row active week strip) with 3-tier cells:
//!      Gregorian day number, Lunar/Festival/Solar-Term sub-label, and `4px` reminder status dot.
//!   4. Inline selected-day Reminders list (toggle done, optional `HH:MM` badge, delete `×`) and
//!      quick-add input (`+` or `a` key) auto-parsing leading `HH:MM` (ASCII `:` or CJK `：`).
//! - [`parse_reminder_input`]: Pure parser separating optional leading time from reminder title.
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

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::rc::Rc;
use std::time::{Duration, Instant};

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{CalendarReminderRow, StateStore, gregorian_to_lunar};
use tokio::sync::mpsc::UnboundedSender;

use crate::state::{
    UiEvent, build_month_calendar_grid, days_in_month, iso_weekday, local_clock_parts,
    month_en_short, step_calendar_day, step_year_month, weekday_short,
};
use crate::surfaces::clear_box_children;

/// Maximum reminders shown inline before collapsing behind a `+N more` toggle chip.
const INLINE_REMINDER_CAP: usize = 3;

/// Last SQLite reminder query stamp preventing redundant DB hits during rapid drawer open bursts.
#[derive(Clone, Copy)]
struct CalendarStoreSyncStamp {
    year: i32,
    month: i32,
    day: u8,
    at: Instant,
}

/// Interactive Chinese Lunar Calendar + inline Scheduled Reminders panel embedded in the drawer.
#[derive(Clone)]
pub(super) struct CalendarPanel {
    pub card: gtk4::Box,
    pub cal_grid: gtk4::Grid,
    title_label: gtk4::Label,
    selected_date_label: gtk4::Label,
    selected_lunar_label: gtk4::Label,
    selected_chip_box: gtk4::Box,
    prev_m_btn: gtk4::Button,
    today_btn: gtk4::Button,
    next_m_btn: gtk4::Button,
    view_mode_btn: gtk4::Button,
    reminders_hdr_label: gtk4::Label,
    add_toggle_btn: gtk4::Button,
    add_revealer: gtk4::Revealer,
    add_entry: gtk4::Entry,
    add_submit_btn: gtk4::Button,
    reminders_list: gtk4::Box,
    view_year: Rc<Cell<i32>>,
    view_month: Rc<Cell<i32>>,
    selected_day: Rc<Cell<u8>>,
    week_mode: Rc<Cell<bool>>,
    show_all_reminders: Rc<Cell<bool>>,
    locale: Rc<Cell<UiLocale>>,
    chrome_sig: Rc<Cell<Option<(UiLocale, bool)>>>,
    cal_sig: Rc<Cell<u64>>,
    rem_sig: Rc<Cell<u64>>,
    reminders_dirty: Rc<Cell<bool>>,
    last_store_sync: Rc<Cell<Option<CalendarStoreSyncStamp>>>,
    month_counts: Rc<RefCell<HashMap<u8, (usize, usize)>>>,
    selected_reminders: Rc<RefCell<Vec<CalendarReminderRow>>>,
    ui_tx: UnboundedSender<UiEvent>,
}

/// Format Gregorian `(year, month, day)` as canonical `YYYY-MM-DD`.
pub(crate) fn format_ymd(year: i32, month: i32, day: u8) -> String {
    format!("{year:04}-{month:02}-{day:02}")
}

/// Parse inline reminder input such as `"14:30 开会"`, `"9：05 取快递"`, or `"妈妈生日"`.
///
/// Recognizes an optional leading `H:MM` or `HH:MM` (ASCII `:` or full-width `：`) in `00:00..=23:59`,
/// normalizes it to `Some("HH:MM")`, and returns the non-empty cleaned title.
pub(crate) fn parse_reminder_input(raw: &str) -> Option<(Option<String>, String)> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }

    // Check if the first whitespace-delimited token looks like `HH:MM` or `HH：MM`.
    let mut parts = trimmed.splitn(2, |c: char| c.is_whitespace());
    if let (Some(first), Some(rest)) = (parts.next(), parts.next())
        && let Some(norm_time) = normalize_hhmm_token(first)
    {
        let title = rest.trim();
        if !title.is_empty() {
            return Some((Some(norm_time), title.to_string()));
        }
    }

    Some((None, trimmed.to_string()))
}

fn normalize_hhmm_token(tok: &str) -> Option<String> {
    let normalized = tok.replace('：', ":");
    let (h_str, m_str) = normalized.split_once(':')?;
    if !(1..=2).contains(&h_str.len()) || m_str.len() != 2 {
        return None;
    }
    let h: u8 = h_str.parse().ok()?;
    let m: u8 = m_str.parse().ok()?;
    if h <= 23 && m <= 59 {
        Some(format!("{h:02}:{m:02}"))
    } else {
        None
    }
}

impl CalendarPanel {
    pub(super) fn new(
        loc: UiLocale,
        reduced_motion: bool,
        locale: Rc<Cell<UiLocale>>,
        ui_tx: UnboundedSender<UiEvent>,
    ) -> Self {
        let (init_y, init_m, init_d, _, _, _) = local_clock_parts();
        let view_year = Rc::new(Cell::new(init_y));
        let view_month = Rc::new(Cell::new(init_m));
        let selected_day = Rc::new(Cell::new(init_d as u8));
        let week_mode = Rc::new(Cell::new(false));
        let show_all_reminders = Rc::new(Cell::new(false));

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
            view_year,
            view_month,
            selected_day,
            week_mode,
            show_all_reminders,
            locale,
            chrome_sig: Rc::new(Cell::new(None)),
            cal_sig: Rc::new(Cell::new(0)),
            rem_sig: Rc::new(Cell::new(0)),
            reminders_dirty: Rc::new(Cell::new(true)),
            last_store_sync: Rc::new(Cell::new(None)),
            month_counts: Rc::new(RefCell::new(HashMap::new())),
            selected_reminders: Rc::new(RefCell::new(Vec::new())),
            ui_tx,
        };

        panel.wire_signals();
        panel
    }

    fn wire_signals(&self) {
        {
            let p = self.clone();
            self.prev_m_btn.connect_clicked(move |_| p.step_month(-1));
        }
        {
            let p = self.clone();
            self.next_m_btn.connect_clicked(move |_| p.step_month(1));
        }
        {
            let p = self.clone();
            self.today_btn.connect_clicked(move |_| p.jump_today());
        }
        {
            let p = self.clone();
            self.view_mode_btn
                .connect_clicked(move |_| p.toggle_week_mode());
        }
        {
            let rev = self.add_revealer.clone();
            let entry = self.add_entry.clone();
            self.add_toggle_btn.connect_clicked(move |_| {
                let next = !rev.reveals_child();
                rev.set_reveal_child(next);
                if next {
                    let _ = entry.grab_focus();
                } else {
                    entry.set_text("");
                }
            });
        }
        {
            let p = self.clone();
            self.add_entry.connect_activate(move |_| p.submit_add_entry());
        }
        {
            let p = self.clone();
            self.add_submit_btn
                .connect_clicked(move |_| p.submit_add_entry());
        }
    }

    /// Update transition duration when `reduced_motion` changes.
    pub(super) fn set_reduced_motion(&self, reduced_motion: bool) {
        self.add_revealer
            .set_transition_duration(if reduced_motion { 0 } else { 150 });
    }

    /// Return `true` if the inline add-reminder input is currently revealed.
    pub(super) fn is_add_entry_open(&self) -> bool {
        self.add_revealer.reveals_child()
    }

    /// Open and focus the inline reminder quick-add entry (`a` shortcut).
    pub(super) fn open_add_entry(&self) {
        self.add_revealer.set_reveal_child(true);
        let _ = self.add_entry.grab_focus();
    }

    /// Collapse and clear the inline reminder quick-add entry (`Esc` while editing).
    pub(super) fn close_add_entry(&self) {
        self.add_entry.set_text("");
        self.add_revealer.set_reveal_child(false);
    }

    fn submit_add_entry(&self) {
        let raw = self.add_entry.text().to_string();
        let Some((time_hhmm, title)) = parse_reminder_input(&raw) else {
            return;
        };
        let date_ymd = format_ymd(
            self.view_year.get(),
            self.view_month.get(),
            self.selected_day.get(),
        );
        self.add_entry.set_text("");
        self.add_revealer.set_reveal_child(false);
        let _ = self.ui_tx.send(UiEvent::AddCalendarReminder {
            date_ymd,
            time_hhmm,
            title,
        });
    }

    pub(super) fn toggle_week_mode(&self) {
        self.week_mode.set(!self.week_mode.get());
        self.sync_chrome_labels();
        self.render_grid();
    }

    pub(super) fn step_day(&self, delta: i32) {
        let (ny, nm, nd) = step_calendar_day(
            self.view_year.get(),
            self.view_month.get(),
            self.selected_day.get(),
            delta,
        );
        self.select_date(ny, nm, nd);
    }

    pub(super) fn step_month(&self, delta: i32) {
        let (ny, nm) = step_year_month(self.view_year.get(), self.view_month.get(), delta);
        let nd = self.selected_day.get().min(days_in_month(ny, nm)).max(1);
        self.select_date(ny, nm, nd);
    }

    pub(super) fn jump_today(&self) {
        let (ty, tm, td, _, _, _) = local_clock_parts();
        self.select_date(ty, tm, td as u8);
    }

    fn select_date(&self, year: i32, month: i32, day: u8) {
        self.view_year.set(year);
        self.view_month.set(month);
        self.selected_day
            .set(day.clamp(1, days_in_month(year, month)));
        self.show_all_reminders.set(false);
        self.reminders_dirty.set(true);
        self.render_grid();
        // Ask coordinator to re-query SQLite reminders for the newly selected date/month cleanly.
        let _ = self.ui_tx.send(UiEvent::RefreshCalendarReminders);
    }

    /// Force the next `sync_from_store` call to re-read SQLite reminders immediately.
    pub(super) fn mark_reminders_dirty(&self) {
        self.reminders_dirty.set(true);
    }

    /// Synchronize localized chrome labels/tooltips (strictly deduplicated O(1) on unchanged locale/mode).
    pub(super) fn sync_chrome_labels(&self) {
        let loc = self.locale.get();
        let key = (loc, self.week_mode.get());
        if self.chrome_sig.replace(Some(key)) == Some(key) {
            return;
        }
        let prev_tip = tr(loc, "上个月 ([ / PgUp)", "Previous Month ([ / PgUp)");
        self.prev_m_btn.set_tooltip_text(Some(prev_tip));
        self.prev_m_btn
            .update_property(&[gtk4::accessible::Property::Label(prev_tip)]);

        let next_tip = tr(loc, "下个月 (] / PgDn)", "Next Month (] / PgDn)");
        self.next_m_btn.set_tooltip_text(Some(next_tip));
        self.next_m_btn
            .update_property(&[gtk4::accessible::Property::Label(next_tip)]);

        let today_lbl = tr(loc, "今天", "Today");
        self.today_btn.set_label(today_lbl);
        let today_tip = tr(loc, "回到今天日期", "Jump to today (T)");
        self.today_btn.set_tooltip_text(Some(today_tip));
        self.today_btn
            .update_property(&[gtk4::accessible::Property::Label(today_tip)]);

        let mode_lbl = if self.week_mode.get() {
            tr(loc, "月历", "Month")
        } else {
            tr(loc, "周条", "Week")
        };
        self.view_mode_btn.set_label(mode_lbl);
        let mode_tip = tr(loc, "切换周条与月历视图", "Toggle week / month view (V)");
        self.view_mode_btn.set_tooltip_text(Some(mode_tip));
        self.view_mode_btn
            .update_property(&[gtk4::accessible::Property::Label(mode_tip)]);

        let add_tip = tr(loc, "为当前选中日期添加提醒", "Add reminder for selected day (A)");
        self.add_toggle_btn.set_tooltip_text(Some(add_tip));
        self.add_toggle_btn
            .update_property(&[gtk4::accessible::Property::Label(add_tip)]);

        let entry_ph = tr(
            loc,
            "如 14:30 开会（不写时间为全天）",
            "e.g. 14:30 Meeting (time optional)",
        );
        self.add_entry.set_placeholder_text(Some(entry_ph));
        self.add_submit_btn.set_label(tr(loc, "添加", "Add"));
    }

    /// Refresh month reminder dot counts + selected-day reminders from SQLite and redraw only if changed.
    pub(super) fn sync_from_store(&self, store: &StateStore) {
        let y = self.view_year.get();
        let m = self.view_month.get();
        let d = self.selected_day.get().clamp(1, days_in_month(y, m));
        self.selected_day.set(d);

        let now = Instant::now();
        let needs_db_read = self.reminders_dirty.replace(false)
            || match self.last_store_sync.get() {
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

            *self.month_counts.borrow_mut() = counts;
            *self.selected_reminders.borrow_mut() = rows;
            self.last_store_sync.set(Some(CalendarStoreSyncStamp {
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

    /// Render the 7-column calendar grid & 2-line Lunar header (deduplicated via `cal_sig`).
    pub(super) fn render_grid(&self) {
        let loc = self.locale.get();
        let y = self.view_year.get();
        let m = self.view_month.get();
        let sel_d = self.selected_day.get().clamp(1, days_in_month(y, m));
        self.selected_day.set(sel_d);
        let week_only = self.week_mode.get();
        let (today_y, today_m, today_d, _, _, _) = local_clock_parts();

        let counts_ref = self.month_counts.borrow();
        let mut h = DefaultHasher::new();
        (y, m, sel_d, today_y, today_m, today_d, week_only, loc.as_code()).hash(&mut h);
        let mut sorted_counts: Vec<(u8, usize, usize)> = counts_ref
            .iter()
            .map(|(&day, &(pend, tot))| (day, pend, tot))
            .collect();
        sorted_counts.sort_unstable();
        sorted_counts.hash(&mut h);
        let sig = h.finish().max(1);
        if self.cal_sig.get() == sig {
            return;
        }
        self.cal_sig.set(sig);

        while let Some(child) = self.cal_grid.first_child() {
            self.cal_grid.remove(&child);
        }

        let sel_dow = iso_weekday(y, m, i32::from(sel_d));
        let wd = weekday_short(i32::from(sel_dow), loc);
        let sel_lunar = gregorian_to_lunar(y, m, i32::from(sel_d));

        match loc {
            UiLocale::ZhCn => {
                self.title_label.set_text(&format!("{y}年 {m:02}月"));
                self.selected_date_label
                    .set_text(&format!("{m}月{sel_d}日 · {wd}"));
                if let Some(ref l) = sel_lunar {
                    let full = l.full_zh_label();
                    self.selected_lunar_label.set_text(&full);
                    self.selected_lunar_label.set_tooltip_text(Some(&full));
                    self.selected_lunar_label.set_visible(true);
                } else {
                    self.selected_lunar_label.set_visible(false);
                }
            }
            UiLocale::EnUs => {
                self.title_label
                    .set_text(&format!("{} {y}", month_en_short(m)));
                self.selected_date_label
                    .set_text(&format!("{wd}, {} {sel_d:02}", month_en_short(m)));
                if let Some(ref l) = sel_lunar {
                    let en = l.full_en_label();
                    self.selected_lunar_label.set_text(&en);
                    self.selected_lunar_label.set_tooltip_text(Some(&en));
                    self.selected_lunar_label.set_visible(true);
                } else {
                    self.selected_lunar_label.set_visible(false);
                }
            }
        }

        // Selected-day status chips (`今天` + solar term / festival in `ZhCn`)
        clear_box_children(&self.selected_chip_box);
        if y == today_y && m == today_m && i32::from(sel_d) == today_d {
            let chip = gtk4::Label::new(Some(tr(loc, "今天", "Today")));
            chip.add_css_class("nd-cal-chip");
            chip.add_css_class("accent");
            self.selected_chip_box.append(&chip);
        }
        if loc.is_zh()
            && let Some(ref l) = sel_lunar
        {
            if let Some(fest) = l.festival {
                let chip = gtk4::Label::new(Some(fest));
                chip.add_css_class("nd-cal-chip");
                chip.add_css_class("festival");
                self.selected_chip_box.append(&chip);
            }
            if let Some(term) = l.solar_term
                && l.festival != Some(term)
            {
                let chip = gtk4::Label::new(Some(term));
                chip.add_css_class("nd-cal-chip");
                chip.add_css_class("solar-term");
                self.selected_chip_box.append(&chip);
            }
        }

        let headers: [&str; 7] = match loc {
            UiLocale::ZhCn => ["一", "二", "三", "四", "五", "六", "日"],
            UiLocale::EnUs => ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"],
        };
        for (col, hdr) in headers.iter().enumerate() {
            let lbl = gtk4::Label::new(Some(hdr));
            lbl.add_css_class("nd-overline");
            if col >= 5 {
                lbl.add_css_class("weekend");
            }
            self.cal_grid.attach(&lbl, col as i32, 0, 1, 1);
        }

        let cells = build_month_calendar_grid(y, m);
        // Determine which week row contains `sel_d` when in compact Week Strip mode.
        let selected_week_row = cells
            .iter()
            .position(|c| c.in_current_month && c.day == sel_d)
            .map_or(0, |idx| idx / 7);

        let mut grid_row_out = 1_i32;
        for week_idx in 0..(cells.len() / 7) {
            if week_only && week_idx != selected_week_row {
                continue;
            }
            for col in 0..7 {
                let cell = &cells[week_idx * 7 + col];
                let btn = gtk4::Button::new();
                btn.add_css_class("nd-calendar-cell");

                let inner = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
                inner.set_halign(gtk4::Align::Center);
                inner.set_valign(gtk4::Align::Center);

                let day_lbl = gtk4::Label::new(Some(&cell.day.to_string()));
                day_lbl.add_css_class("nd-cal-day-num");
                day_lbl.add_css_class("nd-tabular");
                if col >= 5 && cell.in_current_month {
                    day_lbl.add_css_class("weekend");
                }
                inner.append(&day_lbl);

                // Row 2: Lunar / Festival / Solar-term sub-label
                let lunar = gregorian_to_lunar(cell.year, cell.month, i32::from(cell.day));
                if let Some(ref l) = lunar {
                    let (sub_text, is_fest, is_term) = match loc {
                        UiLocale::ZhCn => {
                            let (txt, _) = l.cell_short_label();
                            (
                                txt.to_string(),
                                l.festival.is_some(),
                                l.festival.is_none() && l.solar_term.is_some(),
                            )
                        }
                        UiLocale::EnUs => {
                            let short = if l.lunar_day == 1 {
                                format!("L{}/1", l.lunar_month)
                            } else {
                                format!("{}", l.lunar_day)
                            };
                            (short, false, false)
                        }
                    };
                    let sub_lbl = gtk4::Label::new(Some(&sub_text));
                    sub_lbl.add_css_class("nd-cal-lunar");
                    if is_fest {
                        sub_lbl.add_css_class("festival");
                    } else if is_term {
                        sub_lbl.add_css_class("solar-term");
                    }
                    inner.append(&sub_lbl);
                }

                // Row 3: 4px reminder status dot (solid accent if pending, muted hollow if all done)
                let dot = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
                dot.add_css_class("nd-cal-dot");
                dot.set_halign(gtk4::Align::Center);
                if cell.in_current_month
                    && let Some(&(pending, total)) = counts_ref.get(&cell.day)
                    && total > 0
                {
                    if pending > 0 {
                        dot.add_css_class("pending");
                    } else {
                        dot.add_css_class("done");
                    }
                } else {
                    dot.set_opacity(0.0);
                }
                inner.append(&dot);
                btn.set_child(Some(&inner));

                if !cell.in_current_month {
                    btn.add_css_class("muted");
                    btn.set_focusable(false);
                    btn.set_can_target(false);
                } else {
                    btn.set_cursor_from_name(Some("pointer"));
                    let date_tip = match (loc, &lunar) {
                        (UiLocale::ZhCn, Some(l)) => {
                            format!(
                                "{:04}-{:02}-{:02} · {}",
                                cell.year,
                                cell.month,
                                cell.day,
                                l.full_zh_label()
                            )
                        }
                        (UiLocale::EnUs, Some(l)) => {
                            format!(
                                "{:04}-{:02}-{:02} · {}",
                                cell.year,
                                cell.month,
                                cell.day,
                                l.full_en_label()
                            )
                        }
                        _ => format!("{:04}-{:02}-{:02}", cell.year, cell.month, cell.day),
                    };
                    btn.set_tooltip_text(Some(&date_tip));
                    if cell.year == today_y
                        && cell.month == today_m
                        && i32::from(cell.day) == today_d
                    {
                        btn.add_css_class("today");
                    }
                    if cell.day == sel_d {
                        btn.add_css_class("selected");
                    }
                    let panel_c = self.clone();
                    let cy = cell.year;
                    let cm = cell.month;
                    let cd = cell.day;
                    btn.connect_clicked(move |_| {
                        panel_c.select_date(cy, cm, cd);
                    });
                }

                self.cal_grid.attach(&btn, col as i32, grid_row_out, 1, 1);
            }
            grid_row_out += 1;
        }
    }

    fn render_reminders(&self) {
        let loc = self.locale.get();
        let rows = self.selected_reminders.borrow();
        let show_all = self.show_all_reminders.get();

        let mut h = DefaultHasher::new();
        loc.as_code().hash(&mut h);
        show_all.hash(&mut h);
        rows.len().hash(&mut h);
        for r in rows.iter() {
            r.id.hash(&mut h);
            r.date_ymd.hash(&mut h);
            r.time_hhmm.hash(&mut h);
            r.title.hash(&mut h);
            r.done.hash(&mut h);
        }
        let sig = h.finish().max(1);
        if self.rem_sig.get() == sig {
            return;
        }
        self.rem_sig.set(sig);

        let pending_count = rows.iter().filter(|r| !r.done).count();
        let hdr_txt = if rows.is_empty() {
            tr(loc, "当日提醒", "Reminders").to_string()
        } else {
            match loc {
                UiLocale::ZhCn => {
                    if pending_count > 0 {
                        format!("当日提醒 · {pending_count}/{}", rows.len())
                    } else {
                        format!("当日提醒 · {}（已完成）", rows.len())
                    }
                }
                UiLocale::EnUs => {
                    if pending_count > 0 {
                        format!("Reminders · {pending_count}/{}", rows.len())
                    } else {
                        format!("Reminders · {} (Done)", rows.len())
                    }
                }
            }
        };
        self.reminders_hdr_label.set_text(&hdr_txt);

        clear_box_children(&self.reminders_list);
        if rows.is_empty() {
            let empty_lbl = gtk4::Label::new(Some(tr(
                loc,
                "点击 + 为当天添加提醒事项",
                "Click + or press A to add a reminder",
            )));
            empty_lbl.add_css_class("nd-caption");
            empty_lbl.set_halign(gtk4::Align::Start);
            self.reminders_list.append(&empty_lbl);
            return;
        }

        let visible_cap = if show_all {
            rows.len()
        } else {
            INLINE_REMINDER_CAP.min(rows.len())
        };
        for item in rows.iter().take(visible_cap) {
            let row_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
            row_box.add_css_class("nd-cal-reminder-row");
            if item.done {
                row_box.add_css_class("done");
            }

            let check_icon = if item.done {
                "object-select-symbolic"
            } else {
                "radio-symbolic"
            };
            let toggle_btn = gtk4::Button::from_icon_name(check_icon);
            toggle_btn.add_css_class("nd-icon-btn");
            toggle_btn.set_cursor_from_name(Some("pointer"));
            let tog_tip = if item.done {
                tr(loc, "标记为未完成", "Mark incomplete")
            } else {
                tr(loc, "标记为已完成", "Mark done")
            };
            toggle_btn.set_tooltip_text(Some(tog_tip));
            {
                let id = item.id;
                let tx = self.ui_tx.clone();
                toggle_btn.connect_clicked(move |_| {
                    let _ = tx.send(UiEvent::ToggleCalendarReminder(id));
                });
            }

            let time_txt = item
                .time_hhmm
                .as_deref()
                .unwrap_or_else(|| tr(loc, "全天", "All day"));
            let time_lbl = gtk4::Label::new(Some(time_txt));
            time_lbl.add_css_class("nd-caption");
            time_lbl.add_css_class("nd-tabular");
            time_lbl.set_width_chars(5);
            time_lbl.set_xalign(0.0);

            let title_lbl = gtk4::Label::new(Some(&item.title));
            title_lbl.add_css_class("nd-user-content");
            title_lbl.set_hexpand(true);
            title_lbl.set_halign(gtk4::Align::Start);
            title_lbl.set_ellipsize(pango::EllipsizeMode::End);
            title_lbl.set_single_line_mode(true);
            if item.done {
                title_lbl.add_css_class("done");
            }

            let del_btn = gtk4::Button::from_icon_name("window-close-symbolic");
            del_btn.add_css_class("nd-icon-btn");
            del_btn.set_cursor_from_name(Some("pointer"));
            let del_tip = tr(loc, "删除提醒", "Delete reminder");
            del_btn.set_tooltip_text(Some(del_tip));
            {
                let id = item.id;
                let tx = self.ui_tx.clone();
                del_btn.connect_clicked(move |_| {
                    let _ = tx.send(UiEvent::DeleteCalendarReminder(id));
                });
            }

            row_box.append(&toggle_btn);
            row_box.append(&time_lbl);
            row_box.append(&title_lbl);
            row_box.append(&del_btn);
            self.reminders_list.append(&row_box);
        }

        if rows.len() > visible_cap {
            let extra = rows.len() - visible_cap;
            let more_txt = match loc {
                UiLocale::ZhCn => format!("展开其余 {extra} 条提醒"),
                UiLocale::EnUs => format!("Show {extra} more"),
            };
            let more_btn = gtk4::Button::with_label(&more_txt);
            more_btn.add_css_class("nd-chip");
            more_btn.set_halign(gtk4::Align::Start);
            more_btn.set_cursor_from_name(Some("pointer"));
            let p = self.clone();
            more_btn.connect_clicked(move |_| {
                p.show_all_reminders.set(true);
                p.render_reminders();
            });
            self.reminders_list.append(&more_btn);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reminder_input_parser_extracts_ascii_and_fullwidth_hhmm_or_all_day() {
        assert_eq!(
            parse_reminder_input("14:30 产品评审"),
            Some((Some("14:30".to_string()), "产品评审".to_string()))
        );
        assert_eq!(
            parse_reminder_input("9：05 取快递"),
            Some((Some("09:05".to_string()), "取快递".to_string()))
        );
        assert_eq!(
            parse_reminder_input("妈妈生日"),
            Some((None, "妈妈生日".to_string()))
        );
        assert_eq!(
            parse_reminder_input("25:99 invalid time stays in title"),
            Some((None, "25:99 invalid time stays in title".to_string()))
        );
        assert_eq!(parse_reminder_input("   "), None);
    }
}
