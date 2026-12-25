//! Widget hierarchy builder and `Rc<CalendarPanelInner>` constructor for [`CalendarPanel`].
//!
//! ## What This Module Owns
//! - Builds the `.nd-bento-card` layout tree: month navigation bar, 2-line selected-day Lunar
//!   header, 7-column calendar grid, and inline quick-add reminders drawer widgets.
//! - Provides [`CalendarPanel::new`], delegating signal wiring to `controls_wire` and
//!   `reminder_form` so every GTK callback captures only [`super::WeakCalendarPanel`].
//!
//! ## What This Module Does NOT Own
//! - Signal callbacks, keyboard/date navigation, or localized chrome updates (`controls_wire`).
//! - Reminder submission or SQLite store synchronization (`reminder_form`).
//! - Grid or reminder row rendering (`grid_render`, `reminders_render`).
//!
//! ## Isolation & Degradation Boundary
//! - Pure GTK4 widget construction; performs no SQLite, filesystem, or IPC I/O.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use tokio::sync::mpsc::UnboundedSender;

use crate::state::{UiEvent, local_clock_parts};

use super::{CalendarPanel, CalendarPanelInner};

impl CalendarPanel {
    /// Construct a self-contained calendar and inline reminders card and wire weak callbacks.
    pub(in crate::surfaces::notifications) fn new(
        loc: UiLocale,
        reduced_motion: bool,
        locale: Rc<Cell<UiLocale>>,
        ui_tx: UnboundedSender<UiEvent>,
    ) -> Self {
        let panel = Self {
            inner: Rc::new(build_panel_inner(loc, reduced_motion, locale, ui_tx)),
        };
        panel.wire_nav_signals();
        panel.wire_reminder_form_signals();
        panel
    }
}

fn build_panel_inner(
    loc: UiLocale,
    reduced_motion: bool,
    locale: Rc<Cell<UiLocale>>,
    ui_tx: UnboundedSender<UiEvent>,
) -> CalendarPanelInner {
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

    CalendarPanelInner {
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
    }
}
