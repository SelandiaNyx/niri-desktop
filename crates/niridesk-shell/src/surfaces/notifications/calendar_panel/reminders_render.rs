//! Inline selected-day SQLite reminders list renderer for [`CalendarPanel`].
//!
//! # Responsibilities
//! - Deduplicates reminders list rebuilds via `rem_sig`.
//! - Caps inline rows at [`INLINE_REMINDER_CAP`] behind a `+N more` toggle chip.
//! - Uses [`WeakCalendarPanel`] inside `more_btn` callbacks and sets accessible labels on toggle
//!   and delete icon buttons.
//!
//! # Non-Responsibilities
//! - Does NOT mutate SQLite directly (dispatches `UiEvent::{Toggle,Delete}CalendarReminder`).

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;

use crate::state::UiEvent;
use crate::surfaces::clear_box_children;

use super::CalendarPanel;

/// Maximum reminders shown inline before collapsing behind a `+N more` toggle chip.
const INLINE_REMINDER_CAP: usize = 3;

impl CalendarPanel {
    pub(super) fn render_reminders(&self) {
        let i = &self.inner;
        let loc = i.locale.get();
        let rows = i.selected_reminders.borrow();
        let show_all = i.show_all_reminders.get();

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
        if i.rem_sig.get() == sig {
            return;
        }
        i.rem_sig.set(sig);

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
        i.reminders_hdr_label.set_text(&hdr_txt);

        clear_box_children(&i.reminders_list);
        if rows.is_empty() {
            let empty_lbl = gtk4::Label::new(Some(tr(
                loc,
                "点击 + 为当天添加提醒事项",
                "Click + or press A to add a reminder",
            )));
            empty_lbl.add_css_class("nd-caption");
            empty_lbl.set_halign(gtk4::Align::Start);
            i.reminders_list.append(&empty_lbl);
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
            toggle_btn.update_property(&[gtk4::accessible::Property::Label(tog_tip)]);
            {
                let id = item.id;
                let tx = i.ui_tx.clone();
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
            del_btn.update_property(&[gtk4::accessible::Property::Label(del_tip)]);
            {
                let id = item.id;
                let tx = i.ui_tx.clone();
                del_btn.connect_clicked(move |_| {
                    let _ = tx.send(UiEvent::DeleteCalendarReminder(id));
                });
            }

            row_box.append(&toggle_btn);
            row_box.append(&time_lbl);
            row_box.append(&title_lbl);
            row_box.append(&del_btn);
            i.reminders_list.append(&row_box);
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
            let weak = self.downgrade();
            more_btn.connect_clicked(move |_| {
                if let Some(p) = weak.upgrade() {
                    p.inner.show_all_reminders.set(true);
                    p.render_reminders();
                }
            });
            i.reminders_list.append(&more_btn);
        }
    }
}
