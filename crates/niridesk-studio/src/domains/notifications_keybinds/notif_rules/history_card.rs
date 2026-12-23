//! Card `"notif-history"` (async SQLite notification history viewer + live test notification
//! dispatcher) for `notifications_keybinds::notif_rules`.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    NotificationRow, TestNotificationDeliveryMethod, default_state_db_path,
    load_recent_notification_history_from, send_test_desktop_notification,
};

use super::super::set_flow_children_unfocusable;
use super::helpers::{
    HISTORY_FETCH_LIMIT, format_history_count_badge, format_timestamp_badge, urgency_badge_meta,
    urgency_choices,
};
use crate::domains::{
    BadgeKind, DomainCoordinator, build_disclosure, build_list, build_section_card,
    clear_box_children, configure_ellipsize, make_pill_button, set_badge_state, set_pointer,
};
use crate::runtime::StudioRuntime;

/// Build Card `"notif-history"` (Recent SQLite Notification History & Live Test Notification
/// Trigger) for Sub-Tab 1 (`"notifications"`).
pub(in crate::domains::notifications_keybinds) fn build_notification_history_and_test_card(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    loc: UiLocale,
) -> (gtk4::Box, Rc<dyn Fn()>) {
    let ro_tip = tr(loc, "只读预览模式", "Read-only preview");
    let (card, hdr, body) = build_section_card(
        tr(
            loc,
            "最近通知历史与测试触发器",
            "Recent Notification History & Rule Tester",
        ),
        Some(tr(
            loc,
            "从本地 SQLite 数据库读取最近通知历史，并可即时发送测试桌面通知以验证上方规则匹配效果。",
            "Browse recent desktop notifications from local SQLite storage and send a live test notification to verify your filter rules.",
        )),
    );

    let count_badge = gtk4::Label::new(Some(&format_history_count_badge(0, loc)));
    count_badge.add_css_class("nd-badge");
    count_badge.add_css_class("nd-tabular");
    hdr.append(&count_badge);

    let btn_refresh = make_pill_button(tr(loc, "刷新历史", "Refresh History"), false);
    hdr.append(&btn_refresh);

    // Live Test Notification Disclosure (collapsed by default so history sits above the fold)
    let test_box = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    test_box.set_hexpand(true);
    let test_disc = build_disclosure(
        tr(
            loc,
            "发送测试桌面通知（实时检验规则与紧急度覆盖）",
            "Send Test Desktop Notification (Verify Filter & Urgency Rules Live)",
        ),
        None,
        false,
        &test_box,
    );

    let test_form_box = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    test_form_box.add_css_class("nd-inset");
    test_form_box.set_hexpand(true);

    let test_entries_flow = gtk4::FlowBox::builder()
        .selection_mode(gtk4::SelectionMode::None)
        .homogeneous(false)
        .min_children_per_line(1)
        .max_children_per_line(3)
        .column_spacing(8)
        .row_spacing(6)
        .hexpand(true)
        .build();

    let test_app_entry = gtk4::Entry::builder()
        .text("NiriDesk Studio")
        .placeholder_text(tr(loc, "应用名称（如：Steam）", "App name (e.g. Steam)"))
        .width_chars(16)
        .hexpand(true)
        .build();
    test_app_entry.update_property(&[gtk4::accessible::Property::Label(tr(
        loc,
        "测试通知应用名称",
        "Test notification application name",
    ))]);

    let test_sum_entry = gtk4::Entry::builder()
        .text(tr(loc, "通知规则实时测试", "Notification Rule Live Test"))
        .placeholder_text(tr(loc, "通知标题", "Notification summary"))
        .hexpand(true)
        .build();
    test_sum_entry.update_property(&[gtk4::accessible::Property::Label(tr(
        loc,
        "测试通知标题",
        "Test notification summary",
    ))]);

    let test_body_entry = gtk4::Entry::builder()
        .text(tr(
            loc,
            "用于验证应用通知过滤规则、静默收纳或紧急度覆盖是否即时生效。",
            "Sent from Studio to verify notification filtering and urgency rules live.",
        ))
        .placeholder_text(tr(loc, "通知正文（可选）", "Notification body (optional)"))
        .hexpand(true)
        .build();
    test_body_entry.update_property(&[gtk4::accessible::Property::Label(tr(
        loc,
        "测试通知正文",
        "Test notification body",
    ))]);

    let test_actions_flow = gtk4::FlowBox::builder()
        .selection_mode(gtk4::SelectionMode::None)
        .homogeneous(false)
        .min_children_per_line(1)
        .max_children_per_line(2)
        .column_spacing(8)
        .row_spacing(6)
        .hexpand(true)
        .build();

    let test_urg_list = gtk4::StringList::new(&urgency_choices(loc));
    let test_urg_dd = gtk4::DropDown::new(Some(test_urg_list), gtk4::Expression::NONE);
    test_urg_dd.set_selected(1);
    test_urg_dd.update_property(&[gtk4::accessible::Property::Label(tr(
        loc,
        "测试通知紧急度",
        "Test notification urgency",
    ))]);
    set_pointer(&test_urg_dd);

    let btn_send_test = make_pill_button(tr(loc, "发送测试通知", "Send Test Notification"), true);
    if runtime.read_only_mode {
        test_app_entry.set_sensitive(false);
        test_sum_entry.set_sensitive(false);
        test_body_entry.set_sensitive(false);
        test_urg_dd.set_sensitive(false);
        btn_send_test.set_sensitive(false);
        for w in [
            test_app_entry.upcast_ref::<gtk4::Widget>(),
            test_sum_entry.upcast_ref::<gtk4::Widget>(),
            test_body_entry.upcast_ref::<gtk4::Widget>(),
            test_urg_dd.upcast_ref::<gtk4::Widget>(),
            btn_send_test.upcast_ref::<gtk4::Widget>(),
        ] {
            w.set_tooltip_text(Some(ro_tip));
        }
    }

    test_entries_flow.insert(&test_app_entry, -1);
    test_entries_flow.insert(&test_sum_entry, -1);
    test_entries_flow.insert(&test_body_entry, -1);
    set_flow_children_unfocusable(&test_entries_flow);

    test_actions_flow.insert(&test_urg_dd, -1);
    test_actions_flow.insert(&btn_send_test, -1);
    set_flow_children_unfocusable(&test_actions_flow);

    test_form_box.append(&test_entries_flow);
    test_form_box.append(&test_actions_flow);
    test_box.append(&test_form_box);

    let test_status_lbl = gtk4::Label::new(Some(tr(
        loc,
        "优先通过会话 D-Bus 发送，未检测到 D-Bus 服务时自动回退至系统通知接口。",
        "Dispatches over session D-Bus first, falling back gracefully to notify-send.",
    )));
    test_status_lbl.add_css_class("nd-caption");
    test_status_lbl.set_halign(gtk4::Align::Start);
    test_status_lbl.set_xalign(0.0);
    test_status_lbl.set_wrap(true);
    test_box.append(&test_status_lbl);

    body.append(&test_disc);

    // History Search Filter
    let hist_search = gtk4::SearchEntry::builder()
        .placeholder_text(tr(
            loc,
            "筛选通知历史（按应用名、标题或正文搜索）",
            "Filter recent notification history by app, summary, or body",
        ))
        .hexpand(true)
        .build();
    hist_search.set_search_delay(140);
    hist_search.update_property(&[gtk4::accessible::Property::Label(tr(
        loc,
        "筛选通知历史",
        "Filter notification history",
    ))]);
    body.append(&hist_search);

    let hist_scroll = gtk4::ScrolledWindow::builder()
        .hscrollbar_policy(gtk4::PolicyType::Never)
        .vscrollbar_policy(gtk4::PolicyType::Automatic)
        .min_content_height(210)
        .max_content_height(360)
        .hexpand(true)
        .build();
    let hist_list_box = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    hist_list_box.set_hexpand(true);
    hist_scroll.set_child(Some(&hist_list_box));
    body.append(&hist_scroll);

    let history_rows_state: Rc<RefCell<Vec<NotificationRow>>> = Rc::new(RefCell::new(Vec::new()));
    let history_error_state: Rc<RefCell<Option<String>>> = Rc::new(RefCell::new(None));

    let render_history_fn: Rc<dyn Fn()> = {
        let state_ref = Rc::clone(&history_rows_state);
        let err_ref = Rc::clone(&history_error_state);
        let list_weak = hist_list_box.downgrade();
        let search_w = hist_search.clone();
        let badge_w = count_badge;

        Rc::new(move || {
            let Some(list_w) = list_weak.upgrade() else {
                return;
            };
            clear_box_children(&list_w);
            if let Some(ref err) = *err_ref.borrow() {
                set_badge_state(
                    &badge_w,
                    BadgeKind::Err,
                    tr(loc, "读取失败", "Read Error"),
                );
                let base = tr(
                    loc,
                    "读取本地 SQLite 通知历史失败",
                    "Failed reading local SQLite notification history",
                );
                let err_lbl = gtk4::Label::new(Some(&format!("{base} ({err})")));
                err_lbl.add_css_class("nd-caption");
                err_lbl.add_css_class("error");
                err_lbl.set_halign(gtk4::Align::Start);
                err_lbl.set_xalign(0.0);
                err_lbl.set_wrap(true);
                list_w.append(&err_lbl);
                return;
            }
            let rows = state_ref.borrow();
            let q_trim = search_w.text().trim().to_lowercase();
            let filtered: Vec<&NotificationRow> = rows
                .iter()
                .filter(|r| {
                    if q_trim.is_empty() {
                        return true;
                    }
                    r.app_name.to_lowercase().contains(&q_trim)
                        || r.summary.to_lowercase().contains(&q_trim)
                        || r.body.to_lowercase().contains(&q_trim)
                })
                .collect();

            set_badge_state(
                &badge_w,
                BadgeKind::Neutral,
                &format_history_count_badge(filtered.len(), loc),
            );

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
                let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
                row.add_css_class("nd-row");
                row.add_css_class("compact");
                row.set_hexpand(true);

                let text_col = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
                text_col.set_hexpand(true);

                let top_line = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
                let app_txt = if item.app_name.trim().is_empty() {
                    tr(loc, "未知应用", "Unknown App")
                } else {
                    item.app_name.trim()
                };
                let app_lbl = gtk4::Label::new(Some(app_txt));
                app_lbl.add_css_class("nd-caption");
                if !item.app_name.trim().is_empty() {
                    app_lbl.add_css_class("nd-user-content");
                }
                app_lbl.set_halign(gtk4::Align::Start);

                let sum_txt = if item.summary.trim().is_empty() {
                    tr(loc, "（无标题通知）", "(Untitled Notification)")
                } else {
                    item.summary.trim()
                };
                let sum_lbl = gtk4::Label::new(Some(sum_txt));
                sum_lbl.add_css_class("nd-row-title");
                if !item.summary.trim().is_empty() {
                    sum_lbl.add_css_class("nd-user-content");
                }
                sum_lbl.set_halign(gtk4::Align::Start);
                configure_ellipsize(&sum_lbl, 44);

                top_line.append(&app_lbl);
                top_line.append(&sum_lbl);
                text_col.append(&top_line);

                if !item.body.trim().is_empty() {
                    let body_lbl = gtk4::Label::new(Some(item.body.trim()));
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

                hist_list.append(&row);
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

    // Initial async load (never blocks UI startup)
    reload_history_fn();

    {
        let rf = Rc::clone(&reload_history_fn);
        btn_refresh.connect_clicked(move |_| rf());
    }
    {
        let render_s = Rc::clone(&render_history_fn);
        hist_search.connect_search_changed(move |_| render_s());
    }

    for entry in [&test_app_entry, &test_sum_entry, &test_body_entry] {
        let btn_act = btn_send_test.clone();
        entry.connect_activate(move |_| {
            if btn_act.is_sensitive() {
                btn_act.emit_clicked();
            }
        });
    }

    {
        let rt_t = runtime.clone();
        let coord_t = coord.clone();
        let app_e = test_app_entry;
        let sum_e = test_sum_entry;
        let body_e = test_body_entry;
        let urg_dd = test_urg_dd;
        let status_t = test_status_lbl;
        let reload_t = Rc::clone(&reload_history_fn);

        btn_send_test.connect_clicked(move |btn| {
            if rt_t.read_only_mode {
                return;
            }
            app_e.remove_css_class("error");
            sum_e.remove_css_class("error");

            let app = app_e.text().trim().to_string();
            let summary = sum_e.text().trim().to_string();
            let body_txt = body_e.text().trim().to_string();
            let urgency = match urg_dd.selected() {
                0 => 0_u8,
                2 => 2_u8,
                _ => 1_u8,
            };

            if app.is_empty() || summary.is_empty() {
                if app.is_empty() {
                    app_e.add_css_class("error");
                }
                if summary.is_empty() {
                    sum_e.add_css_class("error");
                }
                status_t.add_css_class("error");
                status_t.set_text(tr(
                    loc,
                    "测试通知的应用名称与标题均不能为空。",
                    "Test notification application name and summary must not be empty.",
                ));
                return;
            }

            btn.set_sensitive(false);
            status_t.remove_css_class("error");
            status_t.set_text(tr(
                loc,
                "正在发送测试桌面通知…",
                "Sending test desktop notification…",
            ));

            let btn_done = btn.clone();
            let status_done = status_t.clone();
            let coord_done = coord_t.clone();
            let reload_done = Rc::clone(&reload_t);
            let rt_done = rt_t.clone();

            coord_t.spawn_scoped(
                &rt_t,
                async move { send_test_desktop_notification(&app, &summary, &body_txt, urgency).await },
                move |res| {
                    btn_done.set_sensitive(!rt_done.read_only_mode);
                    match res {
                        Ok(outcome) => {
                            status_done.remove_css_class("error");
                            let msg = match outcome.method {
                                TestNotificationDeliveryMethod::Dbus => tr(
                                    loc,
                                    "已通过会话 D-Bus 发送测试通知，可对照通知抽屉与下方历史确认规则效果。",
                                    "Sent test notification via session D-Bus; check the drawer and history below.",
                                ),
                                TestNotificationDeliveryMethod::NotifySendFallback => tr(
                                    loc,
                                    "已通过系统通知接口发送测试通知，可对照下方历史确认规则效果。",
                                    "Sent test notification via notify-send fallback; check history below.",
                                ),
                            };
                            status_done.set_text(msg);
                            coord_done.toast(msg);
                            let rf = Rc::clone(&reload_done);
                            let btn_guard = btn_done.downgrade();
                            glib::timeout_add_local_once(Duration::from_millis(350), move || {
                                if btn_guard.upgrade().is_some() {
                                    rf();
                                }
                            });
                        }
                        Err(err) => {
                            status_done.add_css_class("error");
                            let base = tr(
                                loc,
                                "发送测试通知失败：未检测到可用的桌面通知服务",
                                "Failed sending test notification: no notification daemon available",
                            );
                            let msg = format!("{base} ({err})");
                            status_done.set_text(&msg);
                            coord_done.toast(&msg);
                        }
                    }
                },
            );
        });
    }

    (card, reload_history_fn)
}

