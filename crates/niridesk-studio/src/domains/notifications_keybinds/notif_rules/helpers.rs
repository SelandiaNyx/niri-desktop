//! Shared rule action/urgency label helpers, regex validator, and serialized persistence helper
//! for `notifications_keybinds::notif_rules`.

use std::sync::Arc;
use std::time::Duration;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::{DaemonRequest, DaemonResponse, IpcClient, UiLocale};
use niridesk_sys::{
    NotificationRule, NotificationRuleAction, NotificationRuleEngine, StateStore,
    default_state_db_path, validate_notification_regex as sys_validate_notification_regex,
};

use super::rules_list::{RULE_ERROR_MAX_CHARS, sanitize_rule_display_text};
use crate::domains::DomainCoordinator;
use crate::runtime::StudioRuntime;

pub(super) const HISTORY_FETCH_LIMIT: usize = 50;

pub(super) fn action_choices(loc: UiLocale) -> [&'static str; 6] {
    [
        tr(loc, "仅收纳至抽屉", "Archive Silently to Drawer"),
        tr(loc, "完全忽略", "Ignore Completely"),
        tr(loc, "覆盖紧急度：低", "Override Urgency: Low"),
        tr(loc, "覆盖紧急度：普通", "Override Urgency: Normal"),
        tr(loc, "覆盖紧急度：紧急", "Override Urgency: Critical"),
        tr(loc, "正常弹窗提醒", "Show Toast Normally"),
    ]
}

pub(super) fn index_to_rule_action(idx: u32) -> NotificationRuleAction {
    match idx {
        0 => NotificationRuleAction::MuteToDrawer,
        1 => NotificationRuleAction::IgnoreCompletely,
        2 => NotificationRuleAction::OverrideUrgency(0),
        3 => NotificationRuleAction::OverrideUrgency(1),
        4 => NotificationRuleAction::OverrideUrgency(2),
        _ => NotificationRuleAction::ShowNormal,
    }
}

pub(super) fn rule_action_label(action: NotificationRuleAction, loc: UiLocale) -> &'static str {
    match action {
        NotificationRuleAction::MuteToDrawer => tr(loc, "仅收纳至抽屉", "Archive to Drawer"),
        NotificationRuleAction::IgnoreCompletely => tr(loc, "完全忽略", "Ignore Completely"),
        NotificationRuleAction::OverrideUrgency(0) => tr(loc, "紧急度：低", "Urgency: Low"),
        NotificationRuleAction::OverrideUrgency(1) => tr(loc, "紧急度：普通", "Urgency: Normal"),
        NotificationRuleAction::OverrideUrgency(_) => tr(loc, "紧急度：紧急", "Urgency: Critical"),
        NotificationRuleAction::ShowNormal => tr(loc, "正常弹窗", "Show Toast"),
    }
}

pub(super) fn urgency_choices(loc: UiLocale) -> [&'static str; 3] {
    [
        tr(loc, "低紧急度", "Low Urgency"),
        tr(loc, "普通紧急度", "Normal Urgency"),
        tr(loc, "高紧急度", "Critical Urgency"),
    ]
}

pub(super) fn urgency_badge_meta(urgency: u8, loc: UiLocale) -> (&'static str, Option<&'static str>) {
    match urgency {
        0 => (tr(loc, "低", "Low"), None),
        2 => (tr(loc, "紧急", "Critical"), Some("nd-badge-err")),
        _ => (tr(loc, "普通", "Normal"), Some("nd-badge-accent")),
    }
}

pub(super) fn format_dnd_button_label(enabled: bool, loc: UiLocale) -> &'static str {
    if enabled {
        tr(loc, "勿扰模式：开启", "DND: On")
    } else {
        tr(loc, "勿扰模式：关闭", "DND: Off")
    }
}

/// Preserve user-entered rule names and regexes verbatim and flag them for `.nd-user-content`
/// so strict single-language copy audits never force English rule titles into generic fallbacks.
pub(super) fn localize_rule_title_and_pattern(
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
pub(super) fn has_unescaped_backreference(pattern: &str) -> bool {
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

/// Format a persistence warning or error status message, sanitizing and bounding untrusted
/// daemon/I/O detail text so control or Bidi characters can never reach labels or toasts.
pub(super) fn format_persist_feedback_message(base: &str, detail: &str) -> String {
    let safe_detail = sanitize_rule_display_text(detail, RULE_ERROR_MAX_CHARS);
    if safe_detail.is_empty() {
        base.to_string()
    } else {
        format!("{base} ({safe_detail})")
    }
}

/// Persist `rules` off the async worker via `spawn_blocking`, reload the shell daemon, and invoke
/// `on_done(persisted)` FIRST (`true` = saved to SQLite+JSON so commit candidate; `false` = failed
/// so roll back), then write the final status label and toast so input-clearing / validation hooks
/// invoked by `on_done` can never overwrite save or error feedback.
pub(super) fn persist_notification_rules_with_feedback(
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
                    let msg = format_persist_feedback_message(base, warn);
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
                    let msg = format_persist_feedback_message(base, err);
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

pub(super) fn format_history_count_badge(count: usize, loc: UiLocale) -> String {
    if loc.is_zh() {
        format!("{count} 条记录")
    } else {
        format!("{count} Entries")
    }
}

pub(super) fn format_timestamp_badge(ts_ms: i64) -> String {
    let secs = ts_ms / 1000;
    glib::DateTime::from_unix_local(secs)
        .ok()
        .and_then(|dt| dt.format("%m-%d %H:%M:%S").ok())
        .map(|g| g.to_string())
        .unwrap_or_default()
}
