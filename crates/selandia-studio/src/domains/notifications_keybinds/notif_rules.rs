//! Domain 9 Sub-Tab 1 (`"notifications"`) — Per-App Notification Regex/Urgency Rules
//! (`"notif-rules"`) & SQLite Notification History + Live Test Dispatcher (`"notif-history"`).
//!
//! - **What this file owns**:
//!   1. Card `"notif-rules"`: Create, toggle, reorder priority, and delete SwayNC-compatible
//!      notification filtering/urgency rules backed by `NotificationRuleEngine` + `StateStore`,
//!      plus quick Do-Not-Disturb and history-clear daemon IPC triggers.
//!   2. Card `"notif-history"`: Async SQLite `notifications` history viewer (`shell.db`) with live
//!      search filter, urgency/read badges, and a one-click live Test Notification dispatcher
//!      (`send_test_desktop_notification` via `D-Bus` with `notify-send` fallback).
//! - **Explicitly does NOT touch**: Niri KDL keybinds or window rules (`keybinds_matrix.rs`,
//!   `window_rules_ui.rs`), `selandia-shell` notification rendering, or blocking DB reads on UI init.
//! - **Fault-isolation & safety boundaries**: Uses `runtime.notif_write_lock` for serialized rule
//!   writes, validates regexes before saving, marks user notification payloads `.nyx-user-content`,
//!   and disables all mutating/D-Bus actions in `read_only_mode`.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use gtk4::prelude::*;
use selandia_design::{
    UiLocale as DesignLocale, contains_cjk, tr, validate_single_language_copy,
};
use selandia_ipc::{DaemonRequest, IpcClient, UiLocale};
use selandia_sys::{
    NotificationRow, NotificationRule, NotificationRuleAction, NotificationRuleEngine, StateStore,
    TestNotificationDeliveryMethod, clear_notification_history_from, default_state_db_path,
    load_recent_notification_history, send_test_desktop_notification,
};

use super::RefreshHistoryHook;
use crate::domains::{
    DomainCoordinator, build_section_card, clear_box_children, configure_ellipsize,
    make_pill_button, set_pointer,
};
use crate::runtime::{StudioInitialData, StudioRuntime};

const HISTORY_FETCH_LIMIT: usize = 50;

fn action_choices(loc: UiLocale) -> [&'static str; 6] {
    [
        tr(loc, "仅收纳至抽屉", "Archive Silently to Drawer"),
        tr(loc, "完全忽略", "Ignore Completely"),
        tr(loc, "覆盖紧急度：低", "Override Urgency: Low"),
        tr(loc, "覆盖紧急度：普通", "Override Urgency: Normal"),
        tr(loc, "覆盖紧急度：紧急", "Override Urgency: Critical"),
        tr(loc, "正常弹窗提醒", "Show Toast Normally"),
    ]
}

fn index_to_rule_action(idx: u32) -> NotificationRuleAction {
    match idx {
        0 => NotificationRuleAction::MuteToDrawer,
        1 => NotificationRuleAction::IgnoreCompletely,
        2 => NotificationRuleAction::OverrideUrgency(0),
        3 => NotificationRuleAction::OverrideUrgency(1),
        4 => NotificationRuleAction::OverrideUrgency(2),
        _ => NotificationRuleAction::ShowNormal,
    }
}

fn rule_action_label(action: NotificationRuleAction, loc: UiLocale) -> &'static str {
    match action {
        NotificationRuleAction::MuteToDrawer => tr(loc, "仅收纳至抽屉", "Archive to Drawer"),
        NotificationRuleAction::IgnoreCompletely => tr(loc, "完全忽略", "Ignore Completely"),
        NotificationRuleAction::OverrideUrgency(0) => tr(loc, "紧急度：低", "Urgency: Low"),
        NotificationRuleAction::OverrideUrgency(1) => tr(loc, "紧急度：普通", "Urgency: Normal"),
        NotificationRuleAction::OverrideUrgency(_) => tr(loc, "紧急度：紧急", "Urgency: Critical"),
        NotificationRuleAction::ShowNormal => tr(loc, "正常弹窗", "Show Toast"),
    }
}

fn urgency_choices(loc: UiLocale) -> [&'static str; 3] {
    [
        tr(loc, "低紧急度", "Low Urgency"),
        tr(loc, "普通紧急度", "Normal Urgency"),
        tr(loc, "高紧急度", "Critical Urgency"),
    ]
}

fn urgency_badge_meta(urgency: u8, loc: UiLocale) -> (&'static str, Option<&'static str>) {
    match urgency {
        0 => (tr(loc, "低", "Low"), None),
        2 => (tr(loc, "紧急", "Critical"), Some("nyx-badge-err")),
        _ => (tr(loc, "普通", "Normal"), Some("nyx-badge-accent")),
    }
}

fn localize_rule_title_and_pattern(
    rule: &NotificationRule,
    idx: usize,
    loc: UiLocale,
) -> (String, String) {
    let raw_name = rule.name.trim();
    let title = match loc {
        UiLocale::ZhCn => {
            if !raw_name.is_empty()
                && validate_single_language_copy(DesignLocale::ZhCn, raw_name).is_ok()
            {
                raw_name.to_string()
            } else {
                format!("通知过滤规则 #{:02}", idx + 1)
            }
        }
        UiLocale::EnUs => {
            if !raw_name.is_empty()
                && !contains_cjk(raw_name)
                && validate_single_language_copy(DesignLocale::EnUs, raw_name).is_ok()
            {
                raw_name.to_string()
            } else {
                format!("Notification Rule #{:02}", idx + 1)
            }
        }
    };

    let mut parts = Vec::new();
    if let Some(ref app_re) = rule.app_name_regex
        && !app_re.trim().is_empty()
    {
        let pat = app_re.trim();
        let candidate = if loc.is_zh() {
            format!("应用：{pat}")
        } else {
            format!("App: {pat}")
        };
        if validate_single_language_copy(loc, &candidate).is_ok() {
            parts.push(candidate);
        } else {
            parts.push(tr(loc, "应用正则匹配", "App regex filter").to_string());
        }
    }
    if let Some(ref sum_re) = rule.summary_regex
        && !sum_re.trim().is_empty()
    {
        let pat = sum_re.trim();
        let candidate = if loc.is_zh() {
            format!("标题：{pat}")
        } else {
            format!("Summary: {pat}")
        };
        if validate_single_language_copy(loc, &candidate).is_ok() {
            parts.push(candidate);
        } else {
            parts.push(tr(loc, "标题正则匹配", "Summary regex filter").to_string());
        }
    }
    if let Some(ref body_re) = rule.body_regex
        && !body_re.trim().is_empty()
    {
        parts.push(tr(loc, "正文正则匹配", "Body regex filter").to_string());
    }

    let summary = if parts.is_empty() {
        tr(loc, "全局通知匹配规则", "Global notification match").to_string()
    } else {
        parts.join(" · ")
    };

    let safe_summary = if validate_single_language_copy(loc, &summary).is_ok() {
        summary
    } else {
        tr(loc, "自定义正则匹配已启用", "Custom regex filter configured").to_string()
    };

    (title, safe_summary)
}

pub(super) fn validate_notification_regex(pattern: &str) -> Result<(), ()> {
    if pattern.is_empty() {
        return Ok(());
    }
    glib::Regex::new(
        pattern,
        glib::RegexCompileFlags::MULTILINE,
        glib::RegexMatchFlags::DEFAULT,
    )
    .map(|_| ())
    .map_err(|_| ())
}

fn persist_notification_rules_with_feedback(
    runtime: &StudioRuntime,
    rules: &[NotificationRule],
    coord: &DomainCoordinator,
    status_lbl: &gtk4::Label,
    success_msg: Option<&'static str>,
    loc: UiLocale,
) {
    if runtime.read_only_mode {
        return;
    }
    let snapshot = rules.to_vec();
    let lock = Arc::clone(&runtime.notif_write_lock);
    let sock = runtime.socket_path.clone();
    let reload_req = runtime.theme_state.borrow().build_reload_theme_request();
    let coord_c = coord.clone();
    let status_c = status_lbl.clone();
    coord.spawn_scoped(
        runtime,
        async move {
            let _guard = lock.lock().await;
            let mut store = StateStore::open_wal(default_state_db_path()).ok();
            let json_path = NotificationRuleEngine::default_json_path();
            let engine = NotificationRuleEngine::new(snapshot);
            if let Err(err) = engine.save(store.as_mut(), Some(&json_path)) {
                tracing::warn!(?err, "failed saving notification rules");
                return Err(());
            }
            let _ = tokio::time::timeout(
                Duration::from_millis(500),
                IpcClient::send_oneshot(&sock, reload_req),
            )
            .await;
            Ok(())
        },
        move |res| match res {
            Ok(()) => {
                status_c.remove_css_class("error");
                if let Some(msg) = success_msg {
                    status_c.set_text(msg);
                    coord_c.toast(msg);
                }
            }
            Err(()) => {
                let err_msg = tr(
                    loc,
                    "保存通知规则失败，请检查本地存储权限。",
                    "Failed saving notification rules to local store.",
                );
                status_c.add_css_class("error");
                status_c.set_text(err_msg);
                coord_c.toast(err_msg);
            }
        },
    );
}

/// Build Card `"notif-rules"` for Sub-Tab 1 (`"notifications"`).
pub(super) fn build_notification_rules_card(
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
    let btn_dnd = make_pill_button(tr(loc, "切换勿扰模式", "Toggle Do Not Disturb"), false);
    if runtime.read_only_mode {
        btn_dnd.set_sensitive(false);
        btn_dnd.set_tooltip_text(Some(ro_tip));
    }
    {
        let rt = runtime.clone();
        let coord_c = coord.clone();
        btn_dnd.connect_clicked(move |_| {
            if rt.read_only_mode {
                return;
            }
            rt.send_daemon_ipc(DaemonRequest::DoNotDisturbToggle);
            coord_c.toast(tr(loc, "已发送勿扰模式切换指令。", "Toggled Do Not Disturb mode."));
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
        btn_clear.connect_clicked(move |_| {
            if rt.read_only_mode {
                return;
            }
            rt.send_daemon_ipc(DaemonRequest::NotificationsClear);
            let hook_done = Rc::clone(&hook_c);
            let coord_done = coord_c.clone();
            coord_c.spawn_scoped(
                &rt,
                async move {
                    let _ = tokio::task::spawn_blocking(|| {
                        clear_notification_history_from(&default_state_db_path())
                    })
                    .await;
                },
                move |()| {
                    coord_done.toast(tr(loc, "已清空通知历史记录。", "Cleared notification history."));
                    let cb_opt = hook_done.borrow().clone();
                    if let Some(cb) = cb_opt {
                        cb();
                    }
                },
            );
        });
    }
    rules_hdr.append(&btn_dnd);
    rules_hdr.append(&btn_clear);

    let rules_state: Rc<RefCell<Vec<NotificationRule>>> =
        Rc::new(RefCell::new(initial.notification_rules.clone()));

    let form_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    form_row.set_hexpand(true);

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

    form_row.append(&name_entry);
    form_row.append(&app_entry);
    form_row.append(&summary_entry);
    form_row.append(&action_dd);
    form_row.append(&btn_add_rule);
    rules_body.append(&form_row);

    let default_rules_hint = tr(
        loc,
        "规则按顺序自上而下匹配，首条命中的启用规则立即生效。",
        "Rules evaluate top-to-bottom; the first matching enabled rule takes effect.",
    );
    let rules_status_lbl = gtk4::Label::new(Some(default_rules_hint));
    rules_status_lbl.add_css_class("nyx-caption");
    rules_status_lbl.set_halign(gtk4::Align::Start);
    rules_body.append(&rules_status_lbl);

    let rules_list_box = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    rules_list_box.set_hexpand(true);
    rules_body.append(&rules_list_box);

    type RebuildRulesFn = Rc<dyn Fn()>;
    let rebuild_slot: Rc<RefCell<Option<RebuildRulesFn>>> = Rc::new(RefCell::new(None));

    let rebuild_rules_fn: RebuildRulesFn = {
        let list_container = rules_list_box;
        let state_ref = Rc::clone(&rules_state);
        let rt_base = runtime.clone();
        let slot_ref = Rc::clone(&rebuild_slot);
        let coord_base = coord.clone();
        let status_base = rules_status_lbl.clone();

        Rc::new(move || {
            clear_box_children(&list_container);
            let snapshot = state_ref.borrow().clone();
            if snapshot.is_empty() {
                let empty_lbl = gtk4::Label::new(Some(tr(
                    loc,
                    "当前暂无自定义通知过滤规则，可在上方输入应用或标题正则快速添加。",
                    "No custom notification rules configured yet. Add an application or summary rule above.",
                )));
                empty_lbl.add_css_class("nyx-caption");
                empty_lbl.set_halign(gtk4::Align::Start);
                list_container.append(&empty_lbl);
                return;
            }

            let total = snapshot.len();
            let ro = rt_base.read_only_mode;
            for (idx, rule) in snapshot.iter().enumerate() {
                let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
                row.add_css_class("nyx-stream-row");
                row.set_hexpand(true);

                let sw = gtk4::Switch::new();
                sw.set_active(rule.enabled);
                sw.set_valign(gtk4::Align::Center);
                sw.update_property(&[gtk4::accessible::Property::Label(tr(
                    loc,
                    "启用通知规则",
                    "Enable notification rule",
                ))]);
                set_pointer(&sw);
                if ro {
                    sw.set_sensitive(false);
                    sw.set_tooltip_text(Some(ro_tip));
                }

                let (disp_title, disp_pattern) = localize_rule_title_and_pattern(rule, idx, loc);

                let text_col = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
                text_col.set_hexpand(true);

                let t_lbl = gtk4::Label::new(Some(&disp_title));
                t_lbl.add_css_class("nyx-nav-title");
                t_lbl.set_halign(gtk4::Align::Start);
                configure_ellipsize(&t_lbl, 40);

                let p_lbl = gtk4::Label::new(Some(&disp_pattern));
                p_lbl.add_css_class("nyx-caption");
                p_lbl.set_halign(gtk4::Align::Start);
                configure_ellipsize(&p_lbl, 56);

                text_col.append(&t_lbl);
                text_col.append(&p_lbl);

                let act_badge = gtk4::Label::new(Some(rule_action_label(rule.action, loc)));
                act_badge.add_css_class("nyx-badge");
                act_badge.add_css_class("nyx-badge-accent");
                act_badge.set_valign(gtk4::Align::Center);

                let up_tip = tr(loc, "上移规则优先级", "Move rule up");
                let up_btn = gtk4::Button::from_icon_name("go-up-symbolic");
                up_btn.add_css_class("nyx-icon-btn");
                up_btn.set_valign(gtk4::Align::Center);
                up_btn.set_tooltip_text(Some(if ro { ro_tip } else { up_tip }));
                up_btn.update_property(&[gtk4::accessible::Property::Label(up_tip)]);
                up_btn.set_sensitive(!ro && idx > 0);
                set_pointer(&up_btn);

                let down_tip = tr(loc, "下移规则优先级", "Move rule down");
                let down_btn = gtk4::Button::from_icon_name("go-down-symbolic");
                down_btn.add_css_class("nyx-icon-btn");
                down_btn.set_valign(gtk4::Align::Center);
                down_btn.set_tooltip_text(Some(if ro { ro_tip } else { down_tip }));
                down_btn.update_property(&[gtk4::accessible::Property::Label(down_tip)]);
                down_btn.set_sensitive(!ro && idx + 1 < total);
                set_pointer(&down_btn);

                let del_btn = gtk4::Button::with_label(tr(loc, "删除", "Delete"));
                del_btn.add_css_class("nyx-action-danger");
                del_btn.set_valign(gtk4::Align::Center);
                del_btn.update_property(&[gtk4::accessible::Property::Label(tr(
                    loc,
                    "删除通知规则",
                    "Delete notification rule",
                ))]);
                set_pointer(&del_btn);
                if ro {
                    del_btn.set_sensitive(false);
                    del_btn.set_tooltip_text(Some(ro_tip));
                }

                let rule_id_toggle = rule.id.clone();
                let st_toggle = Rc::clone(&state_ref);
                let rt_toggle = rt_base.clone();
                let coord_toggle = coord_base.clone();
                let status_toggle = status_base.clone();
                sw.connect_state_set(move |_, enabled| {
                    if rt_toggle.read_only_mode {
                        return glib::Propagation::Stop;
                    }
                    {
                        let mut list = st_toggle.borrow_mut();
                        if let Some(target) = list.iter_mut().find(|r| r.id == rule_id_toggle) {
                            target.enabled = enabled;
                        }
                    }
                    let current = st_toggle.borrow();
                    persist_notification_rules_with_feedback(
                        &rt_toggle,
                        &current,
                        &coord_toggle,
                        &status_toggle,
                        None,
                        loc,
                    );
                    glib::Propagation::Proceed
                });

                let rule_id_up = rule.id.clone();
                let st_up = Rc::clone(&state_ref);
                let rt_up = rt_base.clone();
                let slot_up = Rc::clone(&slot_ref);
                let coord_up = coord_base.clone();
                let status_up = status_base.clone();
                up_btn.connect_clicked(move |_| {
                    if rt_up.read_only_mode {
                        return;
                    }
                    let moved = {
                        let mut list = st_up.borrow_mut();
                        if let Some(pos) = list.iter().position(|r| r.id == rule_id_up)
                            && pos > 0
                        {
                            list.swap(pos, pos - 1);
                            true
                        } else {
                            false
                        }
                    };
                    if moved {
                        {
                            let current = st_up.borrow();
                            persist_notification_rules_with_feedback(
                                &rt_up,
                                &current,
                                &coord_up,
                                &status_up,
                                Some(tr(
                                    loc,
                                    "已上移通知规则优先级。",
                                    "Moved notification rule higher in priority.",
                                )),
                                loc,
                            );
                        }
                        if let Some(ref cb) = *slot_up.borrow() {
                            cb();
                        }
                    }
                });

                let rule_id_down = rule.id.clone();
                let st_down = Rc::clone(&state_ref);
                let rt_down = rt_base.clone();
                let slot_down = Rc::clone(&slot_ref);
                let coord_down = coord_base.clone();
                let status_down = status_base.clone();
                down_btn.connect_clicked(move |_| {
                    if rt_down.read_only_mode {
                        return;
                    }
                    let moved = {
                        let mut list = st_down.borrow_mut();
                        if let Some(pos) = list.iter().position(|r| r.id == rule_id_down)
                            && pos + 1 < list.len()
                        {
                            list.swap(pos, pos + 1);
                            true
                        } else {
                            false
                        }
                    };
                    if moved {
                        {
                            let current = st_down.borrow();
                            persist_notification_rules_with_feedback(
                                &rt_down,
                                &current,
                                &coord_down,
                                &status_down,
                                Some(tr(
                                    loc,
                                    "已下移通知规则优先级。",
                                    "Moved notification rule lower in priority.",
                                )),
                                loc,
                            );
                        }
                        if let Some(ref cb) = *slot_down.borrow() {
                            cb();
                        }
                    }
                });

                let rule_id_del = rule.id.clone();
                let st_del = Rc::clone(&state_ref);
                let rt_del = rt_base.clone();
                let slot_del = Rc::clone(&slot_ref);
                let coord_del = coord_base.clone();
                let status_del = status_base.clone();
                del_btn.connect_clicked(move |_| {
                    if rt_del.read_only_mode {
                        return;
                    }
                    {
                        let mut list = st_del.borrow_mut();
                        list.retain(|r| r.id != rule_id_del);
                    }
                    {
                        let current = st_del.borrow();
                        persist_notification_rules_with_feedback(
                            &rt_del,
                            &current,
                            &coord_del,
                            &status_del,
                            Some(tr(
                                loc,
                                "已删除通知过滤规则。",
                                "Deleted notification rule.",
                            )),
                            loc,
                        );
                    }
                    if let Some(ref cb) = *slot_del.borrow() {
                        cb();
                    }
                });

                row.append(&sw);
                row.append(&text_col);
                row.append(&act_badge);
                row.append(&up_btn);
                row.append(&down_btn);
                row.append(&del_btn);
                list_container.append(&row);
            }
        })
    };
    *rebuild_slot.borrow_mut() = Some(Rc::clone(&rebuild_rules_fn));
    rebuild_rules_fn();

    {
        let ae_v = app_entry.clone();
        let se_v = summary_entry.clone();
        let btn_v = btn_add_rule.clone();
        let status_v = rules_status_lbl.clone();
        let ro_v = runtime.read_only_mode;
        let validate_inputs: Rc<dyn Fn()> = Rc::new(move || {
            let app_txt = ae_v.text();
            let sum_txt = se_v.text();
            let app_pat = app_txt.trim();
            let sum_pat = sum_txt.trim();
            let app_ok = validate_notification_regex(app_pat).is_ok();
            let sum_ok = validate_notification_regex(sum_pat).is_ok();

            if app_ok {
                ae_v.remove_css_class("error");
            } else {
                ae_v.add_css_class("error");
            }
            if sum_ok {
                se_v.remove_css_class("error");
            } else {
                se_v.add_css_class("error");
            }

            if !app_ok || !sum_ok {
                status_v.add_css_class("error");
                status_v.set_text(tr(
                    loc,
                    "正则表达式语法无效，请检查括号与转义符后重试。",
                    "Invalid regular expression syntax; check brackets and escapes.",
                ));
                btn_v.set_sensitive(false);
            } else {
                status_v.remove_css_class("error");
                status_v.set_text(default_rules_hint);
                btn_v.set_sensitive(!ro_v && (!app_pat.is_empty() || !sum_pat.is_empty()));
            }
        });
        validate_inputs();
        {
            let v = Rc::clone(&validate_inputs);
            app_entry.connect_changed(move |_| v());
        }
        {
            let v = Rc::clone(&validate_inputs);
            summary_entry.connect_changed(move |_| v());
        }
    }

    for entry in [&name_entry, &app_entry, &summary_entry] {
        let btn_act = btn_add_rule.clone();
        entry.connect_activate(move |_| {
            if btn_act.is_sensitive() {
                btn_act.emit_clicked();
            }
        });
    }

    {
        let st_add = Rc::clone(&rules_state);
        let rt_add = runtime.clone();
        let rebuild_c = Rc::clone(&rebuild_rules_fn);
        let ne = name_entry;
        let ae = app_entry;
        let se = summary_entry;
        let dd = action_dd;
        let status_c = rules_status_lbl;
        let coord_add = coord.clone();

        btn_add_rule.connect_clicked(move |_| {
            if rt_add.read_only_mode {
                return;
            }
            let app_pat = ae.text().trim().to_string();
            let sum_pat = se.text().trim().to_string();
            if app_pat.is_empty() && sum_pat.is_empty() {
                status_c.add_css_class("error");
                status_c.set_text(tr(
                    loc,
                    "请至少填写应用匹配正则或标题匹配正则中的一项。",
                    "Please enter at least an application regex or summary regex.",
                ));
                return;
            }
            if validate_notification_regex(&app_pat).is_err()
                || validate_notification_regex(&sum_pat).is_err()
            {
                status_c.add_css_class("error");
                status_c.set_text(tr(
                    loc,
                    "正则表达式语法无效，请检查括号与转义符后重试。",
                    "Invalid regular expression syntax; check brackets and escapes.",
                ));
                return;
            }
            let ts = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(0, |d| d.as_millis());
            let raw_title = ne.text().trim().to_string();
            let next_idx = st_add.borrow().len() + 1;
            let rule_name = if !raw_title.is_empty() {
                raw_title
            } else if loc.is_zh() {
                format!("通知过滤规则 #{next_idx:02}")
            } else {
                format!("Notification Rule #{next_idx:02}")
            };

            let new_rule = NotificationRule {
                id: format!("rule-{ts}"),
                name: rule_name,
                enabled: true,
                app_name_regex: (!app_pat.is_empty()).then_some(app_pat),
                summary_regex: (!sum_pat.is_empty()).then_some(sum_pat),
                body_regex: None,
                category_regex: None,
                desktop_entry_regex: None,
                urgency_regex: None,
                action: index_to_rule_action(dd.selected()),
            };

            {
                let mut list = st_add.borrow_mut();
                list.push(new_rule);
                persist_notification_rules_with_feedback(
                    &rt_add,
                    &list,
                    &coord_add,
                    &status_c,
                    Some(tr(
                        loc,
                        "已保存新通知过滤规则并写入本地数据库。",
                        "Saved notification rule to persistent store.",
                    )),
                    loc,
                );
            }
            ne.set_text("");
            ae.set_text("");
            se.set_text("");
            rebuild_c();
        });
    }

    rules_card
}

fn format_history_count_badge(count: usize, loc: UiLocale) -> String {
    if loc.is_zh() {
        format!("{count} 条记录")
    } else {
        format!("{count} Entries")
    }
}

fn format_timestamp_badge(ts_ms: i64) -> String {
    let secs = ts_ms / 1000;
    glib::DateTime::from_unix_local(secs)
        .ok()
        .and_then(|dt| dt.format("%m-%d %H:%M:%S").ok())
        .map(|g| g.to_string())
        .unwrap_or_default()
}

/// Build Card `"notif-history"` (Recent SQLite Notification History & Live Test Notification
/// Trigger) for Sub-Tab 1 (`"notifications"`).
pub(super) fn build_notification_history_and_test_card(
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
    count_badge.add_css_class("nyx-badge");
    count_badge.add_css_class("nyx-tabular");
    hdr.append(&count_badge);

    let btn_refresh = make_pill_button(tr(loc, "刷新历史", "Refresh History"), false);
    hdr.append(&btn_refresh);

    // Live Test Notification Subcard
    let test_box = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
    test_box.add_css_class("nyx-subcard");

    let test_hdr = gtk4::Label::new(Some(tr(
        loc,
        "发送测试桌面通知（实时检验规则与紧急度覆盖）",
        "Send Test Desktop Notification (Verify Filter & Urgency Rules Live)",
    )));
    test_hdr.add_css_class("nyx-nav-title");
    test_hdr.set_halign(gtk4::Align::Start);
    test_box.append(&test_hdr);

    let test_form = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    test_form.set_hexpand(true);

    let test_app_entry = gtk4::Entry::builder()
        .text("Selandia Studio")
        .placeholder_text(tr(loc, "应用名称（如：Steam）", "App name (e.g. Steam)"))
        .width_chars(16)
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

    test_form.append(&test_app_entry);
    test_form.append(&test_sum_entry);
    test_form.append(&test_body_entry);
    test_form.append(&test_urg_dd);
    test_form.append(&btn_send_test);
    test_box.append(&test_form);

    let test_status_lbl = gtk4::Label::new(Some(tr(
        loc,
        "优先通过会话 D-Bus 发送，未检测到 D-Bus 服务时自动回退至系统通知接口。",
        "Dispatches over session D-Bus first, falling back gracefully to notify-send.",
    )));
    test_status_lbl.add_css_class("nyx-caption");
    test_status_lbl.set_halign(gtk4::Align::Start);
    test_box.append(&test_status_lbl);

    body.append(&test_box);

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

    let render_history_fn: Rc<dyn Fn()> = {
        let state_ref = Rc::clone(&history_rows_state);
        let list_w = hist_list_box;
        let search_w = hist_search.clone();
        let badge_w = count_badge;

        Rc::new(move || {
            clear_box_children(&list_w);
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

            badge_w.set_text(&format_history_count_badge(filtered.len(), loc));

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
                empty.add_css_class("nyx-caption");
                empty.set_halign(gtk4::Align::Start);
                list_w.append(&empty);
                return;
            }

            for item in filtered.into_iter().take(HISTORY_FETCH_LIMIT) {
                let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
                row.add_css_class("nyx-stream-row");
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
                app_lbl.add_css_class("nyx-caption");
                if !item.app_name.trim().is_empty() {
                    app_lbl.add_css_class("nyx-user-content");
                }
                app_lbl.set_halign(gtk4::Align::Start);

                let sum_txt = if item.summary.trim().is_empty() {
                    tr(loc, "（无标题通知）", "(Untitled Notification)")
                } else {
                    item.summary.trim()
                };
                let sum_lbl = gtk4::Label::new(Some(sum_txt));
                sum_lbl.add_css_class("nyx-nav-title");
                if !item.summary.trim().is_empty() {
                    sum_lbl.add_css_class("nyx-user-content");
                }
                sum_lbl.set_halign(gtk4::Align::Start);
                configure_ellipsize(&sum_lbl, 44);

                top_line.append(&app_lbl);
                top_line.append(&sum_lbl);
                text_col.append(&top_line);

                if !item.body.trim().is_empty() {
                    let body_lbl = gtk4::Label::new(Some(item.body.trim()));
                    body_lbl.add_css_class("nyx-caption");
                    body_lbl.add_css_class("nyx-user-content");
                    body_lbl.set_halign(gtk4::Align::Start);
                    configure_ellipsize(&body_lbl, 68);
                    text_col.append(&body_lbl);
                }

                row.append(&text_col);

                let (urg_txt, urg_cls) = urgency_badge_meta(item.urgency, loc);
                let urg_badge = gtk4::Label::new(Some(urg_txt));
                urg_badge.add_css_class("nyx-badge");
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
                read_badge.add_css_class("nyx-badge");
                if !item.read {
                    read_badge.add_css_class("nyx-badge-ok");
                }
                read_badge.set_valign(gtk4::Align::Center);
                row.append(&read_badge);

                let ts_str = format_timestamp_badge(item.timestamp_ms);
                if !ts_str.is_empty() {
                    let ts_lbl = gtk4::Label::new(Some(&ts_str));
                    ts_lbl.add_css_class("nyx-caption");
                    ts_lbl.add_css_class("nyx-tabular");
                    ts_lbl.set_valign(gtk4::Align::Center);
                    row.append(&ts_lbl);
                }

                list_w.append(&row);
            }
        })
    };

    let reload_history_fn: Rc<dyn Fn()> = {
        let rt_h = runtime.clone();
        let coord_h = coord.clone();
        let state_h = Rc::clone(&history_rows_state);
        let render_h = Rc::clone(&render_history_fn);

        Rc::new(move || {
            let state_done = Rc::clone(&state_h);
            let render_done = Rc::clone(&render_h);
            coord_h.spawn_scoped(
                &rt_h,
                async move {
                    tokio::task::spawn_blocking(|| {
                        load_recent_notification_history(HISTORY_FETCH_LIMIT)
                    })
                    .await
                    .unwrap_or_default()
                },
                move |rows| {
                    *state_done.borrow_mut() = rows;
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
                            glib::timeout_add_local_once(Duration::from_millis(350), move || {
                                rf();
                            });
                        }
                        Err(_) => {
                            status_done.add_css_class("error");
                            let msg = tr(
                                loc,
                                "发送测试通知失败：未检测到可用的桌面通知服务。",
                                "Failed sending test notification: no notification daemon available.",
                            );
                            status_done.set_text(msg);
                            coord_done.toast(msg);
                        }
                    }
                },
            );
        });
    }

    (card, reload_history_fn)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn notification_regex_validation_rejects_malformed_patterns() {
        assert!(validate_notification_regex("").is_ok());
        assert!(validate_notification_regex("^Steam$").is_ok());
        assert!(validate_notification_regex("(foo|bar).*baz").is_ok());
        assert!(validate_notification_regex("[unclosed").is_err());
        assert!(validate_notification_regex("(unclosed").is_err());
        assert!(validate_notification_regex("(foo|bar)+").is_ok());
    }

    #[test]
    fn notification_rule_matching_works_with_history_and_copy_stays_single_language() {
        let dir = std::env::temp_dir().join(format!(
            "selandia-notif-domain-test-{}",
            std::process::id()
        ));
        let _ = std::fs::create_dir_all(&dir);
        let rules_path = dir.join("rules.json");
        let _ = std::fs::remove_file(&rules_path);
        assert!(
            selandia_sys::NotificationRuleEngine::load(None, Some(&rules_path))
                .rules()
                .is_empty()
        );

        let rule = NotificationRule {
            id: "steam-silent".into(),
            name: "steam-silent".into(),
            enabled: true,
            app_name_regex: Some("^Steam$".into()),
            summary_regex: Some("Friend.*online".into()),
            body_regex: None,
            category_regex: None,
            desktop_entry_regex: None,
            urgency_regex: None,
            action: NotificationRuleAction::MuteToDrawer,
        };
        let engine = NotificationRuleEngine::new(vec![rule]);
        engine
            .save(None, Some(&rules_path))
            .expect("save rule json");
        let reloaded = NotificationRuleEngine::load(None, Some(&rules_path));
        assert_eq!(reloaded.rules().len(), 1);
        let hit = reloaded.evaluate(&selandia_sys::NotificationEvalInput {
            app_name: "Steam",
            summary: "Friend Nyx is now online",
            body: "",
            category: "",
            desktop_entry: "",
            urgency: 1,
        });
        assert!(!hit.show_popup && hit.archive_to_drawer);
        assert_eq!(hit.matched_rule_id.as_deref(), Some("steam-silent"));

        for loc in UiLocale::ALL {
            for s in action_choices(loc) {
                assert_eq!(validate_single_language_copy(loc, s), Ok(()));
            }
            for s in urgency_choices(loc) {
                assert_eq!(validate_single_language_copy(loc, s), Ok(()));
            }
            for urg in [0_u8, 1, 2] {
                let (u_lbl, _) = urgency_badge_meta(urg, loc);
                assert_eq!(validate_single_language_copy(loc, u_lbl), Ok(()));
            }
            assert_eq!(
                validate_single_language_copy(loc, &format_history_count_badge(7, loc)),
                Ok(())
            );
            for s in [
                tr(loc, "最近通知历史与测试触发器", "Recent Notification History & Rule Tester"),
                tr(
                    loc,
                    "从本地 SQLite 数据库读取最近通知历史，并可即时发送测试桌面通知以验证上方规则匹配效果。",
                    "Browse recent desktop notifications from local SQLite storage and send a live test notification to verify your filter rules.",
                ),
                tr(loc, "发送测试通知", "Send Test Notification"),
                tr(loc, "刷新历史", "Refresh History"),
                tr(loc, "通知规则实时测试", "Notification Rule Live Test"),
                tr(
                    loc,
                    "用于验证应用通知过滤规则、静默收纳或紧急度覆盖是否即时生效。",
                    "Sent from Studio to verify notification filtering and urgency rules live.",
                ),
                tr(
                    loc,
                    "优先通过会话 D-Bus 发送，未检测到 D-Bus 服务时自动回退至系统通知接口。",
                    "Dispatches over session D-Bus first, falling back gracefully to notify-send.",
                ),
                tr(
                    loc,
                    "已通过会话 D-Bus 发送测试通知，可对照通知抽屉与下方历史确认规则效果。",
                    "Sent test notification via session D-Bus; check the drawer and history below.",
                ),
                tr(
                    loc,
                    "已通过系统通知接口发送测试通知，可对照下方历史确认规则效果。",
                    "Sent test notification via notify-send fallback; check history below.",
                ),
                tr(
                    loc,
                    "发送测试通知失败：未检测到可用的桌面通知服务。",
                    "Failed sending test notification: no notification daemon available.",
                ),
            ] {
                assert_eq!(
                    validate_single_language_copy(loc, s),
                    Ok(()),
                    "copy violation ({loc}): {s:?}"
                );
            }
        }

        let _ = std::fs::remove_dir_all(&dir);
    }
}
