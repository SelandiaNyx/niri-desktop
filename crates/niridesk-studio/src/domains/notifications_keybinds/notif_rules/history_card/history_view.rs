//! Scrolled SQLite notification history viewer and async background loader for
//! `notifications_keybinds::notif_rules::history_card`.
//!
//! - **Owns**: Search entry, scrolled list container, row rendering with `.nd-user-content`
//!   tagging, empty/error states, and `spawn_blocking` SQLite history reload.
//! - **Explicitly does NOT own**: Test notification form or D-Bus sending (`test_form.rs`), or
//!   text sanitization rules (`sanitize.rs`).
//! - **Safety & lifecycle boundaries**: Captured widget handles inside `render_history_fn` are
//!   exclusively `glib::WeakRef`s so `hist_search` and `count_badge` cannot form strong cycles
//!   with the closure graph.

use std::cell::RefCell;
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    NotificationRow, default_state_db_path, load_recent_notification_history_from,
};

use super::sanitize::{
    filter_history_rows, format_history_error_text, resolve_display_history_row,
};
use super::super::helpers::{
    HISTORY_FETCH_LIMIT, format_history_count_badge, format_timestamp_badge, urgency_badge_meta,
};
use crate::domains::{
    BadgeKind, DomainCoordinator, build_list, clear_box_children, configure_ellipsize,
    set_badge_state,
};
use crate::runtime::StudioRuntime;

/// Widgets comprising the notification history search bar and scrolled list viewport.
pub(super) struct HistoryViewer {
    pub(super) search_entry: gtk4::SearchEntry,
    pub(super) scroll: gtk4::ScrolledWindow,
    list_box: gtk4::Box,
}

/// Build the history search entry and scrolled list container.
pub(super) fn build_history_viewer(loc: UiLocale) -> HistoryViewer {
    let search_entry = gtk4::SearchEntry::builder()
        .placeholder_text(tr(
            loc,
            "筛选通知历史（按应用名、标题或正文搜索）",
            "Filter recent notification history by app, summary, or body",
        ))
        .hexpand(true)
        .build();
    search_entry.set_search_delay(140);
    search_entry.update_property(&[gtk4::accessible::Property::Label(tr(
        loc,
        "筛选通知历史",
        "Filter notification history",
    ))]);

    let scroll = gtk4::ScrolledWindow::builder()
        .hscrollbar_policy(gtk4::PolicyType::Never)
        .vscrollbar_policy(gtk4::PolicyType::Automatic)
        .min_content_height(210)
        .max_content_height(360)
        .hexpand(true)
        .build();
    let list_box = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    list_box.set_hexpand(true);
    scroll.set_child(Some(&list_box));

    HistoryViewer {
        search_entry,
        scroll,
        list_box,
    }
}

/// Build one compact notification history row with sanitized display text and badges.
fn build_history_row(item: &NotificationRow, loc: UiLocale) -> gtk4::Box {
    let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
    row.add_css_class("nd-row");
    row.add_css_class("compact");
    row.set_hexpand(true);

    let text_col = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
    text_col.set_hexpand(true);

    let display = resolve_display_history_row(item, loc);

    let top_line = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    let app_lbl = gtk4::Label::new(Some(&display.app_text));
    app_lbl.add_css_class("nd-caption");
    if display.app_is_user {
        app_lbl.add_css_class("nd-user-content");
    }
    app_lbl.set_halign(gtk4::Align::Start);

    let sum_lbl = gtk4::Label::new(Some(&display.summary_text));
    sum_lbl.add_css_class("nd-row-title");
    if display.summary_is_user {
        sum_lbl.add_css_class("nd-user-content");
    }
    sum_lbl.set_halign(gtk4::Align::Start);
    configure_ellipsize(&sum_lbl, 44);

    top_line.append(&app_lbl);
    top_line.append(&sum_lbl);
    text_col.append(&top_line);

    if let Some(ref body_txt) = display.body_text {
        let body_lbl = gtk4::Label::new(Some(body_txt));
        body_lbl.add_css_class("nd-caption");
        body_lbl.add_css_class("nd-user-content");
        body_lbl.set_halign(gtk4::Align::Start);
        configure_ellipsize(&body_lbl, 68);
        text_col.append(&body_lbl);
    }

    row.append(&text_col);

    let (urg_txt, urg_cls) = urgency_badge_meta(item.urgency, loc);
    let urg_badge = gtk4::Label::new(Some(urg_txt));
    urg_badge.add_css_class("nd-badge");
    if let Some(cls) = urg_cls {
        urg_badge.add_css_class(cls);
    }
    urg_badge.set_valign(gtk4::Align::Center);
    row.append(&urg_badge);

    let read_badge = gtk4::Label::new(Some(if item.read {
        tr(loc, "已读", "Read")
    } else {
        tr(loc, "未读", "Unread")
    }));
    read_badge.add_css_class("nd-badge");
    if !item.read {
        read_badge.add_css_class("nd-badge-ok");
    }
    read_badge.set_valign(gtk4::Align::Center);
    row.append(&read_badge);

    let ts_str = format_timestamp_badge(item.timestamp_ms);
    if !ts_str.is_empty() {
        let ts_lbl = gtk4::Label::new(Some(&ts_str));
        ts_lbl.add_css_class("nd-caption");
        ts_lbl.add_css_class("nd-tabular");
        ts_lbl.set_valign(gtk4::Align::Center);
        row.append(&ts_lbl);
    }

    row
}

/// Shared callback handle for history re-render and async reload triggers.
pub(super) type HistoryActionFn = Rc<dyn Fn()>;

/// Wire weak-referenced history rendering and async SQLite reloading closures.
pub(super) fn wire_history_loader(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    count_badge: &gtk4::Label,
    viewer: &HistoryViewer,
    loc: UiLocale,
) -> (HistoryActionFn, HistoryActionFn) {
    let history_rows_state: Rc<RefCell<Vec<NotificationRow>>> = Rc::new(RefCell::new(Vec::new()));
    let history_error_state: Rc<RefCell<Option<String>>> = Rc::new(RefCell::new(None));

    let render_history_fn: Rc<dyn Fn()> = {
        let state_ref = Rc::clone(&history_rows_state);
        let err_ref = Rc::clone(&history_error_state);
        let list_weak = viewer.list_box.downgrade();
        let search_weak = viewer.search_entry.downgrade();
        let badge_weak = count_badge.downgrade();

        Rc::new(move || {
            let Some(list_w) = list_weak.upgrade() else {
                return;
            };
            clear_box_children(&list_w);
            if let Some(ref err) = *err_ref.borrow() {
                if let Some(badge_w) = badge_weak.upgrade() {
                    set_badge_state(&badge_w, BadgeKind::Err, tr(loc, "读取失败", "Read Error"));
                }
                let err_lbl = gtk4::Label::new(Some(&format_history_error_text(err, loc)));
                err_lbl.add_css_class("nd-caption");
                err_lbl.add_css_class("error");
                err_lbl.set_halign(gtk4::Align::Start);
                err_lbl.set_xalign(0.0);
                err_lbl.set_wrap(true);
                list_w.append(&err_lbl);
                return;
            }

            let rows = state_ref.borrow();
            let query = search_weak
                .upgrade()
                .map(|s| s.text().to_string())
                .unwrap_or_default();
            let filtered = filter_history_rows(&rows, &query);

            if let Some(badge_w) = badge_weak.upgrade() {
                set_badge_state(
                    &badge_w,
                    BadgeKind::Neutral,
                    &format_history_count_badge(filtered.len(), loc),
                );
            }

            if filtered.is_empty() {
                let msg = if rows.is_empty() {
                    tr(
                        loc,
                        "本地 SQLite 归档中暂无历史通知记录，可点击上方发送一条测试通知。",
                        "No notifications archived in local SQLite yet. Send a test notification above.",
                    )
                } else {
                    tr(
                        loc,
                        "未找到匹配筛选条件的通知记录。",
                        "No notification history rows match your search filter.",
                    )
                };
                let empty = gtk4::Label::new(Some(msg));
                empty.add_css_class("nd-caption");
                empty.set_halign(gtk4::Align::Start);
                list_w.append(&empty);
                return;
            }

            let hist_list = build_list();
            for item in filtered.into_iter().take(HISTORY_FETCH_LIMIT) {
                hist_list.append(&build_history_row(item, loc));
            }
            list_w.append(&hist_list);
        })
    };

    let reload_history_fn: Rc<dyn Fn()> = {
        let rt_h = runtime.clone();
        let coord_h = coord.clone();
        let state_h = Rc::clone(&history_rows_state);
        let err_h = Rc::clone(&history_error_state);
        let render_h = Rc::clone(&render_history_fn);

        Rc::new(move || {
            let state_done = Rc::clone(&state_h);
            let err_done = Rc::clone(&err_h);
            let render_done = Rc::clone(&render_h);
            coord_h.spawn_scoped(
                &rt_h,
                async move {
                    tokio::task::spawn_blocking(|| {
                        load_recent_notification_history_from(
                            &default_state_db_path(),
                            HISTORY_FETCH_LIMIT,
                        )
                        .map_err(|e| e.to_string())
                    })
                    .await
                    .map_err(|e| format!("history read task panicked: {e}"))
                    .and_then(|r| r)
                },
                move |res| {
                    match res {
                        Ok(rows) => {
                            *err_done.borrow_mut() = None;
                            *state_done.borrow_mut() = rows;
                        }
                        Err(err) => {
                            state_done.borrow_mut().clear();
                            *err_done.borrow_mut() = Some(err);
                        }
                    }
                    render_done();
                },
            );
        })
    };

    (render_history_fn, reload_history_fn)
}
