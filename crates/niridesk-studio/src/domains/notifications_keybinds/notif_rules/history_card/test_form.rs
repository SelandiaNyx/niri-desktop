//! Collapsed live test notification disclosure and D-Bus dispatch handler for
//! `notifications_keybinds::notif_rules::history_card`.
//!
//! - **Owns**: Form controls (app, summary, body, urgency dropdown, send button, status label),
//!   read-only sensitivity/tooltips, cycle-free entry activation, and async test dispatch.
//! - **Explicitly does NOT own**: History SQLite querying or list rendering (`history_view.rs`),
//!   or pure error formatting (`sanitize.rs`).
//! - **Safety & lifecycle boundaries**: Captures `glib::WeakRef` for every sibling and callback
//!   widget so `Entry <-> Button` and in-flight async D-Bus calls/timers never form strong GTK
//!   reference cycles or resurrect destroyed widgets.

use std::rc::Rc;
use std::time::Duration;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{TestNotificationDeliveryMethod, send_test_desktop_notification};

use super::sanitize::{format_test_send_error_text, urgency_from_dropdown_index};
use super::super::super::set_flow_children_unfocusable;
use super::super::helpers::urgency_choices;
use crate::domains::{DomainCoordinator, build_disclosure, make_pill_button, set_pointer};
use crate::runtime::StudioRuntime;

/// Weak handles to test notification form widgets, breaking strong `Entry <-> Button` cycles.
#[derive(Clone)]
struct WeakTestFormWidgets {
    app_entry: glib::WeakRef<gtk4::Entry>,
    summary_entry: glib::WeakRef<gtk4::Entry>,
    body_entry: glib::WeakRef<gtk4::Entry>,
    urgency_dd: glib::WeakRef<gtk4::DropDown>,
    status_lbl: glib::WeakRef<gtk4::Label>,
}

/// Build the collapsed live test notification disclosure and wire weak-referenced send handling.
pub(super) fn build_test_notification_section(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    ro_tip: &'static str,
    reload_history_fn: Rc<dyn Fn()>,
    loc: UiLocale,
) -> gtk4::Box {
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
        "直接通过会话 D-Bus 桌面通知服务实时发送测试通知。",
        "Dispatches directly over session D-Bus (org.freedesktop.Notifications).",
    )));
    test_status_lbl.add_css_class("nd-caption");
    test_status_lbl.set_halign(gtk4::Align::Start);
    test_status_lbl.set_xalign(0.0);
    test_status_lbl.set_wrap(true);
    test_box.append(&test_status_lbl);

    let weak_form = WeakTestFormWidgets {
        app_entry: test_app_entry.downgrade(),
        summary_entry: test_sum_entry.downgrade(),
        body_entry: test_body_entry.downgrade(),
        urgency_dd: test_urg_dd.downgrade(),
        status_lbl: test_status_lbl.downgrade(),
    };

    for entry in [&test_app_entry, &test_sum_entry, &test_body_entry] {
        let btn_weak = btn_send_test.downgrade();
        entry.connect_activate(move |_| {
            if let Some(btn_act) = btn_weak.upgrade()
                && btn_act.is_sensitive()
            {
                btn_act.emit_clicked();
            }
        });
    }

    wire_send_test_handler(&btn_send_test, weak_form, runtime, coord, reload_history_fn, loc);

    test_disc
}

fn wire_send_test_handler(
    btn_send_test: &gtk4::Button,
    form: WeakTestFormWidgets,
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    reload_history_fn: Rc<dyn Fn()>,
    loc: UiLocale,
) {
    let rt_t = runtime.clone();
    let coord_t = coord.clone();

    btn_send_test.connect_clicked(move |btn| {
        if rt_t.read_only_mode {
            return;
        }
        let (Some(app_e), Some(sum_e), Some(body_e), Some(urg_dd), Some(status_t)) = (
            form.app_entry.upgrade(),
            form.summary_entry.upgrade(),
            form.body_entry.upgrade(),
            form.urgency_dd.upgrade(),
            form.status_lbl.upgrade(),
        ) else {
            return;
        };

        app_e.remove_css_class("error");
        sum_e.remove_css_class("error");

        let app = app_e.text().trim().to_string();
        let summary = sum_e.text().trim().to_string();
        let body_txt = body_e.text().trim().to_string();
        let urgency = urgency_from_dropdown_index(urg_dd.selected());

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

        let btn_weak = btn.downgrade();
        let status_weak = status_t.downgrade();
        let coord_done = coord_t.clone();
        let reload_done = Rc::clone(&reload_history_fn);
        let rt_done = rt_t.clone();

        coord_t.spawn_scoped(
            &rt_t,
            async move { send_test_desktop_notification(&app, &summary, &body_txt, urgency).await },
            move |res| {
                if let Some(btn_c) = btn_weak.upgrade() {
                    btn_c.set_sensitive(!rt_done.read_only_mode);
                }
                match res {
                    Ok(outcome) => {
                        let msg = match outcome.method {
                            TestNotificationDeliveryMethod::Dbus => tr(
                                loc,
                                "已通过会话 D-Bus 发送测试通知，可对照通知抽屉与下方历史确认规则效果。",
                                "Sent test notification via session D-Bus; check the drawer and history below.",
                            ),
                            TestNotificationDeliveryMethod::NotifySendFallback => tr(
                                loc,
                                "已通过兼容通知通道发送测试通知，可对照下方历史确认规则效果。",
                                "Sent test notification via compatibility channel; check history below.",
                            ),
                        };
                        if let Some(status_c) = status_weak.upgrade() {
                            status_c.remove_css_class("error");
                            status_c.set_text(msg);
                        }
                        coord_done.toast(msg);
                        let rf = Rc::clone(&reload_done);
                        let btn_guard = btn_weak.clone();
                        glib::timeout_add_local_once(Duration::from_millis(350), move || {
                            if btn_guard.upgrade().is_some() {
                                rf();
                            }
                        });
                    }
                    Err(err) => {
                        let msg = format_test_send_error_text(&err.to_string(), loc);
                        if let Some(status_c) = status_weak.upgrade() {
                            status_c.add_css_class("error");
                            status_c.set_text(&msg);
                        }
                        coord_done.toast(&msg);
                    }
                }
            },
        );
    });
}
