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

use std::cell::Cell;
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{JournalLogEntry, JournalLogFilter, SystemOpsError, query_journalctl_logs};

use crate::domains::{
    BadgeKind, DomainCoordinator, build_section_card, make_pill_button, set_badge_state,
    set_pill_active, set_pointer,
};
use crate::runtime::{StudioInitialData, StudioRuntime};

use super::LogJumpFn;
use super::disks_mounts::{MAX_ERROR_DISPLAY_CHARS, sanitize_display_text};

/// Build `"services-journal"` card and return `(card, jump_to_unit_logs)`.
pub(super) fn build_journal_logs_card(
    runtime: &StudioRuntime,
    initial: &StudioInitialData,
    coord: &DomainCoordinator,
    loc: UiLocale,
) -> (gtk4::Box, LogJumpFn) {
    let (log_card, log_actions, log_body) = build_section_card(
        tr(loc, "journalctl 系统与会话日志", "Live journalctl Log Viewer"),
        Some(tr(
            loc,
            "按服务单元、严重级别与关键词实时筛选结构化系统日志（自动清洗 ANSI 终端控制符）。",
            "Filter live structured journalctl entries by unit name, severity priority, and keyword (ANSI escape codes stripped automatically).",
        )),
    );
    log_card.set_vexpand(true);
    log_body.set_vexpand(true);

    let log_user_scope = Rc::new(Cell::new(true));
    let log_scope_btn = make_pill_button(tr(loc, "当前：会话日志", "Scope: Session"), true);
    log_scope_btn.set_tooltip_text(Some(tr(
        loc,
        "切换仅查看当前用户会话日志或全系统 journalctl 日志",
        "Toggle between user session logs and system-wide journalctl logs",
    )));
    log_actions.append(&log_scope_btn);

    let log_count_badge = gtk4::Label::new(Some(&match loc {
        UiLocale::ZhCn => format!("{} 条日志", initial.journal_logs.len()),
        UiLocale::EnUs => format!("{} Entries", initial.journal_logs.len()),
    }));
    log_count_badge.add_css_class("nd-badge");
    log_count_badge.add_css_class("nd-tabular");
    let log_copy_btn = make_pill_button(tr(loc, "复制日志", "Copy"), false);
    log_copy_btn.set_tooltip_text(Some(tr(
        loc,
        "复制当前已清洗的日志文本到剪贴板",
        "Copy the currently displayed clean log text to clipboard",
    )));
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
    log_sev_dd.set_tooltip_text(Some(tr(
        loc,
        "按日志严重级别筛选系统日志",
        "Filter journal logs by severity level",
    )));
    set_pointer(&log_sev_dd);

    let log_kw_entry = gtk4::SearchEntry::builder()
        .placeholder_text(tr(
            loc,
            "输入日志关键词过滤…",
            "Filter log messages by keyword...",
        ))
        .hexpand(true)
        .build();
    log_kw_entry.update_property(&[gtk4::accessible::Property::Label(tr(
        loc,
        "日志关键词搜索",
        "Log keyword filter",
    ))]);

    let log_query_btn = gtk4::Button::with_label(tr(loc, "查询日志", "Query Logs"));
    log_query_btn.add_css_class("nd-action-primary");
    set_pointer(&log_query_btn);

    let log_clear_btn = make_pill_button(tr(loc, "清空筛选", "Clear Filters"), false);
    log_clear_btn.set_tooltip_text(Some(tr(
        loc,
        "清空单元与关键词筛选并重新查询日志",
        "Clear unit and keyword filters and re-query logs",
    )));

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
    log_view
        .buffer()
        .set_text(&format_journal_entries(&initial.journal_logs, loc));
    log_scroll.set_child(Some(&log_view));
    log_body.append(&log_scroll);

    let log_query_seq = Rc::new(Cell::new(0_u64));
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
                        .map_err(|e: SystemOpsError| e.to_string())
                },
                move |res| {
                    if seq_done.get() != this_seq {
                        return;
                    }
                    if let Some(btn_done) = btn_done_w.upgrade() {
                        btn_done.set_sensitive(true);
                    }
                    match res {
                        Ok(entries) => {
                            if let Some(badge_done) = badge_done_w.upgrade() {
                                set_badge_state(
                                    &badge_done,
                                    BadgeKind::Neutral,
                                    &match loc {
                                        UiLocale::ZhCn => format!("{} 条日志", entries.len()),
                                        UiLocale::EnUs => format!("{} Entries", entries.len()),
                                    },
                                );
                                badge_done.set_tooltip_text(None);
                            }
                            if let Some(buf_done) = buf_done_w.upgrade() {
                                buf_done.set_text(&format_journal_entries(&entries, loc));
                            }
                        }
                        Err(err) => {
                            let err_disp = sanitize_display_text(&err, MAX_ERROR_DISPLAY_CHARS);
                            if let Some(badge_done) = badge_done_w.upgrade() {
                                set_badge_state(
                                    &badge_done,
                                    BadgeKind::Err,
                                    tr(loc, "查询失败", "Query Failed"),
                                );
                                badge_done.set_tooltip_text(Some(&err_disp));
                            }
                            let msg = match loc {
                                UiLocale::ZhCn => format!("读取 journalctl 日志失败：{err_disp}"),
                                UiLocale::EnUs => format!("Failed querying journalctl logs: {err_disp}"),
                            };
                            if let Some(buf_done) = buf_done_w.upgrade() {
                                buf_done.set_text(&msg);
                            }
                            coord_done.toast(&msg);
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
            sev_c.set_selected(0);
            q();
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
            coord_cp.toast(tr(loc, "已复制日志文本到剪贴板。", "Copied logs to clipboard."));
        });
    }

    let jump_to_unit_logs: LogJumpFn = {
        let scope_ref = Rc::clone(&log_user_scope);
        let scope_btn_w = log_scope_btn.downgrade();
        let unit_e_w = log_unit_entry.downgrade();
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
            if let Some(unit_w) = unit_e_w.upgrade() {
                unit_w.set_text(unit);
            }
            rq();
            coord_c.navigate_to(niridesk_ipc::StudioTab::StorageServices, "services-journal");
        })
    };

    (log_card, jump_to_unit_logs)
}

fn format_journal_entries(entries: &[JournalLogEntry], locale: UiLocale) -> String {
    if entries.is_empty() {
        return tr(
            locale,
            "-- 当前筛选条件下没有匹配的日志 --",
            "-- no journal entries matched current filter --",
        )
        .to_string();
    }
    let mut out = String::new();
    for e in entries {
        let secs = (e.timestamp_usec / 1_000_000) as i64;
        let ts = glib::DateTime::from_unix_local(secs)
            .and_then(|dt| dt.format("%H:%M:%S"))
            .map(|g| g.to_string())
            .unwrap_or_else(|_| "00:00:00".to_string());
        let prio_tag = match e.priority {
            0..=3 => "ERR ",
            4 => "WARN",
            5 => "NOTE",
            6 => "INFO",
            _ => "DBG ",
        };
        let clean_unit = sanitize_display_text(&e.unit, MAX_ERROR_DISPLAY_CHARS);
        let clean_msg = niridesk_sys::sanitize_journal_message(&e.message);
        out.push_str(&format!("[{ts}] [{prio_tag}] {clean_unit}: {clean_msg}\n"));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use niridesk_design::validate_single_language_copy;

    #[test]
    fn journal_formatting_and_copy_pass_single_language_audit() {
        let empty_zh = format_journal_entries(&[], UiLocale::ZhCn);
        let empty_en = format_journal_entries(&[], UiLocale::EnUs);
        assert!(empty_zh.contains("没有匹配的日志"));
        assert!(empty_en.contains("no journal entries matched"));

        let logs = vec![
            JournalLogEntry {
                timestamp_usec: 1_700_000_000_000_000,
                unit: "niridesk-shell.service".into(),
                priority: 3,
                pid: Some(1234),
                message: "GPU probe recovered".into(),
            },
            JournalLogEntry {
                timestamp_usec: 1_700_000_005_000_000,
                unit: "pipewire.service".into(),
                priority: 4,
                pid: None,
                message: "\x1b[33mXRUN\x1b[0m avoided".into(),
            },
        ];
        let rendered = format_journal_entries(&logs, UiLocale::EnUs);
        assert!(rendered.contains("[ERR ] niridesk-shell.service: GPU probe recovered"));
        assert!(rendered.contains("[WARN] pipewire.service: XRUN avoided"));
        assert!(!rendered.contains('\x1b'));
        assert!(!rendered.contains("[0m"));

        for loc in UiLocale::ALL {
            for s in [
                tr(loc, "journalctl 系统与会话日志", "Live journalctl Log Viewer"),
                tr(
                    loc,
                    "按服务单元、严重级别与关键词实时筛选结构化系统日志（自动清洗 ANSI 终端控制符）。",
                    "Filter live structured journalctl entries by unit name, severity priority, and keyword (ANSI escape codes stripped automatically).",
                ),
                tr(loc, "当前：会话日志", "Scope: Session"),
                tr(loc, "当前：系统日志", "Scope: System"),
                tr(loc, "复制日志", "Copy"),
                tr(loc, "查询日志", "Query Logs"),
            ] {
                assert_eq!(validate_single_language_copy(loc, s), Ok(()));
            }
        }
    }
}
