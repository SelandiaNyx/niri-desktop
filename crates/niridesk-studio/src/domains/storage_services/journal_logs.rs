//! Domain 7 Submodule — Live `journalctl` Structured Log Viewer (`"services-journal"` inside
//! `"logs"` sub-tab):
//!
//! - **Owns**:
//!   1. Structured `journalctl` viewer (`query_journalctl_logs`) with Session/System scope toggle,
//!      unit filter entry, syslog severity dropdown (`Info`, `Warn`, `Err`, `Debug`), keyword search,
//!      and monospace formatted log viewport.
//!   2. Cross-card `LogJumpFn` closure allowing `systemd_units/` and `timers_panel/` to jump
//!      straight to a specific unit's session or system logs via `coord.navigate_to(..., "services-journal")`.
//! - **Does NOT own**: systemd unit/timer lifecycle (`systemd_units/`, `timers_panel/`) or
//!   `journalctl` subprocess execution (`niridesk_sys::query_journalctl_logs`).
//! - **Fault-isolation & safety boundaries**: Unit/scope filters execute bounded read-only queries
//!   via `coord.spawn_scoped`; raw log lines render inside a `"nd-user-content"` `TextView` so
//!   arbitrary process output never trips UI copy audits.

mod presentation;
use presentation::{format_journal_entries, journal_error_text};

use std::cell::Cell;
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{JournalLogFilter, query_journalctl_logs};

use crate::domains::{
    BadgeKind, DomainCoordinator, build_section_card, make_pill_button, set_badge_state,
    set_pill_active, set_pointer,
};
use crate::runtime::StudioRuntime;

use super::LogJumpFn;

/// Build `"services-journal"` card and return `(card, jump_to_unit_logs)`.
pub(super) fn build_journal_logs_card(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    loc: UiLocale,
) -> (gtk4::Box, LogJumpFn) {
    let (log_card, log_actions, log_body) = build_section_card(
        tr(
            loc,
            "journalctl 系统与会话日志",
            "Live journalctl Log Viewer",
        ),
        None,
    );
    // A deep link often leaves the pointer over Clear. Keep the hover and
    // keyboard help inside the window so a tooltip surface cannot present
    // with the same frame counter while the new view is being animated.
    let description = gtk4::Label::builder()
        .xalign(0.0)
        .width_chars(1)
        .ellipsize(pango::EllipsizeMode::End)
        .label(tr(
            loc,
            "按服务、严重级别和关键词筛选。复制前请核对日志中的敏感信息。",
            "Filter by unit, severity and keyword. Check for sensitive data before copying.",
        ))
        .build();
    description.add_css_class("nd-caption");
    let help = crate::domains::app_controls::Caption::new(&description);
    log_body.append(&description);
    log_card.set_vexpand(true);
    log_body.set_vexpand(true);

    let log_user_scope = Rc::new(Cell::new(true));
    let log_scope_btn = make_pill_button(tr(loc, "当前：会话日志", "Scope: Session"), true);
    help.describe(
        &log_scope_btn,
        tr(
            loc,
            "切换当前用户日志和系统日志",
            "Toggle between user session logs and system-wide journalctl logs",
        ),
    );
    log_actions.append(&log_scope_btn);

    let log_count_badge = gtk4::Label::new(Some(tr(loc, "待查询", "Ready")));
    log_count_badge.add_css_class("nd-badge");
    log_count_badge.add_css_class("nd-tabular");
    let log_copy_btn = make_pill_button(tr(loc, "复制日志", "Copy"), false);
    help.describe(
        &log_copy_btn,
        tr(
            loc,
            "复制当前日志。请留意日志中可能包含的敏感信息。",
            "Copy these entries. Check for sensitive information first.",
        ),
    );
    log_copy_btn.set_sensitive(false);
    log_actions.append(&log_copy_btn);
    log_actions.append(&log_count_badge);

    let log_filter_box = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    let log_filter_row1 = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let log_filter_row2 = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let log_unit_entry = gtk4::Entry::builder()
        .placeholder_text(tr(
            loc,
            "指定单元（可选，如 pipewire.service）",
            "Unit filter (optional, e.g. pipewire.service)",
        ))
        .hexpand(true)
        .build();
    log_unit_entry.add_css_class("nd-user-content");
    log_unit_entry.update_property(&[gtk4::accessible::Property::Label(tr(
        loc,
        "指定服务单元名称",
        "Unit filter",
    ))]);

    let sev_labels = [
        tr(loc, "信息及以上", "Info & Above"),
        tr(loc, "警告及以上", "Warnings & Above"),
        tr(loc, "仅严重错误", "Errors Only"),
        tr(loc, "全部调试日志", "All Debug Logs"),
    ];
    let log_sev_dd = gtk4::DropDown::from_strings(&sev_labels);
    log_sev_dd.set_selected(0);
    log_sev_dd.update_property(&[gtk4::accessible::Property::Label(tr(
        loc,
        "日志严重级别",
        "Log Severity Filter",
    ))]);
    help.describe(
        &log_sev_dd,
        tr(
            loc,
            "按日志严重级别筛选系统日志",
            "Filter journal logs by severity level",
        ),
    );
    set_pointer(&log_sev_dd);

    let log_kw_entry = gtk4::SearchEntry::builder()
        .placeholder_text(tr(
            loc,
            "输入日志关键词过滤…",
            "Filter log messages by keyword...",
        ))
        .hexpand(true)
        .build();
    log_kw_entry.add_css_class("nd-user-content");
    log_kw_entry.update_property(&[gtk4::accessible::Property::Label(tr(
        loc,
        "日志关键词搜索",
        "Log keyword filter",
    ))]);

    let log_query_btn = gtk4::Button::with_label(tr(loc, "查询日志", "Query Logs"));
    log_query_btn.add_css_class("nd-action-primary");
    set_pointer(&log_query_btn);

    let log_clear_btn = make_pill_button(tr(loc, "清空筛选", "Clear Filters"), false);
    help.describe(
        &log_clear_btn,
        tr(
            loc,
            "清空单元与关键词筛选并重新查询日志",
            "Clear unit and keyword filters and re-query logs",
        ),
    );

    log_filter_row1.append(&log_unit_entry);
    log_filter_row1.append(&log_sev_dd);
    log_filter_row2.append(&log_kw_entry);
    log_filter_row2.append(&log_clear_btn);
    log_filter_row2.append(&log_query_btn);
    log_filter_box.append(&log_filter_row1);
    log_filter_box.append(&log_filter_row2);
    log_body.append(&log_filter_box);

    let log_scroll = gtk4::ScrolledWindow::builder()
        .hscrollbar_policy(gtk4::PolicyType::Automatic)
        .vscrollbar_policy(gtk4::PolicyType::Automatic)
        .min_content_height(460)
        .hexpand(true)
        .vexpand(true)
        .build();
    log_scroll.add_css_class("nd-code-scroll");

    let log_view = gtk4::TextView::builder()
        .editable(false)
        .monospace(true)
        .top_margin(8)
        .bottom_margin(8)
        .left_margin(10)
        .right_margin(10)
        .build();
    log_view.add_css_class("nd-code-editor");
    log_view.add_css_class("nd-user-content");
    log_scroll.set_child(Some(&log_view));
    log_body.append(&log_scroll);

    let log_query_seq = Rc::new(Cell::new(0_u64));
    // Invalidate a pending read on *edits*, not only when a second command
    // starts. Never display or copy a previous scope under new filter labels.
    for input in [
        log_unit_entry.clone().upcast::<gtk4::Editable>(),
        log_kw_entry.clone().upcast::<gtk4::Editable>(),
    ] {
        let seq = log_query_seq.clone();
        let query = log_query_btn.downgrade();
        let copy = log_copy_btn.downgrade();
        let buffer = log_view.buffer().downgrade();
        let badge = log_count_badge.downgrade();
        input.connect_changed(move |_| {
            seq.set(seq.get().wrapping_add(1));
            if let Some(btn) = query.upgrade() {
                btn.set_sensitive(true);
            }
            if let Some(btn) = copy.upgrade() {
                btn.set_sensitive(false);
            }
            if let Some(buffer) = buffer.upgrade() {
                buffer.set_text("");
            }
            if let Some(badge) = badge.upgrade() {
                set_badge_state(&badge, BadgeKind::Neutral, tr(loc, "待查询", "Ready"));
            }
        });
    }
    let run_log_query: Rc<dyn Fn()> = {
        let rt = runtime.clone();
        let coord_c = coord.clone();
        let scope_ref = Rc::clone(&log_user_scope);
        let unit_w = log_unit_entry.downgrade();
        let sev_w = log_sev_dd.downgrade();
        let kw_w = log_kw_entry.downgrade();
        let buf_w = log_view.buffer().downgrade();
        let badge_w = log_count_badge.downgrade();
        let query_btn_w = log_query_btn.downgrade();
        let copy_w = log_copy_btn.downgrade();
        let seq_ref = Rc::clone(&log_query_seq);

        Rc::new(move || {
            let (Some(unit_e), Some(sev_dd), Some(kw_e)) =
                (unit_w.upgrade(), sev_w.upgrade(), kw_w.upgrade())
            else {
                return;
            };
            let this_seq = seq_ref.get().wrapping_add(1);
            seq_ref.set(this_seq);
            let raw_unit = unit_e.text().trim().to_string();
            let max_priority = match sev_dd.selected() {
                1 => Some(4),
                2 => Some(3),
                3 => Some(7),
                _ => Some(6),
            };
            let filter = JournalLogFilter {
                user_scope: scope_ref.get(),
                unit: if raw_unit.is_empty() {
                    None
                } else {
                    Some(raw_unit)
                },
                max_priority,
                keyword: kw_e.text().to_string(),
                limit: 120,
            };
            if let Some(query_btn) = query_btn_w.upgrade() {
                query_btn.set_sensitive(false);
            }
            if let Some(button) = copy_w.upgrade() {
                button.set_sensitive(false);
            }
            if let Some(buffer) = buf_w.upgrade() {
                buffer.set_text("");
            }
            if let Some(badge) = badge_w.upgrade() {
                set_badge_state(&badge, BadgeKind::Neutral, tr(loc, "查询中", "Loading"));
            }
            let copy_done = copy_w.clone();
            let btn_done_w = query_btn_w.clone();
            let buf_done_w = buf_w.clone();
            let badge_done_w = badge_w.clone();
            let coord_done = coord_c.clone();
            let seq_done = Rc::clone(&seq_ref);
            coord_c.spawn_scoped(
                &rt,
                async move {
                    query_journalctl_logs(&filter)
                        .await
                        .map(|entries| (entries.len(), format_journal_entries(&entries, loc)))
                },
                move |res| {
                    if seq_done.get() != this_seq {
                        return;
                    }
                    if let Some(btn_done) = btn_done_w.upgrade() {
                        btn_done.set_sensitive(true);
                    }
                    match res {
                        Ok((count, text)) => {
                            if let Some(button) = copy_done.upgrade() {
                                button.set_sensitive(count != 0);
                            }
                            if let Some(badge_done) = badge_done_w.upgrade() {
                                set_badge_state(
                                    &badge_done,
                                    BadgeKind::Neutral,
                                    &format!("{count} {}", tr(loc, "条日志", "Entries")),
                                );
                            }
                            if let Some(buf_done) = buf_done_w.upgrade() {
                                buf_done.set_text(&text);
                            }
                        }
                        Err(err) => {
                            let msg = journal_error_text(&err, loc);
                            if let Some(badge_done) = badge_done_w.upgrade() {
                                set_badge_state(
                                    &badge_done,
                                    BadgeKind::Err,
                                    tr(loc, "查询失败", "Query Failed"),
                                );
                            }
                            if let Some(buf_done) = buf_done_w.upgrade() {
                                buf_done.set_text(msg);
                            }
                            coord_done.toast(msg);
                        }
                    }
                },
            );
        })
    };

    {
        let scope_ref = Rc::clone(&log_user_scope);
        let rq = Rc::clone(&run_log_query);
        log_scope_btn.connect_clicked(move |btn| {
            let next_user = !scope_ref.get();
            scope_ref.set(next_user);
            set_pill_active(btn, next_user);
            btn.set_label(if next_user {
                tr(loc, "当前：会话日志", "Scope: Session")
            } else {
                tr(loc, "当前：系统日志", "Scope: System")
            });
            rq();
        });
    }
    {
        let q = Rc::clone(&run_log_query);
        let unit_c = log_unit_entry.clone();
        let kw_c = log_kw_entry.clone();
        let sev_c = log_sev_dd.clone();
        log_clear_btn.connect_clicked(move |_| {
            unit_c.set_text("");
            kw_c.set_text("");
            if sev_c.selected() == 0 {
                q();
            } else {
                sev_c.set_selected(0);
            }
        });
    }
    {
        let q = Rc::clone(&run_log_query);
        log_query_btn.connect_clicked(move |_| q());
    }
    {
        let q = Rc::clone(&run_log_query);
        log_unit_entry.connect_activate(move |_| q());
    }
    {
        let q = Rc::clone(&run_log_query);
        log_sev_dd.connect_selected_notify(move |_| q());
    }
    {
        let q = Rc::clone(&run_log_query);
        log_kw_entry.connect_activate(move |_| q());
    }
    {
        let buf_cp = log_view.buffer();
        let coord_cp = coord.clone();
        log_copy_btn.connect_clicked(move |btn| {
            let txt = buf_cp.text(&buf_cp.start_iter(), &buf_cp.end_iter(), false);
            if txt.trim().is_empty() {
                return;
            }
            btn.display().clipboard().set_text(txt.as_str());
            coord_cp.toast(tr(
                loc,
                "已复制日志文本到剪贴板。",
                "Copied logs to clipboard.",
            ));
        });
    }

    {
        let query = run_log_query.clone();
        log_card.connect_map(move |_| {
            if log_query_seq.get() == 0 {
                query();
            }
        });
    }

    let jump_to_unit_logs: LogJumpFn = {
        let scope_ref = Rc::clone(&log_user_scope);
        let scope_btn_w = log_scope_btn.downgrade();
        let unit_e_w = log_unit_entry.downgrade();
        let kw_w = log_kw_entry.downgrade();
        let severity_w = log_sev_dd.downgrade();
        let rq = Rc::clone(&run_log_query);
        let coord_c = coord.clone();
        Rc::new(move |unit: &str, user_scope: bool| {
            scope_ref.set(user_scope);
            if let Some(scope_btn) = scope_btn_w.upgrade() {
                set_pill_active(&scope_btn, user_scope);
                scope_btn.set_label(if user_scope {
                    tr(loc, "当前：会话日志", "Scope: Session")
                } else {
                    tr(loc, "当前：系统日志", "Scope: System")
                });
            }
            let (Some(entry), Some(keyword), Some(severity)) =
                (unit_e_w.upgrade(), kw_w.upgrade(), severity_w.upgrade())
            else {
                return;
            };
            entry.set_text(unit);
            keyword.set_text("");
            // Changing severity already triggers a fresh query through notify.
            if severity.selected() == 0 {
                rq();
            } else {
                severity.set_selected(0);
            }
            coord_c.navigate_to(niridesk_ipc::StudioTab::StorageServices, "services-journal");
        })
    };

    (log_card, jump_to_unit_logs)
}
