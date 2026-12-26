//! Card `"notif-rules"` shell, DND/Clear-History IPC header actions, and new-rule creation form
//! for `notifications_keybinds::notif_rules`.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::{DaemonRequest, DaemonResponse, IpcClient, UiLocale};
use niridesk_sys::{NotificationRule, clear_notification_history_from, default_state_db_path};

use super::super::{RefreshHistoryHook, set_flow_children_unfocusable};
use super::helpers::{action_choices, format_dnd_button_label, validate_notification_regex};
use super::rules_list::{
    NotifRulesUi, RULE_ERROR_MAX_CHARS, sanitize_rule_display_text, wire_rules_list_and_add,
};
use crate::domains::{
    DomainCoordinator, confirm_destructive, build_section_card,
    make_pill_button, set_pill_active, set_pointer,
};
use crate::runtime::{StudioInitialData, StudioRuntime};

/// Build Card `"notif-rules"` for Sub-Tab 1 (`"notifications"`).
pub(in crate::domains::notifications_keybinds) fn build_notification_rules_card(
    runtime: &StudioRuntime,
    initial: &StudioInitialData,
    coord: &DomainCoordinator,
    loc: UiLocale,
    refresh_history_hook: RefreshHistoryHook,
) -> gtk4::Box {
    let (rules_card, rules_hdr, rules_body) = build_section_card(
        tr(loc, "应用级通知过滤与紧急度规则", "Per-App Notification Rules"),
        Some(tr(
            loc,
            "按应用名称或通知标题匹配正则，自动静默收纳至抽屉、完全忽略或覆盖通知紧急度。",
            "Match application names or notification summaries by regex to archive silently, ignore completely, or override urgency.",
        )),
    );

    let ro_tip = tr(loc, "只读预览模式", "Read-only preview");
    let dnd_state = Rc::new(Cell::new(initial.shell_snapshot.dnd_enabled));
    let btn_dnd = make_pill_button(
        format_dnd_button_label(dnd_state.get(), loc),
        dnd_state.get(),
    );
    btn_dnd.set_tooltip_text(Some(if runtime.read_only_mode {
        ro_tip
    } else {
        tr(loc, "点击切换勿扰模式", "Click to toggle Do Not Disturb mode")
    }));
    if runtime.read_only_mode {
        btn_dnd.set_sensitive(false);
    }
    {
        let rt = runtime.clone();
        let coord_c = coord.clone();
        let dnd_ref = Rc::clone(&dnd_state);
        btn_dnd.connect_clicked(move |btn| {
            if rt.read_only_mode {
                return;
            }
            btn.set_sensitive(false);
            let sock = rt.socket_path.clone();
            let btn_weak = btn.downgrade();
            let dnd_done = Rc::clone(&dnd_ref);
            let coord_done = coord_c.clone();
            let ro_done = rt.read_only_mode;
            coord_c.spawn_scoped(
                &rt,
                async move {
                    IpcClient::send_oneshot_with_timeout(
                        &sock,
                        DaemonRequest::DoNotDisturbToggle,
                        Duration::from_millis(800),
                    )
                    .await
                    .map_err(|e| e.to_string())
                },
                move |res| {
                    if let Some(b) = btn_weak.upgrade() {
                        b.set_sensitive(!ro_done);
                    }
                    match res {
                        Ok(DaemonResponse::Ack { message }) => {
                            if let Some(enabled) = message
                                .strip_prefix("dnd=")
                                .and_then(|v| v.parse::<bool>().ok())
                            {
                                dnd_done.set(enabled);
                                if let Some(b) = btn_weak.upgrade() {
                                    b.set_label(format_dnd_button_label(enabled, loc));
                                    set_pill_active(&b, enabled);
                                }
                                coord_done.toast(if enabled {
                                    tr(loc, "已开启勿扰模式。", "Do Not Disturb enabled.")
                                } else {
                                    tr(loc, "已关闭勿扰模式。", "Do Not Disturb disabled.")
                                });
                            } else {
                                coord_done.toast(tr(
                                    loc,
                                    "已切换勿扰模式。",
                                    "Toggled Do Not Disturb mode.",
                                ));
                            }
                        }
                        Ok(DaemonResponse::Error { message, .. }) => {
                            let base = tr(
                                loc,
                                "切换勿扰模式失败",
                                "Failed toggling Do Not Disturb mode",
                            );
                            let safe = sanitize_rule_display_text(&message, RULE_ERROR_MAX_CHARS);
                            coord_done.toast(&if safe.is_empty() {
                                base.to_string()
                            } else {
                                format!("{base} ({safe})")
                            });
                        }
                        Ok(other) => {
                            let base = tr(
                                loc,
                                "切换勿扰模式收到异常响应",
                                "Unexpected response toggling Do Not Disturb mode",
                            );
                            let safe = sanitize_rule_display_text(
                                &format!("{other:?}"),
                                RULE_ERROR_MAX_CHARS,
                            );
                            coord_done.toast(&if safe.is_empty() {
                                base.to_string()
                            } else {
                                format!("{base} ({safe})")
                            });
                        }
                        Err(err) => {
                            let base = tr(
                                loc,
                                "切换勿扰模式失败，请确认桌面守护进程正在运行",
                                "Failed toggling Do Not Disturb; verify shell daemon is running",
                            );
                            let safe = sanitize_rule_display_text(&err, RULE_ERROR_MAX_CHARS);
                            coord_done.toast(&if safe.is_empty() {
                                base.to_string()
                            } else {
                                format!("{base} ({safe})")
                            });
                        }
                    }
                },
            );
        });
    }
    let btn_clear = make_pill_button(tr(loc, "清空通知历史", "Clear Notifications"), false);
    if runtime.read_only_mode {
        btn_clear.set_sensitive(false);
        btn_clear.set_tooltip_text(Some(ro_tip));
    }
    {
        let rt = runtime.clone();
        let coord_c = coord.clone();
        let hook_c = refresh_history_hook;
        btn_clear.connect_clicked(move |btn| {
            if rt.read_only_mode {
                return;
            }
            let heading = tr(loc, "确认清空全部通知历史？", "Clear all notification history?");
            let body = tr(
                loc,
                "此操作将清空当前通知抽屉以及本地 SQLite 数据库中的所有历史通知，且无法撤销。",
                "This clears all active drawer notifications and deletes all archived rows from local SQLite storage. This cannot be undone.",
            );
            let accept = tr(loc, "清空全部历史", "Clear All History");
            let rt_ok = rt.clone();
            let coord_ok = coord_c.clone();
            let hook_ok = Rc::clone(&hook_c);
            let btn_weak = btn.downgrade();
            confirm_destructive(Some(btn), heading, body, accept, move || {
                if rt_ok.read_only_mode {
                    return;
                }
                if let Some(b) = btn_weak.upgrade() {
                    b.set_sensitive(false);
                }
                let sock = rt_ok.socket_path.clone();
                let hook_done = Rc::clone(&hook_ok);
                let coord_done = coord_ok.clone();
                let btn_done = btn_weak.clone();
                let ro_done = rt_ok.read_only_mode;
                coord_ok.spawn_scoped(
                    &rt_ok,
                    async move {
                        let ipc_res = IpcClient::send_oneshot_with_timeout(
                            &sock,
                            DaemonRequest::NotificationsClear,
                            Duration::from_millis(800),
                        )
                        .await
                        .map_err(|e| e.to_string())
                        .and_then(|resp| match resp {
                            DaemonResponse::Ack { .. } => Ok(()),
                            DaemonResponse::Error { message, .. } => Err(message),
                            other => Err(format!("unexpected response: {other:?}")),
                        });
                        let db_res = tokio::task::spawn_blocking(|| {
                            clear_notification_history_from(&default_state_db_path())
                                .map_err(|e| e.to_string())
                        })
                        .await
                        .map_err(|e| format!("clear task panicked: {e}"))
                        .and_then(|r| r);
                        (ipc_res, db_res)
                    },
                    move |(ipc_res, db_res)| {
                        if let Some(b) = btn_done.upgrade() {
                            b.set_sensitive(!ro_done);
                        }
                        match (ipc_res, db_res) {
                            (Ok(()), Ok(_)) => {
                                coord_done.toast(tr(
                                    loc,
                                    "已清空通知历史记录。",
                                    "Cleared notification history.",
                                ));
                            }
                            (Err(ipc_err), Ok(_)) => {
                                let base = tr(
                                    loc,
                                    "已清空本地通知归档，但通知守护进程同步失败",
                                    "Cleared local archive, but daemon sync failed",
                                );
                                let safe =
                                    sanitize_rule_display_text(&ipc_err, RULE_ERROR_MAX_CHARS);
                                coord_done.toast(&if safe.is_empty() {
                                    base.to_string()
                                } else {
                                    format!("{base} ({safe})")
                                });
                            }
                            (Ok(()), Err(db_err)) => {
                                let base = tr(
                                    loc,
                                    "已清空当前抽屉，但清理本地 SQLite 历史失败",
                                    "Cleared active drawer, but clearing local SQLite history failed",
                                );
                                let safe =
                                    sanitize_rule_display_text(&db_err, RULE_ERROR_MAX_CHARS);
                                coord_done.toast(&if safe.is_empty() {
                                    base.to_string()
                                } else {
                                    format!("{base} ({safe})")
                                });
                            }
                            (Err(ipc_err), Err(db_err)) => {
                                let base = tr(
                                    loc,
                                    "清空通知历史失败",
                                    "Failed clearing notification history",
                                );
                                let safe_ipc =
                                    sanitize_rule_display_text(&ipc_err, RULE_ERROR_MAX_CHARS);
                                let safe_db =
                                    sanitize_rule_display_text(&db_err, RULE_ERROR_MAX_CHARS);
                                coord_done
                                    .toast(&format!("{base} (IPC: {safe_ipc}; DB: {safe_db})"));
                            }
                        }
                        let cb_opt = hook_done.borrow().clone();
                        if let Some(cb) = cb_opt {
                            cb();
                        }
                    },
                );
            });
        });
    }
    rules_hdr.append(&btn_dnd);
    rules_hdr.append(&btn_clear);

    let rules_state: Rc<RefCell<Vec<NotificationRule>>> =
        Rc::new(RefCell::new(initial.notification_rules.clone()));
    let rules_busy = Rc::new(Cell::new(false));

    // Compact inset form for creating new rules.
    let form_box = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    form_box.add_css_class("nd-inset");
    form_box.set_hexpand(true);

    let form_entries_flow = gtk4::FlowBox::builder()
        .selection_mode(gtk4::SelectionMode::None)
        .homogeneous(false)
        .min_children_per_line(1)
        .max_children_per_line(3)
        .column_spacing(8)
        .row_spacing(6)
        .hexpand(true)
        .build();

    let name_entry = gtk4::Entry::builder()
        .placeholder_text(tr(loc, "规则名称（可选）", "Rule name (optional)"))
        .hexpand(true)
        .build();
    name_entry.update_property(&[gtk4::accessible::Property::Label(tr(
        loc,
        "规则名称",
        "Rule name",
    ))]);
    let app_entry = gtk4::Entry::builder()
        .placeholder_text(tr(loc, "应用匹配正则（如：Steam）", "App regex (e.g. Steam)"))
        .hexpand(true)
        .build();
    app_entry.update_property(&[gtk4::accessible::Property::Label(tr(
        loc,
        "应用匹配正则",
        "Application regex",
    ))]);
    let summary_entry = gtk4::Entry::builder()
        .placeholder_text(tr(loc, "标题匹配正则（可选）", "Summary regex (optional)"))
        .hexpand(true)
        .build();
    summary_entry.update_property(&[gtk4::accessible::Property::Label(tr(
        loc,
        "标题匹配正则",
        "Summary regex",
    ))]);

    let form_actions_flow = gtk4::FlowBox::builder()
        .selection_mode(gtk4::SelectionMode::None)
        .homogeneous(false)
        .min_children_per_line(1)
        .max_children_per_line(2)
        .column_spacing(8)
        .row_spacing(6)
        .hexpand(true)
        .build();

    let action_list = gtk4::StringList::new(&action_choices(loc));
    let action_dd = gtk4::DropDown::new(Some(action_list), gtk4::Expression::NONE);
    action_dd.set_selected(0);
    action_dd.update_property(&[gtk4::accessible::Property::Label(tr(
        loc,
        "匹配后执行动作",
        "Rule action",
    ))]);
    set_pointer(&action_dd);

    let btn_add_rule = make_pill_button(tr(loc, "添加规则", "Add Rule"), true);
    if runtime.read_only_mode {
        name_entry.set_sensitive(false);
        app_entry.set_sensitive(false);
        summary_entry.set_sensitive(false);
        action_dd.set_sensitive(false);
        btn_add_rule.set_sensitive(false);
        name_entry.set_tooltip_text(Some(ro_tip));
        app_entry.set_tooltip_text(Some(ro_tip));
        summary_entry.set_tooltip_text(Some(ro_tip));
        action_dd.set_tooltip_text(Some(ro_tip));
        btn_add_rule.set_tooltip_text(Some(ro_tip));
    }

    form_entries_flow.insert(&name_entry, -1);
    form_entries_flow.insert(&app_entry, -1);
    form_entries_flow.insert(&summary_entry, -1);
    set_flow_children_unfocusable(&form_entries_flow);

    form_actions_flow.insert(&action_dd, -1);
    form_actions_flow.insert(&btn_add_rule, -1);
    set_flow_children_unfocusable(&form_actions_flow);

    form_box.append(&form_entries_flow);
    form_box.append(&form_actions_flow);
    rules_body.append(&form_box);

    let default_rules_hint = tr(
        loc,
        "规则按顺序自上而下匹配，首条命中的启用规则立即生效。",
        "Rules evaluate top-to-bottom; the first matching enabled rule takes effect.",
    );
    let rules_status_lbl = gtk4::Label::new(Some(default_rules_hint));
    rules_status_lbl.add_css_class("nd-caption");
    rules_status_lbl.set_halign(gtk4::Align::Start);
    rules_status_lbl.set_xalign(0.0);
    rules_status_lbl.set_wrap(true);
    rules_body.append(&rules_status_lbl);

    let rules_list_box = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    rules_list_box.set_hexpand(true);
    rules_body.append(&rules_list_box);

    let validate_inputs: Rc<dyn Fn()> = {
        let ae_v = app_entry.downgrade();
        let se_v = summary_entry.downgrade();
        let btn_v = btn_add_rule.downgrade();
        let status_v = rules_status_lbl.downgrade();
        let busy_v = Rc::clone(&rules_busy);
        let ro_v = runtime.read_only_mode;
        Rc::new(move || {
            let (Some(ae), Some(se), Some(btn), Some(status)) = (
                ae_v.upgrade(),
                se_v.upgrade(),
                btn_v.upgrade(),
                status_v.upgrade(),
            ) else {
                return;
            };
            let app_txt = ae.text();
            let sum_txt = se.text();
            let app_pat = app_txt.trim();
            let sum_pat = sum_txt.trim();
            let app_res = validate_notification_regex(app_pat);
            let sum_res = validate_notification_regex(sum_pat);

            if app_res.is_ok() {
                ae.remove_css_class("error");
            } else {
                ae.add_css_class("error");
            }
            if sum_res.is_ok() {
                se.remove_css_class("error");
            } else {
                se.add_css_class("error");
            }

            if let Err(err) = app_res.and(sum_res) {
                status.add_css_class("error");
                let base = tr(
                    loc,
                    "正则表达式语法无效，请检查括号、转义符或不支持的扩展语法。",
                    "Invalid regular expression syntax; check brackets, escapes, or unsupported extensions.",
                );
                let safe = sanitize_rule_display_text(&err, RULE_ERROR_MAX_CHARS);
                if safe.is_empty() {
                    status.set_text(base);
                } else {
                    status.set_text(&format!("{base} ({safe})"));
                }
                btn.set_sensitive(false);
            } else {
                status.remove_css_class("error");
                if !busy_v.get() {
                    status.set_text(default_rules_hint);
                }
                btn.set_sensitive(
                    !ro_v && !busy_v.get() && (!app_pat.is_empty() || !sum_pat.is_empty()),
                );
            }
        })
    };


    wire_rules_list_and_add(
        NotifRulesUi {
            rules_card: &rules_card,
            ro_tip,
            rules_state: &rules_state,
            rules_busy: &rules_busy,
            name_entry: &name_entry,
            app_entry: &app_entry,
            summary_entry: &summary_entry,
            action_dd: &action_dd,
            btn_add_rule: &btn_add_rule,
            rules_status_lbl: &rules_status_lbl,
            rules_list_box: &rules_list_box,
            validate_inputs: &validate_inputs,
        },
        runtime,
        coord,
        loc,
    );

    rules_card
}
