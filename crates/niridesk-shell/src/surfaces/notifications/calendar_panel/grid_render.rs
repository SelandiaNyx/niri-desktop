//! 7-column calendar grid (Month / Week Strip) and 2-line Lunar header renderer for [`CalendarPanel`].
//!
//! # Responsibilities
//! - Deduplicates full grid rebuilds via `cal_sig` hashing.
//! - Renders Gregorian day numbers, Lunar/festival/solar-term sub-labels, and `4px` reminder dots.
//! - Captures [`WeakCalendarPanel`] inside day-button click callbacks to prevent widget cycles.
//!
//! # Non-Responsibilities
//! - Does NOT query SQLite directly or render the inline reminders list.

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::gregorian_to_lunar;

use crate::state::{
    build_month_calendar_grid, days_in_month, iso_weekday, local_clock_parts, month_en_short,
    weekday_short,
};
use crate::surfaces::clear_box_children;

use super::CalendarPanel;

impl CalendarPanel {
    /// Render the 7-column calendar grid & 2-line Lunar header (deduplicated via `cal_sig`).
    pub(super) fn render_grid(&self) {
        let i = &self.inner;
        let loc = i.locale.get();
        let y = i.view_year.get();
        let m = i.view_month.get();
        let sel_d = i.selected_day.get().clamp(1, days_in_month(y, m));
        i.selected_day.set(sel_d);
        let week_only = i.week_mode.get();
        let (today_y, today_m, today_d, _, _, _) = local_clock_parts();

        let counts_ref = i.month_counts.borrow();
        let mut h = DefaultHasher::new();
        (y, m, sel_d, today_y, today_m, today_d, week_only, loc.as_code()).hash(&mut h);
        let mut sorted_counts: Vec<(u8, usize, usize)> = counts_ref
            .iter()
            .map(|(&day, &(pend, tot))| (day, pend, tot))
            .collect();
        sorted_counts.sort_unstable();
        sorted_counts.hash(&mut h);
        let sig = h.finish().max(1);
        if i.cal_sig.get() == sig {
            return;
        }
        i.cal_sig.set(sig);

        while let Some(child) = i.cal_grid.first_child() {
            i.cal_grid.remove(&child);
        }

        let sel_dow = iso_weekday(y, m, i32::from(sel_d));
        let wd = weekday_short(i32::from(sel_dow), loc);
        let sel_lunar = gregorian_to_lunar(y, m, i32::from(sel_d));

        match loc {
            UiLocale::ZhCn => {
                i.title_label.set_text(&format!("{y}年 {m:02}月"));
                i.selected_date_label
                    .set_text(&format!("{m}月{sel_d}日 · {wd}"));
                if let Some(ref l) = sel_lunar {
                    let full = l.full_zh_label();
                    i.selected_lunar_label.set_text(&full);
                    i.selected_lunar_label.set_tooltip_text(Some(&full));
                    i.selected_lunar_label.set_visible(true);
                } else {
                    i.selected_lunar_label.set_visible(false);
                }
            }
            UiLocale::EnUs => {
                i.title_label.set_text(&format!("{} {y}", month_en_short(m)));
                i.selected_date_label
                    .set_text(&format!("{wd}, {} {sel_d:02}", month_en_short(m)));
                if let Some(ref l) = sel_lunar {
                    let en = l.full_en_label();
                    i.selected_lunar_label.set_text(&en);
                    i.selected_lunar_label.set_tooltip_text(Some(&en));
                    i.selected_lunar_label.set_visible(true);
                } else {
                    i.selected_lunar_label.set_visible(false);
                }
            }
        }

        // Selected-day status chips (`今天` + solar term / festival in `ZhCn`)
        clear_box_children(&i.selected_chip_box);
        if y == today_y && m == today_m && i32::from(sel_d) == today_d {
            let chip = gtk4::Label::new(Some(tr(loc, "今天", "Today")));
            chip.add_css_class("nd-cal-chip");
            chip.add_css_class("accent");
            i.selected_chip_box.append(&chip);
        }
        if loc.is_zh()
            && let Some(ref l) = sel_lunar
        {
            if let Some(fest) = l.festival {
                let chip = gtk4::Label::new(Some(fest));
                chip.add_css_class("nd-cal-chip");
                chip.add_css_class("festival");
                i.selected_chip_box.append(&chip);
            }
            if let Some(term) = l.solar_term
                && l.festival != Some(term)
            {
                let chip = gtk4::Label::new(Some(term));
                chip.add_css_class("nd-cal-chip");
                chip.add_css_class("solar-term");
                i.selected_chip_box.append(&chip);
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
            i.cal_grid.attach(&lbl, col as i32, 0, 1, 1);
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

                let inner_box = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
                inner_box.set_halign(gtk4::Align::Center);
                inner_box.set_valign(gtk4::Align::Center);

                let day_lbl = gtk4::Label::new(Some(&cell.day.to_string()));
                day_lbl.add_css_class("nd-cal-day-num");
                day_lbl.add_css_class("nd-tabular");
                if col >= 5 && cell.in_current_month {
                    day_lbl.add_css_class("weekend");
                }
                inner_box.append(&day_lbl);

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
                    inner_box.append(&sub_lbl);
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
                inner_box.append(&dot);
                btn.set_child(Some(&inner_box));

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
                    let weak = self.downgrade();
                    let cy = cell.year;
                    let cm = cell.month;
                    let cd = cell.day;
                    btn.connect_clicked(move |_| {
                        if let Some(p) = weak.upgrade() {
                            p.select_date(cy, cm, cd);
                        }
                    });
                }

                i.cal_grid.attach(&btn, col as i32, grid_row_out, 1, 1);
            }
            grid_row_out += 1;
        }
    }
}
