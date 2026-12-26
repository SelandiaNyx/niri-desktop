//! Cycle-free entry activation and add-rule submission handler for
//! `notifications_keybinds::notif_rules::rules_list`.
//!
//! - **Owns**: `entry.connect_activate` forwarding and `btn_add_rule.connect_clicked` validation,
//!   rule construction, optimistic busy transition, persistence, and entry clearing on commit.
//! - **Does NOT own**: Widget creation (`rules_card.rs`) or row rendering (`row_actions.rs`).
//! - **Safety**: Breaks the `Entry <-> Button` GTK reference cycle using `glib::WeakRef` on both
//!   sides (`btn_add_rule.downgrade()` and `WeakNotifAddWidgets`). Regex patterns and rule names are
//!   passed raw to `NotificationRule` for backend matching; only validation error strings are
//!   sanitized before rendering into `rules_status_lbl`.

use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_sys::NotificationRule;

use super::NotifRulesUi;
use super::super::helpers::{index_to_rule_action, validate_notification_regex};
use super::sanitize::{
    RULE_ERROR_MAX_CHARS, RuleListCtx, WeakNotifAddWidgets, fallback_rule_title,
    sanitize_rule_display_text,
};

static NEXT_RULE_SEQ: AtomicU64 = AtomicU64::new(0);

/// Build a collision-free rule ID from Unix epoch milliseconds and a monotonic process-local
/// sequence counter so rapid submissions within the same millisecond never collide.
pub(super) fn next_rule_id() -> String {
    let ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis());
    let seq = NEXT_RULE_SEQ.fetch_add(1, Ordering::Relaxed);
    format!("rule-{ts}-{seq}")
}

/// Wire `Enter` submission on all add-rule entries and the `Add Rule` click handler using weak
/// widget references to avoid strong GTK reference cycles.
pub(super) fn wire_add_rule_form(ui: &NotifRulesUi<'_>, ctx: RuleListCtx) {
    for entry in [ui.name_entry, ui.app_entry, ui.summary_entry] {
        let btn_weak = ui.btn_add_rule.downgrade();
        entry.connect_activate(move |_| {
            if let Some(btn_act) = btn_weak.upgrade()
                && btn_act.is_sensitive()
            {
                btn_act.emit_clicked();
            }
        });
    }

    let add_widgets = WeakNotifAddWidgets::from_ui(ui);
    let loc = ctx.loc;
    ui.btn_add_rule.connect_clicked(move |_| {
        if ctx.runtime.read_only_mode || ctx.busy.get() {
            return;
        }
        let (Some(ne), Some(ae), Some(se), Some(dd), Some(status_c)) = (
            add_widgets.name_entry.upgrade(),
            add_widgets.app_entry.upgrade(),
            add_widgets.summary_entry.upgrade(),
            add_widgets.action_dd.upgrade(),
            add_widgets.status_lbl.upgrade(),
        ) else {
            return;
        };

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
            let safe_err = sanitize_rule_display_text(&err, RULE_ERROR_MAX_CHARS);
            if safe_err.is_empty() {
                status_c.set_text(base);
            } else {
                status_c.set_text(&format!("{base} ({safe_err})"));
            }
            return;
        }

        let raw_title = ne.text().trim().to_string();
        let next_idx = ctx.state.borrow().len();
        let rule_name = if !raw_title.is_empty() {
            raw_title
        } else {
            fallback_rule_title(next_idx, loc)
        };

        let new_rule = NotificationRule {
            id: next_rule_id(),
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

        let mut candidate = ctx.state.borrow().clone();
        candidate.push(new_rule);

        ctx.busy.set(true);
        ctx.validate_if_alive();
        ctx.rebuild_if_alive();

        let widgets_done = add_widgets.clone();
        ctx.persist_candidate(
            candidate,
            &status_c,
            Some(tr(
                loc,
                "已保存新通知过滤规则并写入本地数据库。",
                "Saved notification rule to persistent store.",
            )),
            move || {
                widgets_done.clear_entries();
            },
        );
    });
}
