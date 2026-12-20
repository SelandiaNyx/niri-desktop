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
//!   `window_rules_ui.rs`), `niridesk-shell` notification rendering, or blocking DB reads on UI init.
//! - **Fault-isolation & safety boundaries**: Uses `runtime.notif_write_lock` for serialized rule
//!   writes, validates regexes before saving, marks user notification payloads `.nd-user-content`,
//!   and disables all mutating/D-Bus actions in `read_only_mode`.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::{DaemonRequest, DaemonResponse, IpcClient, UiLocale};
use niridesk_sys::{
    NotificationRow, NotificationRule, NotificationRuleAction, NotificationRuleEngine, StateStore,
    TestNotificationDeliveryMethod, clear_notification_history_from, default_state_db_path,
    load_recent_notification_history_from, send_test_desktop_notification,
    validate_notification_regex as sys_validate_notification_regex,
};

use super::{RefreshHistoryHook, set_flow_children_unfocusable};
use crate::domains::{
    BadgeKind, DomainCoordinator, build_disclosure, build_list, build_section_card,
    clear_box_children, configure_ellipsize, confirm_destructive, make_pill_button,
    set_badge_state, set_pill_active, set_pointer,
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
        2 => (tr(loc, "紧急", "Critical"), Some("nd-badge-err")),
        _ => (tr(loc, "普通", "Normal"), Some("nd-badge-accent")),
    }
}

fn format_dnd_button_label(enabled: bool, loc: UiLocale) -> &'static str {
    if enabled {
        tr(loc, "勿扰模式：开启", "DND: On")
    } else {
        tr(loc, "勿扰模式：关闭", "DND: Off")
    }
}

/// Preserve user-entered rule names and regexes verbatim and flag them for `.nd-user-content`
/// so strict single-language copy audits never force English rule titles into generic fallbacks.
fn localize_rule_title_and_pattern(
    rule: &NotificationRule,
    idx: usize,
    loc: UiLocale,
) -> (String, bool, String, bool) {
    let raw_name = rule.name.trim();
    let (title, title_is_user) = if !raw_name.is_empty() {
        (raw_name.to_string(), true)
    } else if loc.is_zh() {
        (format!("通知过滤规则 #{:02}", idx + 1), false)
    } else {
        (format!("Notification Rule #{:02}", idx + 1), false)
    };

    let mut parts = Vec::new();
    if let Some(ref app_re) = rule.app_name_regex
        && !app_re.trim().is_empty()
    {
        let pat = app_re.trim();
        parts.push(if loc.is_zh() {
            format!("应用：{pat}")
        } else {
            format!("App: {pat}")
        });
    }
    if let Some(ref sum_re) = rule.summary_regex
        && !sum_re.trim().is_empty()
    {
        let pat = sum_re.trim();
        parts.push(if loc.is_zh() {
            format!("标题：{pat}")
        } else {
            format!("Summary: {pat}")
        });
    }
    if let Some(ref body_re) = rule.body_regex
        && !body_re.trim().is_empty()
    {
        let pat = body_re.trim();
        parts.push(if loc.is_zh() {
            format!("正文：{pat}")
        } else {
            format!("Body: {pat}")
        });
    }

    if parts.is_empty() {
        (
            title,
            title_is_user,
            tr(loc, "全局通知匹配规则", "Global notification match").to_string(),
            false,
        )
    } else {
        (title, title_is_user, parts.join(" · "), true)
    }
}

/// Detect unescaped PCRE2 numeric backreferences (`\1`..`\9`) outside character classes.
/// `niridesk_sys::NotificationRuleEngine`'s custom AST parser currently treats unknown escapes as
/// literals, so rejecting `\1`..`\9` in Studio prevents silent mismatches against user intent.
fn has_unescaped_backreference(pattern: &str) -> bool {
    let mut chars = pattern.chars().peekable();
    let mut in_char_class = false;
    let mut char_class_first = false;
    while let Some(ch) = chars.next() {
        if ch == '\\' {
            if let Some(&next) = chars.peek() {
                let _ = chars.next();
                if !in_char_class && matches!(next, '1'..='9') {
                    return true;
                }
            }
            char_class_first = false;
            continue;
        }
        if in_char_class {
            if char_class_first && ch == '^' {
                continue;
            }
            if ch == ']' && !char_class_first {
                in_char_class = false;
            }
            char_class_first = false;
        } else if ch == '[' {
            in_char_class = true;
            char_class_first = true;
        }
    }
    false
}

/// Validate a notification rule pattern using Wave 3A's `niridesk_sys::validate_notification_regex`
/// AST compiler plus an explicit backreference guard so UI validation matches runtime semantics.
pub(super) fn validate_notification_regex(pattern: &str) -> Result<(), String> {
    if pattern.is_empty() {
        return Ok(());
    }
    sys_validate_notification_regex(pattern)?;
    if has_unescaped_backreference(pattern) {
        return Err("unsupported backreference escape".to_string());
    }
    Ok(())
}

/// Persist `rules` off the async worker via `spawn_blocking`, reload the shell daemon, and invoke
/// `on_done(persisted)` FIRST (`true` = saved to SQLite+JSON so commit candidate; `false` = failed
/// so roll back), then write the final status label and toast so input-clearing / validation hooks
/// invoked by `on_done` can never overwrite save or error feedback.
fn persist_notification_rules_with_feedback(
    runtime: &StudioRuntime,
    rules: Vec<NotificationRule>,
    coord: &DomainCoordinator,
    status_lbl: &gtk4::Label,
    success_msg: Option<&'static str>,
    loc: UiLocale,
    on_done: impl FnOnce(bool) + 'static,
) {
    if runtime.read_only_mode {
        on_done(false);
        return;
    }
    let lock = Arc::clone(&runtime.notif_write_lock);
    let sock = runtime.socket_path.clone();
    let coord_c = coord.clone();
    let status_weak = status_lbl.downgrade();
    coord.spawn_scoped(
        runtime,
        async move {
            let _guard = lock.lock().await;
            tokio::task::spawn_blocking(move || -> Result<(), String> {
                let mut store = StateStore::open_wal(default_state_db_path())
                    .map_err(|e| format!("sqlite open failed: {e}"))?;
                let json_path = NotificationRuleEngine::default_json_path();
                let engine = NotificationRuleEngine::new(rules);
                engine
                    .save(Some(&mut store), Some(&json_path))
                    .map_err(|e| e.to_string())
            })
            .await
            .map_err(|e| format!("save task panicked: {e}"))??;

            let reload_warn = match IpcClient::send_oneshot_with_timeout(
                &sock,
                DaemonRequest::ReloadNotificationRules,
                Duration::from_millis(500),
            )
            .await
            {
                Ok(DaemonResponse::Ack { .. }) => None,
                Ok(DaemonResponse::Error { message, .. }) => Some(message),
                Ok(other) => Some(format!("unexpected response: {other:?}")),
                Err(err) => Some(err.to_string()),
            };
            Ok::<Option<String>, String>(reload_warn)
        },
        move |res| {
            on_done(res.is_ok());
            match &res {
                Ok(None) => {
                    if let Some(status_c) = status_weak.upgrade() {
                        status_c.remove_css_class("error");
                        if let Some(msg) = success_msg {
                            status_c.set_text(msg);
                        }
                    }
                    if let Some(msg) = success_msg {
                        coord_c.toast(msg);
                    }
                }
                Ok(Some(warn)) => {
                    let base = tr(
                        loc,
                        "规则已保存，但通知服务热重载失败",
                        "Rules saved, but notification daemon reload failed",
                    );
                    let msg = format!("{base} ({warn})");
                    if let Some(status_c) = status_weak.upgrade() {
                        status_c.add_css_class("error");
                        status_c.set_text(&msg);
                    }
                    coord_c.toast(&msg);
                }
                Err(err) => {
                    let base = tr(
                        loc,
                        "保存通知规则失败，已回滚未保存的更改",
                        "Failed saving notification rules; unsaved change reverted",
                    );
                    let msg = format!("{base} ({err})");
                    if let Some(status_c) = status_weak.upgrade() {
                        status_c.add_css_class("error");
                        status_c.set_text(&msg);
                    }
                    coord_c.toast(&msg);
                }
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
                            coord_done.toast(&format!("{base} ({message})"));
                        }
                        Ok(other) => {
                            let base = tr(
                                loc,
                                "切换勿扰模式收到异常响应",
                                "Unexpected response toggling Do Not Disturb mode",
                            );
                            coord_done.toast(&format!("{base} ({other:?})"));
                        }
                        Err(err) => {
                            let base = tr(
                                loc,
                                "切换勿扰模式失败，请确认桌面守护进程正在运行",
                                "Failed toggling Do Not Disturb; verify shell daemon is running",
                            );
                            coord_done.toast(&format!("{base} ({err})"));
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
                                coord_done.toast(&format!("{base} ({ipc_err})"));
                            }
                            (Ok(()), Err(db_err)) => {
                                let base = tr(
                                    loc,
                                    "已清空当前抽屉，但清理本地 SQLite 历史失败",
                                    "Cleared active drawer, but clearing local SQLite history failed",
                                );
                                coord_done.toast(&format!("{base} ({db_err})"));
                            }
                            (Err(ipc_err), Err(db_err)) => {
                                let base = tr(
                                    loc,
                                    "清空通知历史失败",
                                    "Failed clearing notification history",
                                );
                                coord_done.toast(&format!("{base} (IPC: {ipc_err}; DB: {db_err})"));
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
                status.set_text(&format!("{base} ({err})"));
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

    type RebuildRulesFn = Rc<dyn Fn()>;
    let rebuild_slot: Rc<RefCell<Option<RebuildRulesFn>>> = Rc::new(RefCell::new(None));
    let rebuild_slot_weak = Rc::downgrade(&rebuild_slot);

    let rebuild_rules_fn: RebuildRulesFn = {
        let list_weak = rules_list_box.downgrade();
        let state_ref = Rc::clone(&rules_state);
        let busy_ref = Rc::clone(&rules_busy);
        let rt_base = runtime.clone();
        let slot_weak = rebuild_slot_weak.clone();
        let coord_base = coord.clone();
        let status_weak = rules_status_lbl.downgrade();
        let validate_weak = Rc::downgrade(&validate_inputs);

        Rc::new(move || {
            let Some(list_container) = list_weak.upgrade() else {
                return;
            };
            clear_box_children(&list_container);
            let snapshot = state_ref.borrow().clone();
            if snapshot.is_empty() {
                let empty_lbl = gtk4::Label::new(Some(tr(
                    loc,
                    "当前暂无自定义通知过滤规则，可在上方输入应用或标题正则快速添加。",
                    "No custom notification rules configured yet. Add an application or summary rule above.",
                )));
                empty_lbl.add_css_class("nd-caption");
                empty_lbl.set_halign(gtk4::Align::Start);
                empty_lbl.set_wrap(true);
                list_container.append(&empty_lbl);
                return;
            }

            let total = snapshot.len();
            let ro = rt_base.read_only_mode;
            let is_busy = busy_ref.get();
            let rules_list = build_list();
            for (idx, rule) in snapshot.iter().enumerate() {
                let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
                row.add_css_class("nd-row");
                row.add_css_class("compact");
                row.set_hexpand(true);

                let (disp_title, title_is_user, disp_pattern, pat_is_user) =
                    localize_rule_title_and_pattern(rule, idx, loc);

                let sw = gtk4::Switch::new();
                sw.set_active(rule.enabled);
                sw.set_valign(gtk4::Align::Center);
                let sw_a11y = if loc.is_zh() {
                    format!("启用通知规则 {disp_title}")
                } else {
                    format!("Enable notification rule {disp_title}")
                };
                sw.update_property(&[gtk4::accessible::Property::Label(&sw_a11y)]);
                set_pointer(&sw);
                if ro || is_busy {
                    sw.set_sensitive(false);
                    if ro {
                        sw.set_tooltip_text(Some(ro_tip));
                    }
                }

                let text_col = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
                text_col.set_hexpand(true);

                let t_lbl = gtk4::Label::new(Some(&disp_title));
                t_lbl.add_css_class("nd-row-title");
                if title_is_user {
                    t_lbl.add_css_class("nd-user-content");
                }
                t_lbl.set_halign(gtk4::Align::Start);
                configure_ellipsize(&t_lbl, 40);

                let p_lbl = gtk4::Label::new(Some(&disp_pattern));
                p_lbl.add_css_class("nd-caption");
                if pat_is_user {
                    p_lbl.add_css_class("nd-user-content");
                }
                p_lbl.set_halign(gtk4::Align::Start);
                configure_ellipsize(&p_lbl, 56);

                text_col.append(&t_lbl);
                text_col.append(&p_lbl);

                let act_badge = gtk4::Label::new(Some(rule_action_label(rule.action, loc)));
                act_badge.add_css_class("nd-badge");
                act_badge.add_css_class("nd-badge-accent");
                act_badge.set_valign(gtk4::Align::Center);

                let up_tip = tr(loc, "上移规则优先级", "Move rule up");
                let up_btn = gtk4::Button::from_icon_name("go-up-symbolic");
                up_btn.add_css_class("nd-icon-btn");
                up_btn.set_valign(gtk4::Align::Center);
                up_btn.set_tooltip_text(Some(if ro { ro_tip } else { up_tip }));
                let up_a11y = if loc.is_zh() {
                    format!("上移通知规则 {disp_title}")
                } else {
                    format!("Move notification rule {disp_title} up")
                };
                up_btn.update_property(&[gtk4::accessible::Property::Label(&up_a11y)]);
                up_btn.set_sensitive(!ro && !is_busy && idx > 0);
                set_pointer(&up_btn);

                let down_tip = tr(loc, "下移规则优先级", "Move rule down");
                let down_btn = gtk4::Button::from_icon_name("go-down-symbolic");
                down_btn.add_css_class("nd-icon-btn");
                down_btn.set_valign(gtk4::Align::Center);
                down_btn.set_tooltip_text(Some(if ro { ro_tip } else { down_tip }));
                let down_a11y = if loc.is_zh() {
                    format!("下移通知规则 {disp_title}")
                } else {
                    format!("Move notification rule {disp_title} down")
                };
                down_btn.update_property(&[gtk4::accessible::Property::Label(&down_a11y)]);
                down_btn.set_sensitive(!ro && !is_busy && idx + 1 < total);
                set_pointer(&down_btn);

                let del_btn = gtk4::Button::with_label(tr(loc, "删除", "Delete"));
                del_btn.add_css_class("nd-action-danger");
                del_btn.set_valign(gtk4::Align::Center);
                let del_a11y = if loc.is_zh() {
                    format!("删除通知规则 {disp_title}")
                } else {
                    format!("Delete notification rule {disp_title}")
                };
                del_btn.update_property(&[gtk4::accessible::Property::Label(&del_a11y)]);
                set_pointer(&del_btn);
                if ro || is_busy {
                    del_btn.set_sensitive(false);
                    if ro {
                        del_btn.set_tooltip_text(Some(ro_tip));
                    }
                }

                // Toggle enabled: clone candidate, commit only on persistence success (full rollback on Err).
                let rule_id_toggle = rule.id.clone();
                let st_toggle = Rc::clone(&state_ref);
                let busy_toggle = Rc::clone(&busy_ref);
                let rt_toggle = rt_base.clone();
                let slot_toggle = slot_weak.clone();
                let coord_toggle = coord_base.clone();
                let status_toggle = status_weak.clone();
                let val_toggle = validate_weak.clone();
                sw.connect_state_set(move |sw_ref, enabled| {
                    if rt_toggle.read_only_mode || busy_toggle.get() {
                        return glib::Propagation::Stop;
                    }
                    let Some(status_lbl) = status_toggle.upgrade() else {
                        return glib::Propagation::Stop;
                    };
                    let mut candidate = st_toggle.borrow().clone();
                    let mut found = false;
                    if let Some(target) = candidate.iter_mut().find(|r| r.id == rule_id_toggle) {
                        target.enabled = enabled;
                        found = true;
                    }
                    if !found {
                        return glib::Propagation::Stop;
                    }
                    // Disable switch in-place without destroying it inside its own `state-set` handler.
                    busy_toggle.set(true);
                    sw_ref.set_sensitive(false);
                    if let Some(v) = val_toggle.upgrade() {
                        v();
                    }

                    let candidate_done = candidate.clone();
                    let st_done = Rc::clone(&st_toggle);
                    let busy_done = Rc::clone(&busy_toggle);
                    let slot_done = slot_toggle.clone();
                    let val_done = val_toggle.clone();
                    persist_notification_rules_with_feedback(
                        &rt_toggle,
                        candidate,
                        &coord_toggle,
                        &status_lbl,
                        None,
                        loc,
                        move |persisted| {
                            busy_done.set(false);
                            if persisted {
                                *st_done.borrow_mut() = candidate_done;
                            }
                            if let Some(v) = val_done.upgrade() {
                                v();
                            }
                            if let Some(slot) = slot_done.upgrade()
                                && let Some(ref cb) = *slot.borrow()
                            {
                                cb();
                            }
                        },
                    );
                    glib::Propagation::Proceed
                });

                // Priority move up: commit only on persistence success.
                let rule_id_up = rule.id.clone();
                let st_up = Rc::clone(&state_ref);
                let busy_up = Rc::clone(&busy_ref);
                let rt_up = rt_base.clone();
                let slot_up = slot_weak.clone();
                let coord_up = coord_base.clone();
                let status_up = status_weak.clone();
                let val_up = validate_weak.clone();
                up_btn.connect_clicked(move |_| {
                    if rt_up.read_only_mode || busy_up.get() {
                        return;
                    }
                    let Some(status_lbl) = status_up.upgrade() else {
                        return;
                    };
                    let mut candidate = st_up.borrow().clone();
                    let moved = if let Some(pos) = candidate.iter().position(|r| r.id == rule_id_up)
                        && pos > 0
                    {
                        candidate.swap(pos, pos - 1);
                        true
                    } else {
                        false
                    };
                    if !moved {
                        return;
                    }
                    busy_up.set(true);
                    if let Some(v) = val_up.upgrade() {
                        v();
                    }
                    if let Some(slot) = slot_up.upgrade()
                        && let Some(ref cb) = *slot.borrow()
                    {
                        cb();
                    }

                    let candidate_done = candidate.clone();
                    let st_done = Rc::clone(&st_up);
                    let busy_done = Rc::clone(&busy_up);
                    let slot_done = slot_up.clone();
                    let val_done = val_up.clone();
                    persist_notification_rules_with_feedback(
                        &rt_up,
                        candidate,
                        &coord_up,
                        &status_lbl,
                        Some(tr(
                            loc,
                            "已上移通知规则优先级。",
                            "Moved notification rule higher in priority.",
                        )),
                        loc,
                        move |persisted| {
                            busy_done.set(false);
                            if persisted {
                                *st_done.borrow_mut() = candidate_done;
                            }
                            if let Some(v) = val_done.upgrade() {
                                v();
                            }
                            if let Some(slot) = slot_done.upgrade()
                                && let Some(ref cb) = *slot.borrow()
                            {
                                cb();
                            }
                        },
                    );
                });

                // Priority move down: commit only on persistence success.
                let rule_id_down = rule.id.clone();
                let st_down = Rc::clone(&state_ref);
                let busy_down = Rc::clone(&busy_ref);
                let rt_down = rt_base.clone();
                let slot_down = slot_weak.clone();
                let coord_down = coord_base.clone();
                let status_down = status_weak.clone();
                let val_down = validate_weak.clone();
                down_btn.connect_clicked(move |_| {
                    if rt_down.read_only_mode || busy_down.get() {
                        return;
                    }
                    let Some(status_lbl) = status_down.upgrade() else {
                        return;
                    };
                    let mut candidate = st_down.borrow().clone();
                    let moved = if let Some(pos) = candidate.iter().position(|r| r.id == rule_id_down)
                        && pos + 1 < candidate.len()
                    {
                        candidate.swap(pos, pos + 1);
                        true
                    } else {
                        false
                    };
                    if !moved {
                        return;
                    }
                    busy_down.set(true);
                    if let Some(v) = val_down.upgrade() {
                        v();
                    }
                    if let Some(slot) = slot_down.upgrade()
                        && let Some(ref cb) = *slot.borrow()
                    {
                        cb();
                    }

                    let candidate_done = candidate.clone();
                    let st_done = Rc::clone(&st_down);
                    let busy_done = Rc::clone(&busy_down);
                    let slot_done = slot_down.clone();
                    let val_done = val_down.clone();
                    persist_notification_rules_with_feedback(
                        &rt_down,
                        candidate,
                        &coord_down,
                        &status_lbl,
                        Some(tr(
                            loc,
                            "已下移通知规则优先级。",
                            "Moved notification rule lower in priority.",
                        )),
                        loc,
                        move |persisted| {
                            busy_done.set(false);
                            if persisted {
                                *st_done.borrow_mut() = candidate_done;
                            }
                            if let Some(v) = val_done.upgrade() {
                                v();
                            }
                            if let Some(slot) = slot_done.upgrade()
                                && let Some(ref cb) = *slot.borrow()
                            {
                                cb();
                            }
                        },
                    );
                });

                // Delete rule: confirm first, commit only on persistence success.
                let rule_id_del = rule.id.clone();
                let rule_title_del = disp_title.clone();
                let st_del = Rc::clone(&state_ref);
                let busy_del = Rc::clone(&busy_ref);
                let rt_del = rt_base.clone();
                let slot_del = slot_weak.clone();
                let coord_del = coord_base.clone();
                let status_del = status_weak.clone();
                let val_del = validate_weak.clone();
                del_btn.connect_clicked(move |btn| {
                    if rt_del.read_only_mode || busy_del.get() {
                        return;
                    }
                    let heading = tr(loc, "确认删除该通知规则？", "Delete notification rule?");
                    let body = if loc.is_zh() {
                        format!("即将永久删除规则“{rule_title_del}”，删除后将立即刷新通知守护进程。")
                    } else {
                        format!("Permanently delete rule \"{rule_title_del}\" and reload the notification daemon?")
                    };
                    let accept = tr(loc, "删除规则", "Delete Rule");
                    let rule_id_ok = rule_id_del.clone();
                    let st_ok = Rc::clone(&st_del);
                    let busy_ok = Rc::clone(&busy_del);
                    let rt_ok = rt_del.clone();
                    let slot_ok = slot_del.clone();
                    let coord_ok = coord_del.clone();
                    let status_ok = status_del.clone();
                    let val_ok = val_del.clone();
                    confirm_destructive(Some(btn), heading, &body, accept, move || {
                        if rt_ok.read_only_mode || busy_ok.get() {
                            return;
                        }
                        let Some(status_lbl) = status_ok.upgrade() else {
                            return;
                        };
                        let mut candidate = st_ok.borrow().clone();
                        candidate.retain(|r| r.id != rule_id_ok);
                        busy_ok.set(true);
                        if let Some(v) = val_ok.upgrade() {
                            v();
                        }
                        if let Some(slot) = slot_ok.upgrade()
                            && let Some(ref cb) = *slot.borrow()
                        {
                            cb();
                        }

                        let candidate_done = candidate.clone();
                        let st_done = Rc::clone(&st_ok);
                        let busy_done = Rc::clone(&busy_ok);
                        let slot_done = slot_ok.clone();
                        let val_done = val_ok.clone();
                        persist_notification_rules_with_feedback(
                            &rt_ok,
                            candidate,
                            &coord_ok,
                            &status_lbl,
                            Some(tr(
                                loc,
                                "已删除通知过滤规则。",
                                "Deleted notification rule.",
                            )),
                            loc,
                            move |persisted| {
                                busy_done.set(false);
                                if persisted {
                                    *st_done.borrow_mut() = candidate_done;
                                }
                                if let Some(v) = val_done.upgrade() {
                                    v();
                                }
                                if let Some(slot) = slot_done.upgrade()
                                    && let Some(ref cb) = *slot.borrow()
                                {
                                    cb();
                                }
                            },
                        );
                    });
                });

                row.append(&sw);
                row.append(&text_col);
                row.append(&act_badge);
                row.append(&up_btn);
                row.append(&down_btn);
                row.append(&del_btn);
                rules_list.append(&row);
            }
            list_container.append(&rules_list);
        })
    };
    *rebuild_slot.borrow_mut() = Some(Rc::clone(&rebuild_rules_fn));
    {
        // Clear the slot on card destroy so closures held inside it drop immediately.
        let slot_destroy = Rc::clone(&rebuild_slot);
        rules_card.connect_destroy(move |_| {
            *slot_destroy.borrow_mut() = None;
        });
    }
    rebuild_rules_fn();

    validate_inputs();
    {
        let v = Rc::clone(&validate_inputs);
        app_entry.connect_changed(move |_| v());
    }
    {
        let v = Rc::clone(&validate_inputs);
        summary_entry.connect_changed(move |_| v());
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
        let busy_add = Rc::clone(&rules_busy);
        let rt_add = runtime.clone();
        let slot_add = rebuild_slot_weak;
        let ne = name_entry;
        let ae = app_entry;
        let se = summary_entry;
        let dd = action_dd;
        let status_c = rules_status_lbl;
        let coord_add = coord.clone();
        let val_add = validate_inputs;

        btn_add_rule.connect_clicked(move |_| {
            if rt_add.read_only_mode || busy_add.get() {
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
            if let Err(err) = validate_notification_regex(&app_pat)
                .and_then(|()| validate_notification_regex(&sum_pat))
            {
                status_c.add_css_class("error");
                let base = tr(
                    loc,
                    "正则表达式语法无效，请检查括号、转义符或不支持的扩展语法。",
                    "Invalid regular expression syntax; check brackets, escapes, or unsupported extensions.",
                );
                status_c.set_text(&format!("{base} ({err})"));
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

            let mut candidate = st_add.borrow().clone();
            candidate.push(new_rule);

            busy_add.set(true);
            val_add();
            if let Some(slot) = slot_add.upgrade()
                && let Some(ref cb) = *slot.borrow()
            {
                cb();
            }

            let candidate_done = candidate.clone();
            let st_done = Rc::clone(&st_add);
            let busy_done = Rc::clone(&busy_add);
            let slot_done = slot_add.clone();
            let val_done = Rc::clone(&val_add);
            let ne_done = ne.downgrade();
            let ae_done = ae.downgrade();
            let se_done = se.downgrade();
            persist_notification_rules_with_feedback(
                &rt_add,
                candidate,
                &coord_add,
                &status_c,
                Some(tr(
                    loc,
                    "已保存新通知过滤规则并写入本地数据库。",
                    "Saved notification rule to persistent store.",
                )),
                loc,
                move |persisted| {
                    busy_done.set(false);
                    if persisted {
                        *st_done.borrow_mut() = candidate_done;
                        if let Some(e) = ne_done.upgrade() {
                            e.set_text("");
                        }
                        if let Some(e) = ae_done.upgrade() {
                            e.set_text("");
                        }
                        if let Some(e) = se_done.upgrade() {
                            e.set_text("");
                        }
                    }
                    val_done();
                    if let Some(slot) = slot_done.upgrade()
                        && let Some(ref cb) = *slot.borrow()
                    {
                        cb();
                    }
                },
            );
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

#[cfg(test)]
mod tests {
    use super::*;
    use niridesk_design::validate_single_language_copy;

    #[test]
    fn notification_regex_validation_matches_ast_engine_and_rejects_pcre_extensions() {
        assert!(validate_notification_regex("").is_ok());
        assert!(validate_notification_regex("^Steam$").is_ok());
        assert!(validate_notification_regex("(foo|bar).*baz").is_ok());
        assert!(validate_notification_regex("(foo|bar)+").is_ok());
        assert!(validate_notification_regex("^(?i)(discord|vesktop)$").is_ok());
        assert!(validate_notification_regex(r"PANIC:\s+\d+").is_ok());
        assert!(validate_notification_regex("[a-z0-9_-]+").is_ok());
        assert!(validate_notification_regex("(?:foo|bar)").is_ok());
        // Escaped backslash before digit is a literal backslash + digit, NOT a backreference.
        assert!(validate_notification_regex(r"\\1").is_ok());
        assert!(validate_notification_regex(r"[\1]").is_ok());

        // Must reject malformed delimiters and unsupported PCRE2 lookarounds/backreferences.
        assert!(validate_notification_regex("[unclosed").is_err());
        assert!(validate_notification_regex("(unclosed").is_err());
        assert!(validate_notification_regex("extra)").is_err());
        assert!(validate_notification_regex("*leading").is_err());
        assert!(validate_notification_regex("(?!muted)Steam").is_err());
        assert!(validate_notification_regex("(?=alert)CI").is_err());
        assert!(validate_notification_regex(r"(foo)\1").is_err());
        assert!(validate_notification_regex(r"\1").is_err());
    }

    #[test]
    fn rule_title_preserves_user_english_content_and_flags_user_content_class() {
        let rule = NotificationRule {
            id: "discord-mute".into(),
            name: "Discord Mute".into(),
            enabled: true,
            app_name_regex: Some("(?i)discord".into()),
            summary_regex: None,
            body_regex: None,
            category_regex: None,
            desktop_entry_regex: None,
            urgency_regex: None,
            action: NotificationRuleAction::MuteToDrawer,
        };
        let (title, title_user, pat, pat_user) =
            localize_rule_title_and_pattern(&rule, 0, UiLocale::ZhCn);
        assert_eq!(title, "Discord Mute");
        assert!(title_user);
        assert_eq!(pat, "应用：(?i)discord");
        assert!(pat_user);
    }

    #[test]
    fn notification_rule_matching_works_with_history_and_copy_stays_single_language() {
        let dir = std::env::temp_dir().join(format!(
            "niridesk-notif-domain-test-{}",
            std::process::id()
        ));
        let _ = std::fs::create_dir_all(&dir);
        let rules_path = dir.join("rules.json");
        let _ = std::fs::remove_file(&rules_path);
        assert!(
            niridesk_sys::NotificationRuleEngine::load(None, Some(&rules_path))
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
        let hit = reloaded.evaluate(&niridesk_sys::NotificationEvalInput {
            app_name: "Steam",
            summary: "Friend NiriDesk is now online",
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
            for enabled in [false, true] {
                assert_eq!(
                    validate_single_language_copy(loc, format_dnd_button_label(enabled, loc)),
                    Ok(())
                );
            }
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
